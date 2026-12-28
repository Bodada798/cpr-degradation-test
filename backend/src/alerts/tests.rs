use super::*;
use std::sync::mpsc;
fn sample() -> Card {
    Card::build(
        "acc-12",
        "private-run",
        Reason::Candy(3),
        &json!({
            "time":"2026-11-25T16:01:02Z","model":"gpt-demo",
            "request_id":"private request","answer":"private answer","client_key_id":"private key"
        }),
    )
    .unwrap()
}

#[test]
fn card_is_plain_minimal_and_beijing_time() {
    let c = sample();
    let s = c.content.to_string();
    for expected in [
        &anonymous("acc-12"),
        "糖果",
        "3",
        "降智",
        "gpt-demo",
        "北京时间",
        "2026-11-26 00:01:02",
        "plain_text",
    ] {
        assert!(s.contains(expected), "{expected}");
    }
    assert!(!s.contains("acc-12") && !s.contains("private") && !s.contains("markdown"));
    assert_eq!(c.uuid, sample().uuid);
    let m = Card::build(
        "user@example.com",
        "u",
        Reason::Audio,
        &json!({
            "time":"2026-11-25T16:01:02Z","model":"<at id=all></at>\n[click](https://example.com)"
        }),
    )
    .unwrap();
    let s = m.content.to_string();
    assert!(s.contains("音频") && s.contains("400"));
    for needle in ["<at", "example", "@", "http", "click"] {
        assert!(!s.contains(needle));
    }
}

#[test]
fn disabled_without_all_three_protected_fields() {
    for v in [
        json!({}),
        json!({"feishu_app_id":"cli_dummytest","feishu_app_secret":"not-used"}),
        json!({"feishu_app_id":"cli_dummytest","feishu_app_secret":"not-used","feishu_user_open_id":"@all"}),
    ] {
        assert!(Config::parse(&v).is_none());
    }
    let manifest: Value = serde_json::from_slice(include_bytes!("../../../plugin.json")).unwrap();
    for name in ["feishu_app_id", "feishu_app_secret", "feishu_user_open_id"] {
        assert!(
            manifest["secretFields"]
                .as_array()
                .unwrap()
                .contains(&json!(name))
        );
        assert!(
            manifest["configurationSchema"]["properties"][name]
                .get("default")
                .is_none()
        );
    }
}

#[test]
fn mock_dm_requests_only_fixed_endpoints_and_interactive_message() {
    let cfg=Config::parse(&json!({"feishu_app_id":"cli_dummytest","feishu_app_secret":"not-used","feishu_user_open_id":"ou_dummytest"})).unwrap();
    let card = sample();
    let mut hits = 0;
    cfg.deliver(&card, |url, token, body| {
        hits += 1;
        if hits == 1 {
            assert_eq!(url, TOKEN_URL);
            assert_eq!(token, None);
            assert_eq!(body["app_secret"], "not-used");
            return Ok(json!({"code":0,"tenant_access_token":"fake-token"}));
        }
        assert_eq!(url, MESSAGE_URL);
        assert_eq!(token, Some("fake-token"));
        assert_eq!(body["msg_type"], "interactive");
        assert_eq!(body["receive_id"], "ou_dummytest");
        assert_eq!(body["uuid"], card.uuid);
        assert_eq!(body["content"], card.content.to_string());
        assert!(!body.to_string().contains("not-used"));
        Ok(json!({"code":0}))
    })
    .unwrap();
    assert_eq!(hits, 2);
    let mut hits = 0;
    assert!(
        cfg.deliver(&card, |_, _, _| {
            hits += 1;
            Ok(json!({"code":1,"msg":"sensitive error"}))
        })
        .is_err()
    );
    assert_eq!(hits, 1);
    assert!(cfg.deliver(&card, |_, _, _| Err(())).is_err());
}

#[test]
fn worker_is_nonblocking_and_survives_failed_delivery() {
    let (tx, rx) = mpsc::channel();
    let (go, wait) = mpsc::channel();
    let alerts = Alerts::worker(move |c| {
        tx.send(c.uuid.clone()).unwrap();
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        Err(())
    });
    alerts.submit(sample());
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    alerts.submit(sample());
    go.send(()).unwrap();
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    go.send(()).unwrap();
}

#[test]
fn token_success_does_not_hide_message_rejection_or_malformed_reply() {
    let cfg=Config::parse(&json!({"feishu_app_id":"cli_dummytest","feishu_app_secret":"not-used","feishu_user_open_id":"ou_dummytest"})).unwrap();
    for reply in [
        json!({"code":1}),
        json!({"code":"0"}),
        json!({"code":null}),
        json!({}),
        json!([]),
    ] {
        let mut calls = 0;
        let result = cfg.deliver(&sample(), |url, token, _| {
            calls += 1;
            if url == TOKEN_URL {
                return Ok(json!({"code":0,"tenant_access_token":"fake-token"}));
            }
            assert_eq!(url, MESSAGE_URL);
            assert_eq!(token, Some("fake-token"));
            Ok(reply.clone())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
    }
}

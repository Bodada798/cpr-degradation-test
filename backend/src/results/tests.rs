use super::*;
use crate::alerts::Card;
use std::collections::HashMap;
use std::sync::{Mutex, mpsc};

#[derive(Default)]
struct Fake {
    rows: Mutex<HashMap<String, (u64, Value)>>,
    conflicts: Mutex<HashMap<String, usize>>,
    racing_winner: Mutex<bool>,
}

impl Fake {
    fn conflicts(&self, key: &str, n: usize) {
        self.conflicts.lock().unwrap().insert(key.into(), n);
    }
    fn row(&self, key: &str) -> Value {
        self.rows
            .lock()
            .unwrap()
            .get(key)
            .map(|(_, v)| v.clone())
            .unwrap_or(json!({}))
    }
}

impl Store for Fake {
    async fn read(&self, key: &str) -> Result<(Option<u64>, Value), PluginFault> {
        let rows = self.rows.lock().unwrap();
        Ok(rows
            .get(key)
            .map(|(v, row)| (Some(*v), row.clone()))
            .unwrap_or((None, json!({}))))
    }
    async fn write(&self, key: &str, version: Option<u64>, row: Value) -> Result<(), PluginFault> {
        let mut rows = self.rows.lock().unwrap();
        assert_eq!(rows.get(key).map(|(v, _)| *v), version);
        let conflicts = &mut *self.conflicts.lock().unwrap();
        let remaining = conflicts.entry(key.to_string()).or_default();
        if *remaining > 0 {
            *remaining -= 1;
            // A concurrent writer may have committed this exact run.
            if *self.racing_winner.lock().unwrap() {
                rows.insert(key.into(), (version.unwrap_or(0) + 1, row));
            }
            return Err(PluginFault::new(ErrorCode::Conflict, "conflict"));
        }
        rows.insert(key.into(), (version.unwrap_or(0) + 1, row));
        Ok(())
    }
}

fn candy(rid: &str) -> Value {
    json!({"run_id":rid,"status":"completed","ok":false,"inspection":false,
        "model":"gpt-demo","effort":"low","time":"2026-12-20T18:12:01Z",
        "answer":"private answer","client_key_id":"private id"})
}
fn unsupported(rid: &str) -> Value {
    let mut r = candy(rid);
    r["audio_result"] = json!("unsupported");
    r["model"] = json!(crate::audio::MODEL);
    r
}
fn channel() -> (Alerts, mpsc::Receiver<Card>) {
    let (tx, rx) = mpsc::sync_channel(32);
    (Alerts::new(tx), rx)
}
fn manual(round: &str, runs: u64) -> Check<'_> {
    Check::Manual { round, runs }
}

#[tokio::test]
async fn manual_batch_per_account_resume_and_independent_rounds() {
    let store = Fake::default();
    let (alerts, rx) = channel();
    for id in ["a", "b"] {
        let key = account_key(id);
        store
            .write(
                &key,
                None,
                json!({"inspection_enabled":true,"next_at_ms":42,"verdict":"normal"}),
            )
            .await
            .unwrap();
        let first = candy("r.0");
        save_live(&store, &alerts, id, &first, None, manual("r", 2))
            .await
            .unwrap();
        assert!(rx.try_recv().is_err());
        let last = candy("r.1");
        store.conflicts(&key, 4);
        save_live(&store, &alerts, id, &last, None, manual("r", 2))
            .await
            .unwrap();
        let card = rx.try_recv().unwrap();
        assert!(card.content.to_string().contains("2"));
        let row = store.row(&key);
        assert_eq!(row["results"].as_array().unwrap().len(), 2);
        assert_eq!(row["verdict"], "normal");
        assert_eq!(row["next_at_ms"], 42);
        assert_eq!(row["inspection_enabled"], true);
        // A stale request and a reopened session must not claim it twice.
        let (again, rx2) = channel();
        save_live(&store, &again, id, &last, None, manual("r", 2))
            .await
            .unwrap();
        assert!(rx2.try_recv().is_err());
        save_live(&store, &alerts, id, &candy("s.0"), None, manual("s", 1))
            .await
            .unwrap();
        assert_ne!(card.uuid, rx.try_recv().unwrap().uuid);
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn wrong_then_correct_failed_skipped_or_missing_never_alert() {
    for (field, value) in [
        ("ok", json!(true)),
        ("status", json!("failed")),
        ("error", json!("timeout")),
        ("skipped", json!(true)),
        ("ok", Value::Null),
        ("model", json!("different")),
    ] {
        for bad in [0, 1] {
            let store = Fake::default();
            let (alerts, rx) = channel();
            for i in 0..2 {
                let mut r = candy(&format!("r.{i}"));
                if i == bad {
                    r[field] = value.clone()
                }
                save_live(&store, &alerts, "a", &r, None, manual("r", 2))
                    .await
                    .unwrap();
            }
            assert!(rx.try_recv().is_err(), "{field} at {bad}");
        }
    }
    let store = Fake::default();
    let (alerts, rx) = channel();
    save_live(&store, &alerts, "a", &candy("r.1"), None, manual("r", 2))
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn import_legacy_history_snapshot_and_replay_are_not_new_evidence() {
    let store = Fake::default();
    let (alerts, rx) = channel();
    let mut row = json!({"results":[candy("legacy.0")],"verdict":"degraded"});
    let mut imported = candy("r.0");
    imported["_round_size"] = json!(2);
    import_history(&mut row, &[imported]);
    store.write("account.a", None, row).await.unwrap();
    save_live(
        &store,
        &alerts,
        "a",
        &candy("legacy.0"),
        None,
        manual("legacy", 1),
    )
    .await
    .unwrap();
    save_live(&store, &alerts, "a", &candy("r.1"), None, manual("r", 2))
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
    save_live(
        &store,
        &alerts,
        "a",
        &candy("fresh.0"),
        None,
        manual("fresh", 1),
    )
    .await
    .unwrap();
    assert!(rx.try_recv().is_ok());
    let view = public_state(store.row("account.a"));
    assert!(!view.to_string().contains("_round_size") && !view.to_string().contains("_alert"));
    assert_eq!(view["results"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn inspection_only_on_actual_final_verdict_with_all_wrong() {
    for (end, verdict, total) in [
        ("wrong", Some("degraded"), 1),
        ("wrong", None, 0),
        ("pass", Some("normal"), 0),
        ("failed", None, 0),
        ("skipped", Some("degraded"), 0),
    ] {
        let store = Fake::default();
        let (alerts, rx) = channel();
        for n in 0..2 {
            let mut r = candy(&format!("inspection.10{n}.{n}"));
            r["inspection"] = json!(true);
            if n == 1 {
                match end {
                    "failed" => r["status"] = json!("failed"),
                    "pass" => r["ok"] = json!(true),
                    "skipped" => r["skipped"] = json!(true),
                    _ => (),
                }
            }
            let check = Check::Inspection {
                runs: 2,
                all_wrong: is_wrong(&r),
            };
            save_live(
                &store,
                &alerts,
                "a",
                &r,
                if n == 1 { verdict } else { None },
                check,
            )
            .await
            .unwrap();
            if n == 0 {
                assert!(rx.try_recv().is_err())
            }
        }
        assert_eq!(rx.try_iter().count(), total);
    }
}

#[tokio::test]
async fn audio_manual_batch_and_inspection_only_confirmed_unsupported() {
    let store = Fake::default();
    let (alerts, rx) = channel();
    let mut ids = std::collections::HashSet::new();
    for id in ["a", "b"] {
        for (run, inspection) in [
            ("same", false),
            ("next", false),
            ("inspection.audio.42", true),
        ] {
            let mut r = unsupported(run);
            r["inspection"] = json!(inspection);
            for _ in 0..2 {
                save_live(&store, &alerts, id, &r, Some("degraded"), Check::Audio)
                    .await
                    .unwrap();
            }
            assert_eq!(store.row(&account_key(id))["verdict"], "degraded");
            assert!(ids.insert(rx.try_recv().unwrap().uuid));
            assert!(rx.try_recv().is_err());
        }
    }
    for (i, (k, v, verdict)) in [
        ("audio_result", json!("accepted"), Some("normal")),
        ("audio_result", json!("inconclusive"), None),
        ("audio_result", json!("inconclusive"), Some("degraded")),
        ("error", json!("request failed"), Some("degraded")),
        ("status", json!("failed"), Some("degraded")),
        ("ok", json!(false), None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = unsupported(&format!("other{i}"));
        r[k] = v;
        save_live(&store, &alerts, "a", &r, verdict, Check::Audio)
            .await
            .unwrap();
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn no_send_before_both_audio_writes_or_after_losing_cas() {
    for key in ["audio.a", "account.a"] {
        let store = Fake::default();
        let (alerts, rx) = channel();
        store.conflicts(key, 5);
        assert!(
            save_live(
                &store,
                &alerts,
                "a",
                &unsupported("u"),
                Some("degraded"),
                Check::Audio
            )
            .await
            .is_err()
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(
            store.row("audio.a")["results"].is_array(),
            key == "account.a"
        );
    }
    for winner in [false, true] {
        let store = Fake::default();
        let (alerts, rx) = channel();
        *store.racing_winner.lock().unwrap() = winner;
        store.conflicts("account.a", 5);
        let r = save_live(&store, &alerts, "a", &candy("r.0"), None, manual("r", 1)).await;
        assert_eq!(r.is_ok(), winner);
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn transport_unavailable_does_not_change_history_verdict_or_deadline() {
    let store = Fake::default();
    store
        .write("account.a", None, json!({"next_at_ms":123}))
        .await
        .unwrap();
    let (alerts, rx) = channel();
    drop(rx);
    save_live(
        &store,
        &alerts,
        "a",
        &unsupported("u"),
        Some("degraded"),
        Check::Audio,
    )
    .await
    .unwrap();
    assert_eq!(store.row("account.a")["verdict"], "degraded");
    assert_eq!(store.row("account.a")["next_at_ms"], 123);
    assert_eq!(store.row("audio.a")["results"][0], unsupported("u"));
}

#[tokio::test]
async fn claim_survives_visible_history_pruning_and_process_restart() {
    let store = Fake::default();
    let (alerts, rx) = channel();
    for i in 0..23 {
        let run = format!("test-{i}");
        let r = candy(&format!("{run}.0"));
        save_live(&store, &alerts, "a", &r, None, manual(&run, 1))
            .await
            .unwrap();
    }
    assert_eq!(rx.try_iter().count(), 23);
    assert_eq!(
        store.row("account.a")["results"].as_array().unwrap().len(),
        20
    );
    let (again, rx) = channel();
    save_live(
        &store,
        &again,
        "a",
        &candy("test-0.0"),
        None,
        manual("test-0", 1),
    )
    .await
    .unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn no_inspection_alert_if_prior_attempt_not_wrong_and_no_duplicate_from_old_verdict() {
    let store = Fake::default();
    let (alerts, rx) = channel();
    for (i, wrong) in [true, false, true].into_iter().enumerate() {
        let mut r = candy(&format!("inspection.{i}.1"));
        r["inspection"] = json!(true);
        save_live(
            &store,
            &alerts,
            "a",
            &r,
            Some("degraded"),
            Check::Inspection {
                runs: 2,
                all_wrong: wrong,
            },
        )
        .await
        .unwrap();
        assert_eq!(rx.try_recv().is_ok(), wrong);
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn disabled_alerts_and_queue_overflow_do_not_block_saves() {
    let store = Fake::default();
    save_live(
        &store,
        &Alerts::default(),
        "a",
        &candy("x.0"),
        None,
        manual("x", 1),
    )
    .await
    .unwrap();
    assert_eq!(store.row("account.a"), json!({"results":[candy("x.0")]}));
    let (tx, _rx) = mpsc::sync_channel(0);
    let alerts = Alerts::new(tx);
    save_live(&store, &alerts, "a", &candy("y.0"), None, manual("y", 1))
        .await
        .unwrap();
    assert_eq!(alerts.status(), json!({"ready":true,"sent":0,"failed":1}));
    assert_eq!(
        store.row("account.a")["results"].as_array().unwrap().len(),
        2
    );
}

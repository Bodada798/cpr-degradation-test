//! Outbound only: fixed Feishu app DM, no webhook, redirects or proxy.
//! No raw host/model/HTTP errors cross this boundary.
use chrono::{DateTime, FixedOffset};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

const TOKEN_URL: &str = "https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal";
const MESSAGE_URL: &str = "https://open.feishu.cn/open-apis/im/v1/messages?receive_id_type=open_id";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

pub enum Reason {
    Candy(u64),
    Audio,
}

#[derive(Clone)]
pub struct Card {
    pub uuid: String,
    pub content: Value,
}

fn fingerprint(s: &str) -> String {
    let hash = digest(&SHA256, s.as_bytes());
    hash.as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Plain text in addition to an allowlist: never emit links, mentions, email
// addresses, control characters, or credential-shaped strings as labels.
fn safe_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && ![
            "sk-",
            "sk_",
            "ou_",
            "cli_",
            "ghp_",
            "github_pat_",
            "bearer",
            "eyj",
        ]
        .iter()
        .any(|p| s.to_ascii_lowercase().starts_with(p))
}

impl Card {
    pub fn build(account: &str, run: &str, reason: Reason, result: &Value) -> Option<Self> {
        let (kind, label, why) = match reason {
            Reason::Candy(n) => (
                "candy",
                "糖果测试",
                format!("本轮 {n} 次全部完成，均未答对（答案应含独立数字 21）"),
            ),
            Reason::Audio => (
                "audio",
                "音频快检",
                "明确拒收音频输入（HTTP 400 · invalid_value · input）".to_owned(),
            ),
        };
        let uuid = fingerprint(&json!([kind, account, run]).to_string());
        let id = if safe_label(account) {
            account.to_owned()
        } else {
            format!("匿名编号 {}", &fingerprint(account)[..12])
        };
        let model = result["model"]
            .as_str()
            .filter(|s| safe_label(s))
            .unwrap_or("已隐藏");
        let time = DateTime::parse_from_rfc3339(result["time"].as_str()?)
            .ok()?
            .with_timezone(&FixedOffset::east_opt(8 * 3600)?);
        let title = format!("降智告警 · {label}");
        let body = format!(
            "账号：{id}\n判定：{why}\n模型：{model}\n北京时间：{}",
            time.format("%Y-%m-%d %H:%M:%S")
        );
        Some(Self {
            uuid,
            content: json!({
                "header":{"template":"red","title":{"tag":"plain_text","content":title}},
                "elements":[{"tag":"div","text":{"tag":"plain_text","content":body}}]
            }),
        })
    }
}

struct Config {
    app_id: String,
    secret: String,
    recipient: String,
}

impl Config {
    fn parse(v: &Value) -> Option<Self> {
        let id = |k: &str, prefix: &str, max| {
            v[k].as_str()
                .filter(|s| {
                    s.starts_with(prefix)
                        && (8..=max).contains(&s.len())
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
                .map(str::to_owned)
        };
        Some(Self {
            app_id: id("feishu_app_id", "cli_", 64)?,
            secret: v["feishu_app_secret"]
                .as_str()
                .filter(|s| {
                    !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic())
                })?
                .to_owned(),
            recipient: id("feishu_user_open_id", "ou_", 128)?,
        })
    }

    fn deliver(
        &self,
        card: &Card,
        mut post: impl FnMut(&str, Option<&str>, Value) -> Result<Value, ()>,
    ) -> Result<(), ()> {
        let auth = post(
            TOKEN_URL,
            None,
            json!({"app_id":self.app_id,"app_secret":self.secret}),
        )?;
        if auth["code"] != 0 {
            return Err(());
        }
        let token = auth["tenant_access_token"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096 && s.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or(())?;
        let reply = post(
            MESSAGE_URL,
            Some(token),
            json!({
                "receive_id":self.recipient,"msg_type":"interactive",
                "content":card.content.to_string(),"uuid":card.uuid,
            }),
        )?;
        if reply["code"] == 0 { Ok(()) } else { Err(()) }
    }
}

// A slow endpoint cannot hold the account lock or stall the single-threaded
// plugin runtime. Prefer dropping to retrying a message of unknown status.
#[derive(Default)]
struct Stats {
    sent: AtomicU64,
    failed: AtomicU64,
}

#[derive(Clone, Default)]
pub struct Alerts {
    tx: Option<mpsc::SyncSender<Card>>,
    stats: Arc<Stats>,
}

impl Alerts {
    pub fn from_config(v: &Value) -> Self {
        let Some(cfg) = Config::parse(v) else {
            return Self::default();
        };
        #[allow(
            deprecated,
            reason = "Use the ring backend supported by this offline build"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .build()
            .into();
        Self::worker(move |card| {
            cfg.deliver(card, |url, token, body| {
                let mut req = agent.post(url);
                if let Some(token) = token {
                    req = req.header("Authorization", format!("Bearer {token}"));
                }
                let mut res = req.send_json(&body).map_err(|_| ())?;
                if !res.status().is_success() {
                    return Err(());
                }
                res.body_mut()
                    .with_config()
                    .limit(16384)
                    .read_json()
                    .map_err(|_| ())
            })
        })
    }

    fn worker(mut send: impl FnMut(&Card) -> Result<(), ()> + Send + 'static) -> Self {
        let (tx, rx) = mpsc::sync_channel(1024);
        let alerts = Self::new(tx);
        let stats = alerts.stats.clone();
        if std::thread::Builder::new()
            .name("degradation-dm".into())
            .spawn(move || {
                for card in rx {
                    let count = if send(&card).is_ok() {
                        &stats.sent
                    } else {
                        &stats.failed
                    };
                    count.fetch_add(1, Ordering::Relaxed);
                }
            })
            .is_err()
        {
            return Self::default();
        }
        alerts
    }

    pub fn new(tx: mpsc::SyncSender<Card>) -> Self {
        Self {
            tx: Some(tx),
            stats: Arc::default(),
        }
    }

    pub fn status(&self) -> Value {
        json!({"ready":self.enabled(),"sent":self.stats.sent.load(Ordering::Relaxed),"failed":self.stats.failed.load(Ordering::Relaxed)})
    }

    pub fn enabled(&self) -> bool {
        self.tx.as_ref().is_some()
    }

    pub fn submit(&self, card: Card) {
        if let Some(tx) = &self.tx
            && tx.try_send(card).is_err()
        {
            self.stats.failed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests;

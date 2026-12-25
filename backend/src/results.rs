//! The only path from a live result to an alert. History reads, imports,
//! drawings and schedule changes never call save_live.
use crate::{
    alerts::{Alerts, Card, Reason},
    state::{account_key, audio_key, get, merge_history, put},
};
use gateway_plugin_sdk::{ErrorCode, PluginFault, client::HostClient};
use serde_json::{Value, json};

pub enum Check<'a> {
    Manual { round: &'a str, runs: u64 },
    Inspection { runs: u64, all_wrong: bool },
    Audio,
}

pub fn is_wrong(r: &Value) -> bool {
    r["status"] == "completed"
        && r["ok"] == false
        && (r["error"].is_null() || r["error"] == "")
        && (r["skipped"].is_null() || r["skipped"] == false)
}

const SIZE: &str = "_round_size";
const CLAIMS: &str = "_alert_ids";

pub fn import_history(saved: &mut Value, records: &[Value]) {
    let mut incoming = records.to_vec();
    for record in &mut incoming {
        if let Some(o) = record.as_object_mut() {
            o.remove(SIZE);
        }
    }
    merge_history(saved, &incoming);
    fit_metadata(saved);
}

pub fn public_state(mut row: Value) -> Value {
    if let Some(o) = row.as_object_mut() {
        o.remove(CLAIMS);
    }
    if let Some(records) = row["results"].as_array_mut() {
        for r in records {
            if let Some(o) = r.as_object_mut() {
                o.remove(SIZE);
            }
        }
    }
    row
}

fn candidate(
    id: &str,
    result: &Value,
    verdict: Option<&str>,
    check: &Check<'_>,
    history: &[Value],
) -> Option<Card> {
    if !is_wrong(result) {
        return None;
    }
    let rid = result["run_id"].as_str()?;
    match *check {
        Check::Manual { round, runs } => {
            // Only the new last write may close a round. Earlier attempts
            // may come from a resumed live run, never untrusted imports.
            if !(1..=10).contains(&runs) || rid != format!("{round}.{}", runs - 1) {
                return None;
            }
            for i in 0..runs {
                let part = format!("{round}.{i}");
                let mut matched = history.iter().filter(|r| r["run_id"] == part);
                let r = matched.next()?;
                if matched.next().is_some()
                    || !is_wrong(r)
                    || r["inspection"] != false
                    || r[SIZE] != runs
                    || r["model"] != result["model"]
                    || r["effort"] != result["effort"]
                {
                    return None;
                }
            }
            Card::build(id, round, Reason::Candy(runs), result)
        }
        Check::Inspection { runs, all_wrong }
            if all_wrong
                && result["inspection"] == true
                && verdict == Some("degraded")
                && (1..=10).contains(&runs) =>
        {
            Card::build(id, rid, Reason::Candy(runs), result)
        }
        Check::Audio if verdict == Some("degraded") && result["audio_result"] == "unsupported" => {
            Card::build(id, rid, Reason::Audio, result)
        }
        _ => None,
    }
}

// A bounded per-account/mode ledger outlives the 20 visible records. Persist
// the claim in the result CAS, never perform I/O inside a failed CAS attempt.
fn claim(row: &mut Value, card: &Card) -> bool {
    let mut ids = row[CLAIMS].as_array().cloned().unwrap_or_default();
    if ids.iter().any(|s| s == &card.uuid) {
        return false;
    }
    ids.push(json!(card.uuid));
    ids.drain(..ids.len().saturating_sub(256));
    row[CLAIMS] = Value::Array(ids);
    true
}

// Prefer saving the original result to retaining extra metadata when near
// the host's maximumValueBytes. Leave room for verdict and deadline updates.
fn fit_metadata(row: &mut Value) {
    const SOFT_LIMIT: usize = 262144 - 512;
    if row.to_string().len() > SOFT_LIMIT {
        row.as_object_mut().unwrap().remove(CLAIMS);
        if row.to_string().len() > SOFT_LIMIT {
            if let Some(records) = row["results"].as_array_mut() {
                for r in records {
                    if let Some(o) = r.as_object_mut() {
                        o.remove(SIZE);
                    }
                }
            }
        }
    }
}

pub(crate) trait Store {
    async fn read(&self, key: &str) -> Result<(Option<u64>, Value), PluginFault>;
    async fn write(&self, key: &str, version: Option<u64>, row: Value) -> Result<(), PluginFault>;
}

impl Store for HostClient {
    async fn read(&self, key: &str) -> Result<(Option<u64>, Value), PluginFault> {
        get(self, key).await
    }
    async fn write(&self, key: &str, version: Option<u64>, row: Value) -> Result<(), PluginFault> {
        put(self, key, version, row).await.map(|_| ())
    }
}

pub async fn save_live(
    store: &impl Store,
    alerts: &Alerts,
    id: &str,
    result: &Value,
    verdict: Option<&str>,
    check: Check<'_>,
) -> Result<(), PluginFault> {
    let audio = matches!(check, Check::Audio);
    let key = if audio {
        audio_key(id)
    } else {
        account_key(id)
    };
    let mut record = result.clone();
    if alerts.enabled()
        && let Check::Manual { runs, .. } = check
    {
        record[SIZE] = json!(runs);
    }
    for _ in 0..5 {
        let (v, mut row) = store.read(&key).await?;
        if row["results"]
            .as_array()
            .is_some_and(|rs| rs.iter().any(|r| r["run_id"] == record["run_id"]))
        {
            return Ok(());
        }
        merge_history(&mut row, std::slice::from_ref(&record));
        if !audio && let Some(verdict) = verdict {
            row["verdict"] = json!(verdict);
        }
        let history = row["results"].as_array().unwrap();
        let pending = if alerts.enabled() && history.contains(&record) {
            candidate(id, &record, verdict, &check, history).filter(|card| claim(&mut row, card))
        } else {
            None
        };
        fit_metadata(&mut row);
        match store.write(&key, v, row).await {
            Ok(()) => {
                // Audio has a second, separately versioned account write.
                // Partial saves and lost CAS races must never emit a DM.
                if audio && let Some(v) = verdict {
                    save_verdict(store, id, v).await?;
                }
                if let Some(card) = pending {
                    alerts.submit(card);
                }
                return Ok(());
            }
            Err(e) if e.code == ErrorCode::Conflict => continue,
            Err(e) => return Err(e),
        }
    }
    Err(PluginFault::new(
        ErrorCode::Conflict,
        if audio {
            "音频快检结果保存冲突，请刷新查看记录"
        } else {
            "结果保存冲突，请刷新查看记录"
        },
    ))
}

async fn save_verdict(store: &impl Store, id: &str, verdict: &str) -> Result<(), PluginFault> {
    let key = account_key(id);
    for _ in 0..5 {
        let (v, mut row) = store.read(&key).await?;
        row["verdict"] = json!(verdict);
        match store.write(&key, v, row).await {
            Ok(()) => return Ok(()),
            Err(e) if e.code == ErrorCode::Conflict => continue,
            Err(e) => return Err(e),
        }
    }
    Err(PluginFault::new(
        ErrorCode::Conflict,
        "账号状态保存冲突，请刷新查看记录",
    ))
}

#[cfg(test)]
mod tests;

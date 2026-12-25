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
}

pub fn public_state(mut row: Value) -> Value {
    if let Some(o) = row.as_object_mut() {
        o.remove(CLAIMS);
    }
    if let Some(records) = row.get_mut("results").and_then(Value::as_array_mut) {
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

// Keep the most recent claims across both modes on the account. For audio
// the verdict CAS is the final business write, not the earlier history CAS.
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

fn round_of(r: &Value) -> Option<&str> {
    r["run_id"]
        .as_str()?
        .rsplit_once('.')
        .map(|(round, _)| round)
}

// Remove one optional item, oldest first. Protect the active manual round
// and the newest claim until unrelated metadata has been exhausted.
// Return the exact reduction in compact JSON bytes, not a character count.
fn shed(row: &mut Value, active: Option<&str>, include_protected: bool) -> Option<usize> {
    if let Some(ids) = row.get_mut(CLAIMS).and_then(Value::as_array_mut)
        && ids.len() > 1
    {
        return Some(ids.remove(0).to_string().len() + 1);
    }
    if let Some(records) = row.get_mut("results").and_then(Value::as_array_mut) {
        for r in records {
            if active.is_some() && round_of(r) == active {
                continue;
            }
            if let Some(size) = r.as_object_mut().and_then(|o| o.remove(SIZE)) {
                // Each native result also contains run_id, time, status, ...
                return Some(SIZE.len() + 4 + size.to_string().len());
            }
        }
    }
    if !include_protected {
        return None;
    }
    // During a live partial round this last claim belongs to a different
    // result; preserve the active evidence as long as possible.
    if let Some(ids) = row.as_object_mut()?.remove(CLAIMS) {
        return Some(CLAIMS.len() + 4 + ids.to_string().len());
    }
    if active.is_some() {
        return shed(row, None, true);
    }
    None
}

const MAX_VALUE_BYTES: usize = 262144;

fn fit_metadata(row: &mut Value, active: Option<&str>) {
    let mut bytes = row.to_string().len();
    while bytes > MAX_VALUE_BYTES {
        let Some(freed) = shed(row, active, true) else {
            break;
        };
        bytes = bytes.saturating_sub(freed);
    }
}

// Namespace headroom is unknown. On a definite Capacity rejection first
// try one eviction, then retain only the protected evidence/latest claim,
// finally try business data alone. No request per stored fingerprint.
fn compact(row: &mut Value, active: Option<&str>, retry: usize) -> bool {
    if retry == 0 {
        return shed(row, active, true).is_some();
    }
    if retry == 1 && shed(row, active, false).is_some() {
        while shed(row, active, false).is_some() {}
        return true;
    }
    let mut changed = false;
    while shed(row, active, true).is_some() {
        changed = true
    }
    changed
}

fn claimed(row: &Value, card: &Card) -> bool {
    row[CLAIMS]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|id| id == &card.uuid))
}

// The closure captures a fixed expected version. A conflict escapes to
// the caller's read/merge loop. Only a claim actually saved may be sent.
async fn write_account<T, F>(
    mut row: Value,
    active: Option<&str>,
    pending: Option<Card>,
    mut write: impl FnMut(Value) -> F,
) -> Result<(T, Option<Card>), PluginFault>
where
    F: Future<Output = Result<T, PluginFault>>,
{
    let pending = pending.filter(|c| claim(&mut row, c));
    fit_metadata(&mut row, active);
    let mut retry = 0;
    loop {
        match write(row.clone()).await {
            Ok(v) => return Ok((v, pending.filter(|c| claimed(&row, c)))),
            Err(e) if e.code == ErrorCode::Capacity && compact(&mut row, active, retry) => {
                retry += 1
            }
            Err(e) => return Err(e),
        }
    }
}

// Deadline, settings-toggle and import writes can also encounter metadata
// left by earlier detections. They cannot create a notification.
pub async fn put_account(
    host: &HostClient,
    key: &str,
    version: Option<u64>,
    row: Value,
) -> Result<u64, PluginFault> {
    write_account(row, None, None, |value| put(host, key, version, value))
        .await
        .map(|(v, _)| v)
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
        && is_wrong(result)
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
        let history = row["results"].as_array().unwrap();
        let pending = if alerts.enabled() && history.contains(&record) {
            candidate(id, &record, verdict, &check, history)
        } else {
            None
        };

        let saved = if audio {
            // Do not spend shared quota on an audio claim before saving the
            // verdict. A failed second write must not send or be replayed.
            save_audio_history(store, id, &key, v, row, pending).await
        } else {
            if let Some(verdict) = verdict {
                row["verdict"] = json!(verdict);
            }
            let mut active = None;
            if let Check::Manual { round, runs } = check {
                if record["run_id"] == format!("{round}.{}", runs.saturating_sub(1)) {
                    // Once closed, the durable claim replaces the temporary
                    // provenance; a replay is not a new last write.
                    for r in row["results"].as_array_mut().unwrap() {
                        if round_of(r) == Some(round)
                            && let Some(o) = r.as_object_mut()
                        {
                            o.remove(SIZE);
                        }
                    }
                } else {
                    active = Some(round)
                }
            }
            write_account(row, active, pending, |value| store.write(&key, v, value))
                .await
                .map(|(_, card)| card)
        };
        let mut card = match saved {
            Ok(card) => card,
            Err(e) if e.code == ErrorCode::Conflict => continue,
            Err(e) => return Err(e),
        };
        if audio && let Some(verdict) = verdict {
            card = save_verdict(store, id, verdict, card).await?;
        }
        if let Some(card) = card {
            alerts.submit(card);
        }
        return Ok(());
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

// An existing ledger on this account may already occupy the last bytes
// of the shared namespace. Never change other accounts or trim history.
async fn save_audio_history(
    store: &impl Store,
    id: &str,
    key: &str,
    v: Option<u64>,
    row: Value,
    mut pending: Option<Card>,
) -> Result<Option<Card>, PluginFault> {
    let mut retry = 0;
    loop {
        match store.write(key, v, row.clone()).await {
            Ok(()) => return Ok(pending),
            Err(e)
                if e.code == ErrorCode::Capacity
                    && row.to_string().len() <= MAX_VALUE_BYTES
                    && retry < 3 =>
            {
                let account = account_key(id);
                let (version, mut old) = store.read(&account).await?;
                pending = pending.filter(|c| !claimed(&old, c));
                if !compact(&mut old, None, retry) {
                    return Err(e);
                }
                store.write(&account, version, old).await?;
                retry += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn save_verdict(
    store: &impl Store,
    id: &str,
    verdict: &str,
    pending: Option<Card>,
) -> Result<Option<Card>, PluginFault> {
    let key = account_key(id);
    for _ in 0..5 {
        let (v, mut row) = store.read(&key).await?;
        row["verdict"] = json!(verdict);
        match write_account(row, None, pending.clone(), |value| {
            store.write(&key, v, value)
        })
        .await
        {
            Ok(((), card)) => return Ok(card),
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

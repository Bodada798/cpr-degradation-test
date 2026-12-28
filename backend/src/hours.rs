//! Versioned service hours: native state by default, legacy gateway by explicit opt-in.
use crate::{
    state::{fault, get, put},
    window::InspectionWindow,
};
use gateway_plugin_sdk::{PluginFault, client::HostClient};
use serde_json::{Value, json};
const KEY: &str = "service_hours_v1";

pub fn external() -> bool {
    std::env::var_os("CPR_RELAY_SOCKET").is_some_and(|s| !s.is_empty())
}

fn defaults() -> Value {
    json!({"enabled":false,"start":"01:00","end":"07:00","offset":480,"days":127,"gate":false})
}

fn parse(input: &Value) -> Result<InspectionWindow, PluginFault> {
    if !input["gate"].is_boolean() {
        return Err(fault("请选择是否暂停 API"));
    }
    InspectionWindow::native(input)
}

pub async fn current(host: &HostClient) -> Result<Value, PluginFault> {
    let (v, data) = get(host, KEY).await?;
    let mut out = if v.is_some() { data } else { defaults() };
    parse(&out)?;
    out["version"] = json!(v.unwrap_or(0));
    out["can_gate"] = json!(cfg!(feature = "api-hours"));
    out["external"] = json!(false);
    Ok(out)
}

pub async fn manage(host: &HostClient, input: Option<Value>) -> Result<Value, PluginFault> {
    if external() {
        let mut reply = crate::relay::request(input).await?;
        reply["external"] = json!(true);
        return Ok(reply);
    }
    if let Some(v) = input {
        let expected = v["version"]
            .as_u64()
            .ok_or_else(|| fault("请重新读取时段"))?;
        let data = json!({"enabled":v["enabled"],"gate":v["gate"],"start":v["start"],"end":v["end"],"offset":v["offset"],"days":v["days"]});
        parse(&data)?;
        if !cfg!(feature = "api-hours") && data["gate"] == true {
            return Err(fault("普通构建不处理 API 请求"));
        }
        put(host, KEY, (expected != 0).then_some(expected), data).await?;
    }
    current(host).await
}
#[cfg(feature = "api-hours")]
pub async fn intercept(
    call: gateway_plugin_sdk::client::HttpCall,
) -> Result<gateway_plugin_sdk::client::HttpResponse, PluginFault> {
    use gateway_plugin_sdk::client::{HttpBody, HttpResponse};
    // Do not read headers, query parameters or body. Path scope is enforced by the manifest.
    if !external() {
        let v = current(&call.host).await?;
        if v["gate"] == true && !parse(&v)?.is_open(chrono::Utc::now().timestamp_millis()) {
            return Ok(HttpResponse::new(
                503,
                HttpBody::from_bytes(
                    br#"{"error":{"code":"service_paused","message":"Outside service hours"}}"#
                        .to_vec(),
                ),
            ));
        }
    }
    call.next.run(call.request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    const MON: i64 = 4 * 86_400_000;
    const H: i64 = 3_600_000;
    #[test]
    fn fresh_install_needs_no_gateway() {
        let v = defaults();
        assert_eq!(v["gate"], false);
        let w = parse(&v).unwrap();
        for hour in 0..168 {
            assert!(w.is_open(MON + hour * H));
        }
    }
    #[test]
    fn monday_night_at_utc_plus_eight() {
        let mut v = defaults();
        v["days"] = json!(1);
        v["enabled"] = json!(true);
        v["start"] = json!("23:00");
        let w = parse(&v).unwrap();
        assert!(w.is_open(MON + 15 * H - 1));
        assert_eq!(w.next_allowed(MON + 15 * H), MON + 23 * H);
        assert!(!w.is_open(MON + 22 * H));
        assert!(w.is_open(MON + 23 * H));
        assert!(w.is_open(MON + 39 * H));
    }
    #[test]
    fn invalid_schedule_is_rejected() {
        for (k, bad) in [
            ("days", json!(0)),
            ("days", json!(128)),
            ("start", json!("24:00")),
            ("end", json!("01:00")),
            ("offset", json!(900)),
            ("gate", json!("yes")),
        ] {
            let mut v = defaults();
            v[k] = bad;
            assert!(parse(&v).is_err());
        }
    }
    #[test]
    fn negative_offset_and_week_rollover() {
        let v = json!({"days":64,"offset":-300,"enabled":true,"gate":false,"start":"23:00","end":"01:00"});
        let w = parse(&v).unwrap();
        assert_eq!(w.next_allowed(MON + 4 * H), MON + 6 * H);
        assert!(w.is_open(MON + 6 * H));
    }
    #[test]
    fn manifests_differ_only_by_opt_in_middleware() {
        let base: Value = serde_json::from_slice(include_bytes!("../../plugin.json")).unwrap();
        let mut opt: Value =
            serde_json::from_slice(include_bytes!("../../plugin-hours.json")).unwrap();
        let middleware = opt["contributes"]
            .as_object_mut()
            .unwrap()
            .remove("middleware")
            .unwrap();
        assert_eq!(middleware["httpPaths"], json!(["/v1", "/v1/*"]));
        assert_eq!(opt, base);
    }
}

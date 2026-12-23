//! The gateway owns the schedule. Never report a local default when it is unreachable.
use crate::state::fault;
use gateway_plugin_sdk::PluginFault;
use serde_json::{Value, json};
#[cfg(unix)]
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

#[cfg(unix)]
fn exchange(body: Value) -> io::Result<Value> {
    let path = std::env::var_os("CPR_RELAY_SOCKET")
        .unwrap_or_else(|| "/run/cpr-relay/control.sock".into());
    let mut socket = UnixStream::connect(path)?;
    let timeout = Some(Duration::from_secs(3));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    writeln!(socket, "{body}")?;
    let mut line = String::new();
    BufReader::new(socket.take(2048)).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

#[cfg(not(unix))]
fn exchange(_: Value) -> std::io::Result<Value> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub async fn request(body: Option<Value>) -> Result<Value, PluginFault> {
    let data = match body {
        None => json!("read"),
        Some(v) if v.is_object() && v.to_string().len() < 512 => v,
        _ => return Err(fault("中转服务时间段格式无效")),
    };
    let reply = tokio::task::spawn_blocking(move || exchange(data))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| fault("无法连接中转网关，请重新读取确认当前时间段"))?;
    match reply["error"].as_str() {
        Some(message) => Err(fault(message)),
        None => Ok(reply),
    }
}

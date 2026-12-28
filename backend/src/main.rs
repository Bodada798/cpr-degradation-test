//! 糖果/鹈鹕/音频快检降智测试管理、历史与自动巡检，模型执行和状态归宿主所有
mod alerts;
mod audio;
mod evaluation;
mod hours;
mod pelican;
mod relay;
mod results;
mod state;
mod window;

use gateway_plugin_sdk::{
    CallBudgets, Stage,
    client::{Empty, PluginBuilder, PluginSession, SessionConfig, TypedReply, methods},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunKind {
    Candy,
    Pelican,
    Audio,
}

pub(crate) type Running = Arc<Mutex<HashMap<String, RunKind>>>;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = PluginSession::accept(
        tokio::io::stdin(),
        tokio::io::stdout(),
        SessionConfig::default(),
    )
    .await?;
    session.set_call_budgets(CallBudgets::from([
        (Stage::Management, 3_660_000),
        (Stage::Maintenance, 1_860_000),
    ]))?;
    let running: Running = Arc::default();
    let pelican_queue: Arc<evaluation::PelicanQueue> = Arc::default();
    let alerts = alerts::Alerts::from_config(&session.handshake().configuration);
    let manual_alerts = alerts.clone();
    let management = running.clone();
    let management_queue = pelican_queue.clone();
    #[cfg(feature = "api-hours")]
    let builder = PluginBuilder::from_json(include_bytes!("../../plugin-hours.json"))?
        .middleware(hours::intercept)?;
    #[cfg(not(feature = "api-hours"))]
    let builder = PluginBuilder::from_json(include_bytes!("../../plugin.json"))?;
    let plugin = builder
        .management(evaluation::registration(), move |call| {
            let running = management.clone();
            let queue = management_queue.clone();
            let alerts = manual_alerts.clone();
            async move { evaluation::handle(call, running, queue, alerts).await }
        })?
        .on(methods::RECONCILE, move |call| {
            let running = running.clone();
            let queue = pelican_queue.clone();
            let alerts = alerts.clone();
            async move {
                evaluation::reconcile(call.host, call.cancellation, running, queue, alerts).await?;
                Ok(TypedReply::new(Empty {}))
            }
        })?
        .build()?;
    session.run(plugin).await?;
    Ok(())
}

#[test]
fn validates_public_manifest() {
    assert_eq!(gateway_plugin_sdk::PROTOCOL_VERSION, 9);
    PluginBuilder::from_json(include_bytes!("../../plugin.json")).unwrap();
    PluginBuilder::from_json(include_bytes!("../../plugin-hours.json")).unwrap();
}

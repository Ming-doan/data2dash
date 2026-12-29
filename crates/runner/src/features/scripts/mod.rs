//! Protocol handlers for running scripts in the Deno sandbox.

use std::sync::Arc;

use bytes::Bytes;
use data2dash_protocol::{
    Failure, Handlers, Incoming,
    scripts::{RunScript, RunScriptAnswer, ScriptEvent},
};
use tokio::sync::mpsc;

use super::FeatureContext;
use crate::scripts::{ScriptError, ScriptRunner};

pub fn handlers(context: &FeatureContext) -> Handlers {
    let runner = context.scripts.clone();
    Handlers::new().on(move |req: RunScript, incoming: Incoming<RunScript>| {
        let runner = runner.clone();
        async move { handle_run_script(&runner, req, &incoming).await }
    })
}

async fn handle_run_script(
    runner: &Arc<ScriptRunner>,
    req: RunScript,
    incoming: &Incoming<RunScript>,
) -> Result<RunScriptAnswer, Failure> {
    let (events_tx, mut events_rx) = mpsc::channel::<ScriptEvent>(512);
    let (rows_tx, mut rows_rx) = mpsc::channel::<Bytes>(4);

    let forward_events = async {
        while let Some(ev) = events_rx.recv().await {
            if incoming.emit(&ev).await.is_err() {
                break;
            }
        }
    };

    let forward_rows = async {
        while let Some(chunk) = rows_rx.recv().await {
            if incoming.send(chunk).await.is_err() {
                break;
            }
        }
    };

    let run_fut = runner.run(req, events_tx, rows_tx, incoming.stop().clone());
    let (res, (), ()) = tokio::join!(run_fut, forward_events, forward_rows);
    res.map_err(ScriptError::to_failure)
}

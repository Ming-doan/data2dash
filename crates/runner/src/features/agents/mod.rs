//! Protocol handlers for the AI program of this runner.

use std::sync::Arc;

use data2dash_protocol::{
    Failure, Handlers, Incoming,
    agents::{DeleteSession, GetAgentStatus, RunTurn, TurnDone},
};

use super::FeatureContext;
use crate::agents::Agents;

pub fn handlers(context: &FeatureContext) -> Handlers {
    let status = context.agents.clone();
    let turns = context.agents.clone();
    let delete = context.agents.clone();

    Handlers::new()
        .on(move |_: GetAgentStatus, _| {
            let agents = status.clone();
            async move { Ok::<_, Failure>(agents.status().await) }
        })
        .on(move |request: RunTurn, incoming: Incoming<RunTurn>| {
            let agents = turns.clone();
            async move { run_turn(&agents, request, &incoming).await }
        })
        .on(move |request: DeleteSession, _| {
            let agents = delete.clone();
            async move {
                let deleted = agents.delete_session(request.chat_id).await;
                deleted.map_err(Failure::from)
            }
        })
}

/// The turn has a task of its own. When this handler is dropped, the events close and end it.
async fn run_turn(
    agents: &Arc<Agents>,
    request: RunTurn,
    incoming: &Incoming<RunTurn>,
) -> Result<TurnDone, Failure> {
    let mut turn = agents.start(request, incoming.stop().clone());
    while let Some(event) = turn.events.recv().await {
        incoming.emit(&event).await?;
    }
    Ok(turn.result().await?)
}

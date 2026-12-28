//! The life of one runner connection, from the first message to the end.

use std::sync::Arc;

use data2dash_protocol::{
    Handlers, Peer,
    handshake::{AuthChannel, HandshakeError, receive_hello, send},
    limits::HANDSHAKE_LIMIT,
    message::{Refused, Welcome, refusal},
    transport::{CloseReason, Transport, TransportError},
    version::{Outdated, negotiate},
};
use tokio::time::timeout;

use super::{
    auth::{AuthError, RunnerIdentity},
    registry::{Runners, Status, publish},
};
use crate::{features::live::Hub, state::AppState};

struct Accepted {
    identity: RunnerIdentity,
    version: u32,
    software: String,
}

pub async fn run(mut transport: Transport, state: &AppState) {
    let accepting = accept(&mut transport, &state.runners, &state.live);
    let accepted = tokio::select! {
        accepted = timeout(HANDSHAKE_LIMIT, accepting) => accepted,
        () = state.shutdown.cancelled() => return transport.close(stopping()).await,
    };
    let accepted = match accepted {
        Ok(Ok(accepted)) => accepted,
        Ok(Err(error)) => {
            tracing::info!(%error, "a runner was not accepted");
            return transport.close(goodbye(&error)).await;
        }
        Err(_) => {
            tracing::info!("a runner did not finish the handshake in time");
            let late = CloseReason::new(CloseReason::PROTOCOL_ERROR, "the handshake took too long");
            return transport.close(late).await;
        }
    };

    let Accepted {
        identity,
        version,
        software,
    } = accepted;
    // Runners have nothing to ask the server yet, so there are no handlers.
    let handlers = Arc::new(Handlers::new());
    let (peer, connection) = Peer::new(transport, version, handlers, state.runners.timing);
    let presence = state.runners.connect(identity, peer.clone(), &state.live);
    let runner_id = identity.runner_id;
    // Quoted and cut, because the runner may send any text.
    let software: String = software.chars().take(64).collect();
    tracing::info!(%runner_id, version, ?software, "a runner is online");

    let mut running = std::pin::pin!(connection.run());
    let ended = tokio::select! {
        ended = &mut running => ended,
        () = state.shutdown.cancelled() => {
            peer.close(stopping());
            running.await
        }
    };
    drop(presence);
    tracing::info!(%runner_id, reason = %ended, "a runner connection ended");
}

async fn accept(
    transport: &mut Transport,
    runners: &Runners,
    live: &Hub,
) -> Result<Accepted, AuthError> {
    let hello = receive_hello(transport).await?;
    let mut channel = AuthChannel::new(transport);
    let identity = match runners.auth.authenticate(&hello, &mut channel).await {
        Ok(identity) => identity,
        Err(error) => {
            let code = match error {
                AuthError::Refused => refusal::UNAUTHORIZED,
                AuthError::Unavailable => refusal::UNAVAILABLE,
                AuthError::Handshake(_) => return Err(error),
            };
            send(transport, &refused(code, runners)).await?;
            return Err(error);
        }
    };

    // After the identity, so that the account can be told which runner needs an update.
    let version = match negotiate(runners.versions, hello.versions) {
        Ok(version) => version,
        Err(outdated) => {
            let code = match outdated {
                Outdated::Runner => {
                    publish(live, identity, Status::UpdateNeeded);
                    refusal::UPDATE_RUNNER
                }
                Outdated::Server => refusal::UPDATE_SERVER,
            };
            let refused = refused(code, runners);
            send(transport, &refused).await?;
            return Err(HandshakeError::Refused(refused).into());
        }
    };
    send(transport, &Welcome { version }).await?;
    Ok(Accepted {
        identity,
        version,
        software: hello.software,
    })
}

fn refused(code: &str, runners: &Runners) -> Refused {
    Refused {
        code: code.into(),
        versions: runners.versions,
    }
}

fn stopping() -> CloseReason {
    CloseReason::new(CloseReason::STOPPING, "server stops")
}

fn goodbye(error: &AuthError) -> CloseReason {
    let code = match error {
        AuthError::Handshake(HandshakeError::Violation(_)) => CloseReason::PROTOCOL_ERROR,
        AuthError::Handshake(HandshakeError::Transport(error)) => match error {
            TransportError::TooLarge => CloseReason::TOO_LARGE,
            TransportError::Invalid | TransportError::Lost => CloseReason::PROTOCOL_ERROR,
        },
        _ => CloseReason::REFUSED,
    };
    CloseReason::new(code, error.to_string())
}

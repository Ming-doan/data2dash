//! The life of one runner connection, from the first message to the end.

use std::{sync::Arc, time::Duration};

use data2dash_protocol::{
    Failure, Handlers, Incoming, Peer,
    handshake::{AuthChannel, HandshakeError, receive_hello, send},
    limits::HANDSHAKE_LIMIT,
    message::{Refused, Welcome, refusal},
    oauth::RefreshOAuthToken,
    runners::RevokeSelf,
    transport::{CloseReason, Transport, TransportError},
    version::{Outdated, negotiate},
};
use tokio::time::timeout;

use super::{
    auth::{AuthError, Authenticated, RunnerIdentity, Sighting},
    registry::{Runners, Status, publish, revoked},
};
use crate::{
    features::{
        live::Hub,
        sources::{
            RefreshFailure, SourceOAuthProvider, compute_refresh_binding, refresh_source_owner,
            verify_refresh_binding,
        },
    },
    http::client_ip::ClientIp,
    state::AppState,
};

struct Accepted {
    runner: Authenticated,
    version: u32,
    software: String,
}

pub async fn run(mut transport: Transport, address: ClientIp, state: &AppState) {
    let accepting = accept(&mut transport, address, &state.runners, &state.live);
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
        runner,
        version,
        software,
    } = accepted;
    let handlers = runner_handlers(state.clone(), runner.identity);
    let (peer, connection) = Peer::new(transport, version, handlers, state.runners.timing);
    let presence = state
        .runners
        .connect(runner, software.clone(), peer.clone(), &state.live);
    let identity = runner.identity;
    let runner_id = identity.runner_id;
    tracing::info!(%runner_id, version, ?software, "a runner is online");

    let seen = || {
        let sighting = Sighting {
            software: &software,
            update_needed: false,
        };
        state.runners.auth.seen(identity, sighting)
    };
    // The proof was checked before the server knew this connection. A revoke in between could
    // not end it, so the runner is checked again now.
    match seen().await {
        Ok(true) => {
            state
                .connections
                .spawn(crate::features::sources::flush_pending_deletions(
                    state.clone(),
                    runner_id,
                ));
            state
                .connections
                .spawn(crate::features::chats::flush_pending_deletions(
                    state.clone(),
                    runner_id,
                ));
        }
        Ok(false) => peer.close(revoked()),
        Err(_) => peer.close(CloseReason::new(CloseReason::FAILED, "cannot check")),
    }

    let mut running = std::pin::pin!(connection.run());
    let ended = tokio::select! {
        ended = &mut running => ended,
        () = state.shutdown.cancelled() => {
            peer.close(stopping());
            running.await
        }
    };
    // For the time of the last contact, stored before the browsers hear that the runner is gone
    // and read it. The cause of a failure is in the log already.
    let _ = seen().await;
    drop(presence);
    tracing::info!(%runner_id, reason = %ended, "a runner connection ended");
}

async fn accept(
    transport: &mut Transport,
    address: ClientIp,
    runners: &Runners,
    live: &Hub,
) -> Result<Accepted, AuthError> {
    let hello = receive_hello(transport).await?;
    let mut channel = AuthChannel::new(transport);
    let runner = match runners
        .auth
        .authenticate(&hello, address, &mut channel)
        .await
    {
        Ok(runner) => runner,
        Err(error) => {
            let code = match error {
                AuthError::Refused(code) => code,
                AuthError::Unavailable => refusal::UNAVAILABLE,
                AuthError::Handshake(_) => return Err(error),
            };
            send(transport, &refused(code, runners)).await?;
            return Err(error);
        }
    };

    // Cut and without control characters, because the runner may send any text.
    let software = hello.software.chars().filter(|it| !it.is_control());
    let software: String = software.take(64).collect();

    // After the identity, so that the account can be told which runner needs an update.
    let version = match negotiate(runners.versions, hello.versions) {
        Ok(version) => version,
        Err(outdated) => {
            let code = match outdated {
                Outdated::Runner => {
                    let sighting = Sighting {
                        software: &software,
                        update_needed: true,
                    };
                    runners.auth.seen(runner.identity, sighting).await?;
                    publish(live, runner.identity, Status::UpdateNeeded);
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
        runner,
        version,
        software,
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

fn runner_handlers(state: AppState, identity: RunnerIdentity) -> Arc<Handlers> {
    let agent_handlers = crate::features::agent_tools::handlers(state.clone(), identity);
    let revoke_state = state.clone();
    let refresh_state = state;
    Arc::new(
        Handlers::new()
            .on(move |_: RevokeSelf, _: Incoming<RevokeSelf>| {
                let state = revoke_state.clone();
                async move {
                    let found = state
                        .runners
                        .auth
                        .revoke(identity)
                        .await
                        .map_err(|error| {
                            tracing::error!(%error, runner_id = %identity.runner_id, "runner self-revoke failed");
                            Failure::new(Failure::INTERNAL, "database error")
                        })?;
                    if found {
                        tracing::info!(runner_id = %identity.runner_id, "a runner revoked itself");
                        state.connections.spawn(async move {
                            // Allow the protocol `Done` frame to flush before closing the socket.
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            state.runners.revoked(identity, &state.live);
                        });
                    }
                    Ok(())
                }
            })
            .on(move |req: RefreshOAuthToken, _: Incoming<RefreshOAuthToken>| {
                let state = refresh_state.clone();
                async move {
                    if !state.oauth_refresh_limits.take(identity.runner_id) {
                        return Err(Failure::new(
                            "rate_limited",
                            "too many token refresh requests",
                        ));
                    }
                    let provider = SourceOAuthProvider::named(&req.provider)
                        .ok_or_else(|| Failure::new("oauth_not_configured", "unknown provider"))?;
                    let client = match provider {
                        SourceOAuthProvider::Google => {
                            if state.config.google_sheets_ready() {
                                state.config.oauth.google()
                            } else {
                                None
                            }
                        }
                    }
                    .ok_or_else(|| {
                        Failure::new("oauth_not_configured", "provider is not configured")
                    })?;

                    let owned = refresh_source_owner(&state.db, req.source_id, identity.runner_id)
                        .await
                        .map_err(|error| {
                            tracing::error!(%error, source_id = %req.source_id, "source lookup failed");
                            Failure::new(Failure::INTERNAL, "database error")
                        })?
                        .filter(|owned| provider.supports_kind(&owned.kind))
                        .ok_or_else(|| {
                            Failure::new("forbidden", "source is not owned by this runner")
                        })?;

                    if !verify_refresh_binding(
                        &client.secret,
                        identity.runner_id,
                        owned.project_id,
                        &owned.kind,
                        &req.refresh_token,
                        &req.binding,
                    ) {
                        return Err(Failure::new("forbidden", "invalid token binding"));
                    }

                    let mut answer = state
                        .source_oauth
                        .refresh(provider, client, &req.refresh_token)
                        .await
                        .map_err(|err| match err {
                            RefreshFailure::Revoked => {
                                Failure::new("oauth_revoked", "Google access was revoked or expired")
                            }
                            RefreshFailure::Failed => {
                                Failure::new("oauth_failed", "could not renew Google access token")
                            }
                        })?;
                    if let Some(new_refresh) = answer.refresh_token.as_deref() {
                        answer.binding = Some(compute_refresh_binding(
                            &client.secret,
                            identity.runner_id,
                            owned.project_id,
                            &owned.kind,
                            new_refresh,
                        ));
                    }
                    Ok(answer)
                }
            })
            .merge(agent_handlers),
    )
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

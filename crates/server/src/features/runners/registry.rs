use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use data2dash_protocol::{
    Call, CallError, Peer, Request, limits::Timing, transport::CloseReason, version::Versions,
};
use serde::Serialize;
use uuid::Uuid;

use super::auth::{Authenticated, RunnerAuth, RunnerIdentity};
use crate::features::live::Hub;

/// How long the account is told that two copies of a runner were seen. They meet again every
/// 30 seconds or so.
const TWICE_SHOWN: Duration = Duration::from_secs(5 * 60);

/// The runners that are connected now. They are kept in memory, so there is one server process.
#[derive(Clone)]
pub struct Runners {
    pub(super) auth: Arc<dyn RunnerAuth>,
    pub(super) versions: Versions,
    pub(super) timing: Timing,
    connected: Arc<Mutex<HashMap<Uuid, Connected>>>,
}

struct Connected {
    account_id: Uuid,
    peer: Peer,
    software: String,
    /// Tells connections of the same runner apart.
    connection_id: Uuid,
    /// Tells programs with the same keys apart.
    instance_id: Uuid,
    /// The other program from which this one took the connection.
    replaced: Option<Uuid>,
    /// When a program came back that another one had replaced. So both are alive.
    twice_at: Option<Instant>,
}

impl Connected {
    fn is_twice(&self) -> bool {
        self.twice_at.is_some_and(|at| at.elapsed() < TWICE_SHOWN)
    }
}

/// What the owner may know about an open connection.
pub(super) struct ConnectionInfo {
    pub software: String,
    pub connected_twice: bool,
}

/// A runner stays connected as long as this exists.
pub(super) struct Presence {
    runners: Runners,
    live: Hub,
    identity: RunnerIdentity,
    connection_id: Uuid,
}

/// The event for browsers when a runner of their account comes, goes or is too old.
#[derive(Serialize)]
#[serde(tag = "type", rename = "runner_status")]
struct StatusChanged {
    runner_id: Uuid,
    status: Status,
    /// Only sent when it is true.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    connected_twice: bool,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Online,
    Offline,
    UpdateNeeded,
    Revoked,
}

pub(super) fn publish(live: &Hub, identity: RunnerIdentity, status: Status) {
    publish_with(live, identity, status, false);
}

fn publish_with(live: &Hub, identity: RunnerIdentity, status: Status, connected_twice: bool) {
    let event = StatusChanged {
        runner_id: identity.runner_id,
        status,
        connected_twice,
    };
    live.publish(identity.account_id, &event);
}

impl Runners {
    pub fn new(auth: impl RunnerAuth) -> Self {
        Self {
            auth: Arc::new(auth),
            versions: Versions::SUPPORTED,
            timing: Timing::default(),
            connected: Arc::default(),
        }
    }

    pub fn with_timing(self, timing: Timing) -> Self {
        Self { timing, ..self }
    }

    pub fn with_versions(self, versions: Versions) -> Self {
        Self { versions, ..self }
    }

    /// The connection to a runner, if it is online. The caller has checked that the user may use
    /// this runner.
    pub fn get(&self, runner_id: Uuid) -> Option<Peer> {
        self.lock().get(&runner_id).map(|it| it.peer.clone())
    }

    /// Sends a request to a runner. The caller has checked that the user may use this runner.
    pub async fn call<R: Request>(
        &self,
        runner_id: Uuid,
        request: R,
        timeout: Duration,
    ) -> Result<Call<R>, CallError> {
        let peer = self.get(runner_id).ok_or(CallError::Disconnected)?;
        peer.call(request, timeout).await
    }

    pub(super) fn connection(&self, runner_id: Uuid) -> Option<ConnectionInfo> {
        self.lock().get(&runner_id).map(|it| ConnectionInfo {
            software: it.software.clone(),
            connected_twice: it.is_twice(),
        })
    }

    /// Adds a connection. An older one of the same runner ends: its network is probably gone, and
    /// the server has not noticed yet. The other reason is a copy of the runner's data folder.
    /// Then the two take the connection from each other, and the account is told.
    pub(super) fn connect(
        &self,
        runner: Authenticated,
        software: String,
        peer: Peer,
        live: &Hub,
    ) -> Presence {
        let Authenticated {
            identity,
            instance_id,
        } = runner;
        let connection_id = Uuid::now_v7();
        let mut new = Connected {
            account_id: identity.account_id,
            peer,
            software,
            connection_id,
            instance_id,
            replaced: None,
            twice_at: None,
        };
        let mut connected = self.lock();
        if let Some(old) = connected.remove(&identity.runner_id) {
            let is_other = old.instance_id != instance_id;
            let came_back = is_other && old.replaced == Some(instance_id);
            new.replaced = if is_other {
                Some(old.instance_id)
            } else {
                old.replaced
            };
            new.twice_at = if came_back {
                Some(Instant::now())
            } else {
                old.twice_at
            };
            old.peer
                .close(CloseReason::new(CloseReason::REPLACED, "replaced"));
        }
        let twice = new.is_twice();
        connected.insert(identity.runner_id, new);
        // Published under the lock, so that browsers see the changes in their real order.
        publish_with(live, identity, Status::Online, twice);
        drop(connected);
        if twice {
            tracing::warn!(runner_id = %identity.runner_id, "a runner is connected twice");
        }
        Presence {
            runners: self.clone(),
            live: live.clone(),
            identity,
            connection_id,
        }
    }

    /// Ends the connection of a runner that was revoked. The database must know it already, so
    /// that a runner in the middle of its handshake is refused as well.
    pub(super) fn revoked(&self, identity: RunnerIdentity, live: &Hub) {
        let mut connected = self.lock();
        if let Some(old) = connected.remove(&identity.runner_id) {
            old.peer.close(revoked());
        }
        publish(live, identity, Status::Revoked);
    }

    /// Ends the connections of all runners of an account. Whoever deletes an account calls this
    /// after its rows are gone from the database.
    pub fn disconnect_account(&self, account_id: Uuid) {
        self.lock().retain(|_, it| {
            let stays = it.account_id != account_id;
            if !stays {
                it.peer.close(revoked());
            }
            stays
        });
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Connected>> {
        self.connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) fn revoked() -> CloseReason {
    CloseReason::new(CloseReason::REVOKED, "revoked")
}

impl Drop for Presence {
    fn drop(&mut self) {
        let mut connected = self.runners.lock();
        let runner_id = self.identity.runner_id;
        let is_current = connected
            .get(&runner_id)
            .is_some_and(|it| it.connection_id == self.connection_id);
        if is_current {
            connected.remove(&runner_id);
            publish(&self.live, self.identity, Status::Offline);
        }
    }
}

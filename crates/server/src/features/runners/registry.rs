use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use data2dash_protocol::{
    Call, CallError, Peer, Request, limits::Timing, transport::CloseReason, version::Versions,
};
use serde::Serialize;
use uuid::Uuid;

use super::auth::{RunnerAuth, RunnerIdentity};
use crate::features::live::Hub;

/// The runners that are connected now. They are kept in memory, so there is one server process.
#[derive(Clone)]
pub struct Runners {
    pub(super) auth: Arc<dyn RunnerAuth>,
    pub(super) versions: Versions,
    pub(super) timing: Timing,
    connected: Arc<Mutex<HashMap<Uuid, Connected>>>,
}

struct Connected {
    peer: Peer,
    /// Tells connections of the same runner apart.
    connection_id: Uuid,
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
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Online,
    Offline,
    UpdateNeeded,
}

pub(super) fn publish(live: &Hub, identity: RunnerIdentity, status: Status) {
    let event = StatusChanged {
        runner_id: identity.runner_id,
        status,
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

    /// Adds a connection. An older one of the same runner ends: its network is probably gone, and
    /// the server has not noticed yet.
    pub(super) fn connect(&self, identity: RunnerIdentity, peer: Peer, live: &Hub) -> Presence {
        let connection_id = Uuid::now_v7();
        let mut connected = self.lock();
        let new = Connected {
            peer,
            connection_id,
        };
        if let Some(old) = connected.insert(identity.runner_id, new) {
            old.peer
                .close(CloseReason::new(CloseReason::REPLACED, "replaced"));
        }
        // Published under the lock, so that browsers see the changes in their real order.
        publish(live, identity, Status::Online);
        drop(connected);
        Presence {
            runners: self.clone(),
            live: live.clone(),
            identity,
            connection_id,
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Connected>> {
        self.connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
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

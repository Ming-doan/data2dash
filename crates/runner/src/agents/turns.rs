//! The rules of turns, the same for every AI program: how many run and wait, how long one may
//! take, and which session a chat continues.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use data2dash_protocol::agents::{AgentState, AgentStatus, RunTurn, TurnDone, TurnEvent};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinHandle,
    time::sleep,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    AgentAdapter, AgentError, AgentEvent, ChatRow, Chats, Login, Turn, login_home, stored_login,
    tools::{self, ToolHost},
};
use crate::{
    layout::DataLayout,
    wizard::config_store::{AgentKind, AiConfig},
};

/// Until the tools of the platform exist, the program only talks.
const INSTRUCTIONS: &str =
    "You are the assistant of Data2Dash. You have no tools here. Answer in the user's language.";
const EVENTS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct TurnLimits {
    /// For one message, from the moment the turn gets a place.
    pub time: Duration,
    pub tool_calls: u32,
    /// Turns that run at once.
    pub at_once: usize,
    /// Turns that wait for one of these places.
    pub waiting: usize,
}

impl Default for TurnLimits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(600),
            tool_calls: 50,
            at_once: 2,
            waiting: 8,
        }
    }
}

pub struct Agents {
    layout: DataLayout,
    chats: Chats,
    limits: TurnLimits,
    adapters: Vec<(AgentKind, Arc<dyn AgentAdapter>)>,
    tool_host: Option<Arc<ToolHost>>,
    /// Running and waiting turns together.
    places: Arc<Semaphore>,
    running: Arc<Semaphore>,
    busy_chats: Mutex<HashSet<Uuid>>,
}

/// A turn that was started. It goes on in a task of its own until the program is gone.
pub struct RunningTurn {
    pub events: mpsc::Receiver<TurnEvent>,
    done: JoinHandle<Result<TurnDone, AgentError>>,
}

impl RunningTurn {
    /// Read the events to their end first.
    pub async fn result(self) -> Result<TurnDone, AgentError> {
        self.done
            .await
            .unwrap_or_else(|_| Err(AgentError::Failed("the turn broke off".to_owned())))
    }
}

/// Keeps a second turn of the same chat out.
struct ChatClaim {
    agents: Arc<Agents>,
    chat_id: Uuid,
}

impl Drop for ChatClaim {
    fn drop(&mut self) {
        self.agents.busy_chats().remove(&self.chat_id);
    }
}

impl Agents {
    #[must_use]
    pub fn new(
        layout: DataLayout,
        chats: Chats,
        limits: TurnLimits,
        adapters: Vec<(AgentKind, Arc<dyn AgentAdapter>)>,
    ) -> Self {
        Self {
            layout,
            chats,
            limits,
            adapters,
            tool_host: None,
            places: Arc::new(Semaphore::new(limits.at_once + limits.waiting)),
            running: Arc::new(Semaphore::new(limits.at_once)),
            busy_chats: Mutex::default(),
        }
    }

    #[must_use]
    pub fn with_tools(mut self, tool_host: Arc<ToolHost>) -> Self {
        self.tool_host = Some(tool_host);
        self
    }

    pub async fn status(&self) -> AgentStatus {
        let mut status = AgentStatus {
            agent: String::new(),
            state: AgentState::NotSetUp,
            version: None,
            minimum_version: None,
            login_method: None,
            login_ends_at: None,
        };
        let config = match AiConfig::load(&self.layout) {
            Ok(Some(config)) => config,
            Ok(None) => return status,
            Err(error) => {
                tracing::warn!(%error, "cannot read the settings of the AI program");
                return status;
            }
        };
        status.agent = config.agent.as_str().to_owned();
        status.login_method = Some(config.auth_method.as_str().to_owned());
        let Some(adapter) = self.adapter(config.agent) else {
            status.state = AgentState::NotSupported;
            return status;
        };
        let checked = match stored_login(&self.layout, &config) {
            Ok(login) => adapter.check(&login).await,
            Err(error) => Err(error),
        };
        checked.unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot check the AI program");
            status.state = AgentState::Unknown;
            status
        })
    }

    /// Runs one message. Cancelling `stop` ends it, and so does dropping the events.
    pub fn start(self: &Arc<Self>, turn: RunTurn, stop: CancellationToken) -> RunningTurn {
        let (events, receiver) = mpsc::channel(EVENTS);
        let done = tokio::spawn(self.clone().run(turn, events, stop));
        RunningTurn {
            events: receiver,
            done,
        }
    }

    /// Removes the session of a chat and what the program wrote about it.
    pub async fn delete_session(self: &Arc<Self>, chat_id: Uuid) -> Result<(), AgentError> {
        let _claim = self.claim(chat_id)?;
        let Some(row) = self.chats.find(chat_id)? else {
            return Ok(());
        };
        self.forget(&row).await?;
        self.chats.delete(chat_id)
    }

    async fn run(
        self: Arc<Self>,
        turn: RunTurn,
        events: mpsc::Sender<TurnEvent>,
        stop: CancellationToken,
    ) -> Result<TurnDone, AgentError> {
        let chat_id = turn.chat_id;
        let _claim = self.claim(chat_id)?;
        let _place = self
            .places
            .clone()
            .try_acquire_owned()
            .map_err(|_| AgentError::Busy)?;
        let slot = self.slot(&events, &stop).await?;
        let result = self.run_in_slot(turn, slot, events, stop).await;
        if result == Err(AgentError::SessionLost) {
            // The next try starts a new session.
            self.chats.delete(chat_id)?;
        }
        result
    }

    async fn slot(
        &self,
        events: &mpsc::Sender<TurnEvent>,
        stop: &CancellationToken,
    ) -> Result<OwnedSemaphorePermit, AgentError> {
        if let Ok(slot) = self.running.clone().try_acquire_owned() {
            return Ok(slot);
        }
        // Only news. Nobody has to read it before the turn can start.
        let _ = events.try_send(TurnEvent::Waiting);
        tokio::select! {
            slot = self.running.clone().acquire_owned() => {
                slot.map_err(|_| AgentError::Cancelled)
            }
            () = stop.cancelled() => Err(AgentError::Cancelled),
            () = events.closed() => Err(AgentError::Cancelled),
        }
    }

    async fn run_in_slot(
        &self,
        turn: RunTurn,
        slot: OwnedSemaphorePermit,
        output: mpsc::Sender<TurnEvent>,
        stop: CancellationToken,
    ) -> Result<TurnDone, AgentError> {
        let config = AiConfig::load(&self.layout)
            .map_err(AgentError::Failed)?
            .ok_or(AgentError::NotSetUp)?;
        let adapter = self.adapter(config.agent).ok_or(AgentError::NotSupported)?;
        let row = self.chats.find(turn.chat_id)?;
        if let Some(row) = &row {
            if row.project_id != turn.project_id {
                return Err(AgentError::OtherProject);
            }
            if row.agent != config.agent || row.login != config.auth_method {
                // A session never moves to another account.
                if let Err(error) = self.forget(row).await {
                    tracing::warn!(%error, "cannot remove an old session");
                }
                return Err(AgentError::SessionLost);
            }
        }
        let mut row_to_save = ChatRow {
            chat_id: turn.chat_id,
            project_id: turn.project_id,
            agent: config.agent,
            login: config.auth_method,
            session: super::SessionId(String::new()),
        };

        let (tool_tx, mut tool_rx) = mpsc::channel(EVENTS);
        let mut registration = match &self.tool_host {
            Some(host) => Some(host.register_turn(&turn, tool_tx)?),
            None => None,
        };
        let tools = registration
            .as_mut()
            .and_then(tools::TurnRegistration::take_tool_server);
        let instructions = if self.tool_host.is_some() || turn.context.is_some() {
            tools::prompt::build(turn.context.as_ref())
        } else {
            INSTRUCTIONS.to_owned()
        };

        let message = Turn {
            login: stored_login(&self.layout, &config)?,
            session: row.map(|row| row.session),
            text: turn.text,
            instructions,
            tools,
        };

        let cancel = CancellationToken::new();
        let (sender, mut receiver) = mpsc::channel(EVENTS);
        let mut run = adapter.run(message, sender, cancel.clone());
        let mut deadline = std::pin::pin!(sleep(self.limits.time));
        let mut slot = Some(slot);
        let mut tool_calls = 0;
        let mut waiting_event = None;
        let mut reason = None;
        let mut done = None;
        let mut open = true;
        let mut ready_seen = false;

        // Sending is in the same `select!`, so that a slow reader cannot hold up the limits.
        while done.is_none() || (reason.is_none() && (open || waiting_event.is_some())) {
            tokio::select! {
                result = &mut run, if done.is_none() => {
                    done = Some(result);
                    if let Some(reg) = registration.as_mut() {
                        reg.revoke();
                    }
                    // The program is gone. What is left to do is only reading.
                    slot.take();
                    receiver.close();
                }
                event = receiver.recv(), if open && waiting_event.is_none() => match event {
                    None => open = false,
                    Some(_) if reason.is_some() => {}
                    Some(AgentEvent::Ready { session, version, model }) => {
                        row_to_save.session = session;
                        tracing::debug!(%version, "the AI program is ready");
                        match self.chats.save(&row_to_save) {
                            Ok(()) => {
                                if let Some(reg) = &registration {
                                    reg.activate();
                                }
                                ready_seen = true;
                                waiting_event = Some(TurnEvent::Started { model });
                            }
                            Err(error) => reason = Some(error),
                        }
                    }
                    Some(AgentEvent::Progress(event)) => {
                        if matches!(event, TurnEvent::ToolStarted { .. }) {
                            tool_calls += 1;
                        }
                        if tool_calls > self.limits.tool_calls {
                            reason = Some(AgentError::ToolLimit);
                        } else {
                            waiting_event = Some(event);
                        }
                    }
                },
                tool_event = tool_rx.recv(), if ready_seen && waiting_event.is_none() && reason.is_none() && done.is_none() => {
                    if let Some(event) = tool_event {
                        waiting_event = Some(event);
                    }
                }
                permit = output.reserve(), if waiting_event.is_some() && reason.is_none() => {
                    match (permit, waiting_event.take()) {
                        (Ok(permit), Some(event)) => permit.send(event),
                        _ => reason = Some(AgentError::Cancelled),
                    }
                }
                () = &mut deadline, if done.is_none() && reason.is_none() => {
                    reason = Some(AgentError::TimeLimit);
                }
                () = stop.cancelled(), if reason.is_none() => reason = Some(AgentError::Cancelled),
                () = output.closed(), if reason.is_none() => reason = Some(AgentError::Cancelled),
            }
            if reason.is_some() {
                // What is left is read and dropped, so that the adapter can end.
                waiting_event = None;
                if let Some(reg) = registration.as_mut() {
                    reg.revoke();
                }
                cancel.cancel();
            }
        }

        if reason.is_none() && ready_seen {
            while let Ok(event) = tool_rx.try_recv() {
                if output.send(event).await.is_err() {
                    break;
                }
            }
        }
        if let Some(mut reg) = registration {
            reg.revoke();
        }

        match (reason, done) {
            (Some(reason), _) => Err(reason),
            (None, Some(result)) => result,
            (None, None) => Err(AgentError::Cancelled),
        }
    }

    /// Removes the files of a session from the home of the sign-in that made it.
    async fn forget(&self, row: &ChatRow) -> Result<(), AgentError> {
        let Some(adapter) = self.adapter(row.agent) else {
            return Ok(());
        };
        let login = Login::without_key(row.login, login_home(&self.layout, row.login));
        adapter.delete_session(&login, &row.session).await
    }

    fn adapter(&self, agent: AgentKind) -> Option<Arc<dyn AgentAdapter>> {
        let found = self.adapters.iter().find(|(kind, _)| *kind == agent);
        found.map(|(_, adapter)| adapter.clone())
    }

    fn claim(self: &Arc<Self>, chat_id: Uuid) -> Result<ChatClaim, AgentError> {
        if !self.busy_chats().insert(chat_id) {
            return Err(AgentError::ChatBusy);
        }
        Ok(ChatClaim {
            agents: self.clone(),
            chat_id,
        })
    }

    fn busy_chats(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        self.busy_chats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;

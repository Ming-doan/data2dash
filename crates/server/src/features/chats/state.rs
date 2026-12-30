use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct ActiveTurn {
    project_id: Uuid,
    chat_id: Uuid,
    user_id: Uuid,
    runner_id: Uuid,
    cancel: CancellationToken,
}

/// Tracks active in-flight chat turns for immediate cancellation across turn delete, chat delete,
/// project delete, runner revoke, and user deletion.
#[derive(Clone, Default)]
pub struct ChatTurns {
    active: Arc<Mutex<HashMap<Uuid, ActiveTurn>>>,
}

pub struct TurnRegistration {
    turns: ChatTurns,
    turn_id: Uuid,
}

impl Drop for TurnRegistration {
    fn drop(&mut self) {
        self.turns.lock().remove(&self.turn_id);
    }
}

impl ChatTurns {
    pub fn register(
        &self,
        turn_id: Uuid,
        project_id: Uuid,
        chat_id: Uuid,
        user_id: Uuid,
        runner_id: Uuid,
    ) -> (TurnRegistration, CancellationToken) {
        let cancel = CancellationToken::new();
        self.lock().insert(
            turn_id,
            ActiveTurn {
                project_id,
                chat_id,
                user_id,
                runner_id,
                cancel: cancel.clone(),
            },
        );
        (
            TurnRegistration {
                turns: self.clone(),
                turn_id,
            },
            cancel,
        )
    }

    pub fn cancel_turn(&self, turn_id: Uuid) -> bool {
        let token = self.lock().get(&turn_id).map(|t| t.cancel.clone());
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn cancel_chat(&self, project_id: Uuid, chat_id: Uuid) {
        self.cancel_matching(|t| t.project_id == project_id && t.chat_id == chat_id);
    }

    pub fn cancel_project(&self, project_id: Uuid) {
        self.cancel_matching(|t| t.project_id == project_id);
    }

    pub fn cancel_project_except_runner(&self, project_id: Uuid, keep_runner_id: Option<Uuid>) {
        self.cancel_matching(|t| t.project_id == project_id && Some(t.runner_id) != keep_runner_id);
    }

    pub fn cancel_project_user(&self, project_id: Uuid, user_id: Uuid) {
        self.cancel_matching(|t| t.project_id == project_id && t.user_id == user_id);
    }

    pub fn cancel_user(&self, user_id: Uuid) {
        self.cancel_matching(|t| t.user_id == user_id);
    }

    pub fn cancel_runner(&self, runner_id: Uuid) {
        self.cancel_matching(|t| t.runner_id == runner_id);
    }

    fn cancel_matching(&self, predicate: impl Fn(&ActiveTurn) -> bool) {
        let tokens: Vec<CancellationToken> = self
            .lock()
            .values()
            .filter(|t| predicate(t))
            .map(|t| t.cancel.clone())
            .collect();
        for token in tokens {
            token.cancel();
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, ActiveTurn>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

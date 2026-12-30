use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct ActiveTurn {
    reg_id: Uuid,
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
    reg_id: Uuid,
}

impl Drop for TurnRegistration {
    fn drop(&mut self) {
        let mut active = self.turns.lock();
        if active
            .get(&self.turn_id)
            .is_some_and(|t| t.reg_id == self.reg_id)
        {
            active.remove(&self.turn_id);
        }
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
        let reg_id = Uuid::now_v7();
        let cancel = CancellationToken::new();
        self.lock().insert(
            turn_id,
            ActiveTurn {
                reg_id,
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
                reg_id,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preregistered_cancel_persists_and_stale_registration_drop_does_not_evict() {
        let turns = ChatTurns::default();
        let turn_id = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();
        let user_id = Uuid::now_v7();
        let runner_id = Uuid::now_v7();

        let (winner_reg, winner_cancel) =
            turns.register(turn_id, project_id, chat_id, user_id, runner_id);
        assert!(turns.cancel_turn(turn_id));
        assert!(winner_cancel.is_cancelled());

        // A competing registration that replaces and then drops must not drop a new winner's
        // registration when reg_id differs.
        let (active_reg, active_cancel) =
            turns.register(turn_id, project_id, chat_id, user_id, runner_id);
        drop(winner_reg);
        assert!(!active_cancel.is_cancelled());
        assert!(turns.cancel_turn(turn_id));
        assert!(active_cancel.is_cancelled());
        drop(active_reg);
    }
}

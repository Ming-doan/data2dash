//! Which session of the AI program belongs to which chat, in `state/agents.db`. It outlives the
//! runner process, so a chat continues after a restart.

use std::{
    fs::OpenOptions,
    os::unix::fs::OpenOptionsExt,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{AgentError, SessionId};
use crate::{
    layout::DataLayout,
    wizard::config_store::{AgentKind, AuthMethod},
};

const DB_FILE: &str = "agents.db";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRow {
    pub chat_id: Uuid,
    pub project_id: Uuid,
    pub agent: AgentKind,
    pub login: AuthMethod,
    pub session: SessionId,
}

pub struct Chats {
    conn: Mutex<Connection>,
}

impl Chats {
    pub fn open(layout: &DataLayout) -> Result<Self, AgentError> {
        let path = layout.state_dir().join(DB_FILE);
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|error| AgentError::Failed(format!("cannot open the chat table: {error}")))?;
        let conn = Connection::open(&path).map_err(failed)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(failed)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS chats (
                chat_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                agent TEXT NOT NULL,
                login TEXT NOT NULL,
                session_id TEXT NOT NULL
            ) STRICT;
            ",
        )
        .map_err(failed)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn find(&self, chat_id: Uuid) -> Result<Option<ChatRow>, AgentError> {
        let found = self
            .conn()
            .query_row(
                "SELECT project_id, agent, login, session_id FROM chats WHERE chat_id = ?1",
                params![chat_id.to_string()],
                |row| <(String, String, String, String)>::try_from(row),
            )
            .optional()
            .map_err(failed)?;
        let Some((project_id, agent, login, session)) = found else {
            return Ok(None);
        };
        let damaged = || AgentError::Failed("the chat table is damaged".to_owned());
        Ok(Some(ChatRow {
            chat_id,
            project_id: project_id.parse().map_err(|_| damaged())?,
            agent: AgentKind::parse(&agent).map_err(|_| damaged())?,
            login: AuthMethod::ALL
                .into_iter()
                .find(|method| method.as_str() == login)
                .ok_or_else(damaged)?,
            session: SessionId(session),
        }))
    }

    pub fn save(&self, row: &ChatRow) -> Result<(), AgentError> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO chats (chat_id, project_id, agent, login, session_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    row.chat_id.to_string(),
                    row.project_id.to_string(),
                    row.agent.as_str(),
                    row.login.as_str(),
                    row.session.0,
                ],
            )
            .map_err(failed)?;
        Ok(())
    }

    pub fn delete(&self, chat_id: Uuid) -> Result<(), AgentError> {
        self.conn()
            .execute(
                "DELETE FROM chats WHERE chat_id = ?1",
                params![chat_id.to_string()],
            )
            .map_err(failed)?;
        Ok(())
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn failed(error: rusqlite::Error) -> AgentError {
    AgentError::Failed(format!("the chat table: {error}"))
}

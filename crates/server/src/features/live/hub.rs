use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use axum::extract::ws::{Message, Utf8Bytes};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use super::outbox::Outbox;
use crate::features::projects::{ProjectPermission, allowed_project_recipients};

type Browsers = HashMap<Uuid, HashMap<Uuid, Outbox>>;

/// The open browsers of each account.
#[derive(Clone, Default)]
pub struct Hub {
    browsers: Arc<Mutex<Browsers>>,
}

/// One browser that gets the events of an account. Dropping it ends that.
pub struct Subscription {
    hub: Hub,
    account_id: Uuid,
    id: Uuid,
}

impl Hub {
    /// Sends an event, a JSON object with a `type`, to all open browsers of the account. It never
    /// waits: a browser that reads too slowly loses its connection and loads the current data
    /// when it is back. An event above 1 MiB disconnects every browser, so large results have routes
    /// of their own.
    pub fn publish(&self, account_id: Uuid, event: &impl Serialize) {
        let browsers = self.lock();
        let Some(browsers) = browsers.get(&account_id) else {
            return;
        };
        let text = serde_json::to_string(event).expect("events can be written as JSON");
        let text = Utf8Bytes::from(text);
        for outbox in browsers.values() {
            outbox.push(Message::Text(text.clone()));
        }
    }

    /// Sends a project-scoped event only to connected browsers of members whose current role
    /// grants `permission`. Fails closed if the membership check fails.
    pub async fn publish_project(
        &self,
        db: &PgPool,
        project_id: Uuid,
        permission: ProjectPermission,
        event: &impl Serialize,
    ) {
        let connected_accounts: Vec<Uuid> = {
            let browsers = self.lock();
            if browsers.is_empty() {
                return;
            }
            browsers.keys().copied().collect()
        };
        let recipients = match allowed_project_recipients(
            db,
            project_id,
            &connected_accounts,
            permission,
        )
        .await
        {
            Ok(recipients) => recipients,
            Err(error) => {
                tracing::warn!(%error, %project_id, "failed to resolve project event recipients");
                return;
            }
        };
        if recipients.is_empty() {
            return;
        }
        let text = serde_json::to_string(event).expect("events can be written as JSON");
        let text = Utf8Bytes::from(text);
        let browsers = self.lock();
        for account_id in recipients {
            if let Some(open) = browsers.get(&account_id) {
                for outbox in open.values() {
                    outbox.push(Message::Text(text.clone()));
                }
            }
        }
    }

    pub fn subscribe(&self, account_id: Uuid, outbox: Outbox) -> Subscription {
        let id = Uuid::now_v7();
        self.lock()
            .entry(account_id)
            .or_default()
            .insert(id, outbox);
        Subscription {
            hub: self.clone(),
            account_id,
            id,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Browsers> {
        self.browsers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut browsers = self.hub.lock();
        if let Some(open) = browsers.get_mut(&self.account_id) {
            open.remove(&self.id);
            if open.is_empty() {
                browsers.remove(&self.account_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_reach_only_the_browsers_of_the_account() {
        let hub = Hub::default();
        let (mine, mut my_events) = Outbox::new();
        let (other, mut other_events) = Outbox::new();
        let account_id = Uuid::now_v7();
        let subscription = hub.subscribe(account_id, mine);
        let _other = hub.subscribe(Uuid::now_v7(), other);

        hub.publish(account_id, &serde_json::json!({ "type": "test" }));

        let event = my_events.try_recv().unwrap().message;
        assert_eq!(event, Message::text(r#"{"type":"test"}"#));
        assert!(other_events.try_recv().is_err());

        drop(subscription);
        assert_eq!(hub.lock().len(), 1);
    }
}

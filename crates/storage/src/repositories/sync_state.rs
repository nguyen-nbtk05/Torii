//! Locally confirmed remote sync progress and tombstone horizon metadata.

use std::time::{SystemTime, UNIX_EPOCH};

use domain::model::{SyncState, SyncVaultId};
use domain::traits::{BoxFuture, SyncStateRepository};
use domain::{DomainError, DomainResult};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::map_sql_err;
use crate::db::StorageHandle;

const STATE_KEY: &str = "sync_state";

pub(super) fn now_ms() -> DomainResult<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| DomainError::Storage(format!("system time precedes Unix epoch: {err}")))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|err| DomainError::Storage(format!("system timestamp out of range: {err}")))
}

pub(crate) fn read_state(conn: &Connection) -> DomainResult<Option<SyncState>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT value_json FROM sync_state WHERE key = ?1",
            [STATE_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| map_sql_err("load sync state", err))?;
    match json {
        Some(json) => {
            let state: SyncState = serde_json::from_str(&json)
                .map_err(|err| DomainError::Storage(format!("invalid stored sync state: {err}")))?;
            state.validate()?;
            Ok(Some(state))
        }
        None => Ok(None),
    }
}

#[derive(Clone)]
pub struct SqliteSyncStateRepository {
    handle: StorageHandle,
}

impl SqliteSyncStateRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

impl SyncStateRepository for SqliteSyncStateRepository {
    fn load(&self, vault_id: SyncVaultId) -> BoxFuture<'_, DomainResult<SyncState>> {
        Box::pin(async move {
            let fresh = SyncState::new(vault_id);
            fresh.validate()?;
            self.handle
                .with_connection(move |conn| {
                    Ok(read_state(conn)?
                        .filter(|state| state.vault_id == vault_id)
                        .unwrap_or(fresh))
                })
                .await
        })
    }

    fn save<'a>(&'a self, state: &'a SyncState) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            state.validate()?;
            let state = state.clone();
            self.handle.with_connection(move |conn| {
                let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|err| map_sql_err("begin sync state update", err))?;
                if let Some(current) = read_state(&transaction)?
                    && current.vault_id == state.vault_id
                    && (state.tombstone_horizon_ms < current.tombstone_horizon_ms || state.last_sync_at_ms < current.last_sync_at_ms)
                {
                    return Err(DomainError::SyncConflict("sync progress cannot move backwards".into()));
                }
                let json = serde_json::to_string(&state).map_err(|err| DomainError::Storage(format!("serialize sync state: {err}")))?;
                transaction.execute("INSERT INTO sync_state (key, value_json, updated_at_ms) VALUES (?1, ?2, ?3)
                    ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms", params![STATE_KEY, json, now_ms()?])
                    .map_err(|err| map_sql_err("save sync state", err))?;
                transaction.commit().map_err(|err| map_sql_err("commit sync state", err))
            }).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sync_state_round_trips_and_rejects_regression() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let repository = SqliteSyncStateRepository::new(handle);
        let vault_id = SyncVaultId::generate();
        assert_eq!(
            repository.load(vault_id).await.unwrap(),
            SyncState::new(vault_id)
        );
        let state = SyncState {
            vault_id,
            last_sync_at_ms: Some(200),
            tombstone_horizon_ms: 100,
        };
        repository.save(&state).await.unwrap();
        assert_eq!(repository.load(vault_id).await.unwrap(), state);
        let regressed = SyncState {
            tombstone_horizon_ms: 99,
            ..state.clone()
        };
        assert!(matches!(
            repository.save(&regressed).await,
            Err(DomainError::SyncConflict(_))
        ));
        let regressed = SyncState {
            last_sync_at_ms: Some(199),
            ..state.clone()
        };
        assert!(matches!(
            repository.save(&regressed).await,
            Err(DomainError::SyncConflict(_))
        ));
        assert_eq!(repository.load(vault_id).await.unwrap(), state);
        let replacement_vault = SyncVaultId::generate();
        assert_eq!(
            repository.load(replacement_vault).await.unwrap(),
            SyncState::new(replacement_vault)
        );
        let replacement = SyncState {
            vault_id: replacement_vault,
            last_sync_at_ms: Some(50),
            tombstone_horizon_ms: 10,
        };
        repository.save(&replacement).await.unwrap();
        assert_eq!(
            repository.load(replacement_vault).await.unwrap(),
            replacement
        );
        assert_eq!(
            repository.load(vault_id).await.unwrap(),
            SyncState::new(vault_id)
        );
    }
}

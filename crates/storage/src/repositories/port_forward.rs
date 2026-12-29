//! SQLite persistence for validated SSH forwarding rules.

use std::str::FromStr;

use domain::DomainResult;
use domain::model::{ForwardKind, PortForwardId, PortForwardRule, ServerId};
use domain::traits::{BoxFuture, PortForwardRepository};
use rusqlite::{OptionalExtension, Row, params};

use super::{map_sql_err, parse_required_id};
use crate::db::StorageHandle;

const SELECT_RULE: &str = "SELECT id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms FROM port_forwards";

#[derive(Clone)]
pub struct SqlitePortForwardRepository {
    handle: StorageHandle,
}

impl SqlitePortForwardRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_rule(row: &Row<'_>) -> rusqlite::Result<PortForwardRule> {
    let kind: String = row.get(3)?;
    let rule = PortForwardRule {
        id: parse_required_id(row.get(0)?)?,
        server_id: parse_required_id(row.get(1)?)?,
        name: row.get(2)?,
        kind: ForwardKind::from_str(&kind).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
        })?,
        bind_host: row.get(4)?,
        bind_port: row.get(5)?,
        target_host: row.get(6)?,
        target_port: row.get(7)?,
        auto_start_on_connect: row.get(8)?,
        created_at_ms: row.get(9)?,
        updated_at_ms: row.get(10)?,
    };
    rule.validate().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(rule)
}

impl PortForwardRepository for SqlitePortForwardRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<PortForwardRule>>> {
        Box::pin(async move {
            self.handle
                .with_connection(|conn| {
                    let mut statement = conn
                        .prepare(&format!("{SELECT_RULE} ORDER BY name, id"))
                        .map_err(|err| map_sql_err("prepare forward list", err))?;
                    statement
                        .query_map([], read_rule)
                        .map_err(|err| map_sql_err("query forwards", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("read forwards", err))
                })
                .await
        })
    }

    fn list_by_server(
        &self,
        server_id: ServerId,
    ) -> BoxFuture<'_, DomainResult<Vec<PortForwardRule>>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    let mut statement = conn
                        .prepare(&format!(
                            "{SELECT_RULE} WHERE server_id = ?1 ORDER BY name, id"
                        ))
                        .map_err(|err| map_sql_err("prepare server forward list", err))?;
                    statement
                        .query_map(params![server_id.as_canonical_string()], read_rule)
                        .map_err(|err| map_sql_err("query server forwards", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("read server forwards", err))
                })
                .await
        })
    }

    fn get(&self, id: PortForwardId) -> BoxFuture<'_, DomainResult<Option<PortForwardRule>>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    conn.query_row(
                        &format!("{SELECT_RULE} WHERE id = ?1"),
                        params![id.as_canonical_string()],
                        read_rule,
                    )
                    .optional()
                    .map_err(|err| map_sql_err("get forward", err))
                })
                .await
        })
    }

    fn save<'a>(&'a self, rule: &'a PortForwardRule) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            rule.validate()?;
            let rule = rule.clone();
            self.handle.with_connection(move |conn| {
                conn.execute(
                    "INSERT INTO port_forwards (id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT(id) DO UPDATE SET server_id = excluded.server_id, name = excluded.name,
                         kind = excluded.kind, bind_host = excluded.bind_host, bind_port = excluded.bind_port,
                         target_host = excluded.target_host, target_port = excluded.target_port,
                         auto_start_on_connect = excluded.auto_start_on_connect, updated_at_ms = excluded.updated_at_ms",
                    params![rule.id.as_canonical_string(), rule.server_id.as_canonical_string(), rule.name, rule.kind.as_str(), rule.bind_host, rule.bind_port, rule.target_host, rule.target_port, rule.auto_start_on_connect, rule.created_at_ms, rule.updated_at_ms],
                ).map_err(|err| map_sql_err("save forward", err))?;
                Ok(())
            }).await
        })
    }

    fn delete(&self, id: PortForwardId) -> BoxFuture<'_, DomainResult<()>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    conn.execute(
                        "DELETE FROM port_forwards WHERE id = ?1",
                        params![id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete forward", err))?;
                    Ok(())
                })
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use domain::model::{DEFAULT_FORWARD_BIND_HOST, KeepalivePolicy, ServerProfile, TransportKind};
    use domain::traits::ServerRepository;

    use super::*;
    use crate::SqliteServerRepository;

    fn server() -> ServerProfile {
        ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Node".into(),
            host: "node.internal".into(),
            port: 22,
            username: None,
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[tokio::test]
    async fn forward_crud_filters_validates_and_cascades() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let servers = SqliteServerRepository::new(handle.clone());
        let repository = SqlitePortForwardRepository::new(handle.clone());
        let first = server();
        let second = server();
        servers.save(&first).await.unwrap();
        servers.save(&second).await.unwrap();

        let mut rules = Vec::new();
        for kind in [
            ForwardKind::Local,
            ForwardKind::Remote,
            ForwardKind::DynamicSocks5,
        ] {
            let static_target = kind != ForwardKind::DynamicSocks5;
            let rule = PortForwardRule {
                id: PortForwardId::generate(),
                server_id: if static_target { first.id } else { second.id },
                name: kind.as_str().into(),
                kind,
                bind_host: DEFAULT_FORWARD_BIND_HOST.into(),
                bind_port: 1080,
                target_host: static_target.then(|| "target.internal".into()),
                target_port: static_target.then_some(80),
                auto_start_on_connect: false,
                created_at_ms: 10,
                updated_at_ms: 10,
            };
            repository.save(&rule).await.unwrap();
            assert_eq!(repository.get(rule.id).await.unwrap(), Some(rule.clone()));
            rules.push(rule);
        }
        assert_eq!(repository.list().await.unwrap().len(), 3);
        assert_eq!(
            repository.list_by_server(first.id).await.unwrap(),
            rules[..2]
        );
        assert_eq!(
            repository.list_by_server(second.id).await.unwrap(),
            rules[2..]
        );

        rules[0].auto_start_on_connect = true;
        rules[0].updated_at_ms = 20;
        repository.save(&rules[0]).await.unwrap();
        assert_eq!(
            repository.get(rules[0].id).await.unwrap(),
            Some(rules[0].clone())
        );
        let mut invalid = rules[0].clone();
        invalid.target_port = Some(0);
        assert!(repository.save(&invalid).await.is_err());
        invalid.target_port = Some(80);
        invalid.server_id = ServerId::generate();
        assert!(repository.save(&invalid).await.is_err());

        let damaged_id = rules[0].id;
        handle
            .with_connection(move |conn| {
                conn.execute(
                    "UPDATE port_forwards SET target_port = NULL WHERE id = ?1",
                    [damaged_id.as_canonical_string()],
                )
                .map_err(|err| map_sql_err("inject invalid forward", err))?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(repository.get(damaged_id).await.is_err());
        assert!(repository.list().await.is_err());
        assert!(repository.list_by_server(first.id).await.is_err());
        repository.save(&rules[0]).await.unwrap();

        repository.delete(rules[1].id).await.unwrap();
        assert!(repository.get(rules[1].id).await.unwrap().is_none());
        servers.delete(first.id).await.unwrap();
        assert!(
            repository
                .list_by_server(first.id)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(repository.list().await.unwrap(), rules[2..]);
    }
}

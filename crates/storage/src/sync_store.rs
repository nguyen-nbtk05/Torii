//! Transactional SQLite snapshot collection and sync plan application helpers.

use std::collections::{BTreeMap, HashMap, HashSet};

use domain::model::{
    AppSettings, CloudflareAuthMode, Folder, HostKeyRecord, Identity, PortForwardRule,
    RemoteDesktopProfile, SecretKeyRef, ServerProfile, Snippet, SyncEntityKind, SyncPayload,
    SyncRecord, SyncSnapshot, SyncState, SyncTombstone, TOMBSTONE_RETENTION_MS, TransportKind,
};
use domain::traits::SecretStore;
use domain::{DomainError, DomainResult};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::db::StorageHandle;
use crate::repositories::port_forward::read_rule;
use crate::repositories::remote_desktop::read_profile;
use crate::repositories::snippet::read_snippet;
use crate::repositories::sync_state::read_state;
use crate::repositories::sync_tombstone::read_tombstone;
use crate::repositories::{
    APP_SETTINGS_KEY, map_sql_err, normalize_host_key, read_app_settings_entry, read_folder,
    read_host_key, read_identity, read_server, reconcile_backup_host_key,
};

struct LocalSnapshotRows {
    folders: Vec<Folder>,
    identities: Vec<Identity>,
    servers: Vec<ServerProfile>,
    host_keys: Vec<HostKeyRecord>,
    snippets: Vec<Snippet>,
    port_forwards: Vec<PortForwardRule>,
    remote_desktops: Vec<RemoteDesktopProfile>,
    settings_entry: Option<(AppSettings, i64)>,
    tombstones: Vec<SyncTombstone>,
    state: Option<SyncState>,
}

/// Collect the local repository state, sync metadata, and referenced secrets into a
/// [`SyncSnapshot`] ready for [`SyncEngine`](domain::model::SyncSnapshot).
pub async fn collect_local_sync_snapshot(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    device_id: &str,
) -> DomainResult<SyncSnapshot> {
    if device_id.trim().is_empty() || device_id.contains('\0') {
        return Err(DomainError::Validation(
            "sync device ID must not be empty".into(),
        ));
    }
    let rows = handle.with_connection(read_local_rows).await?;

    let mut records = Vec::new();
    let mut bundle_targets = Vec::new();

    for folder in rows.folders {
        let updated_at_ms = folder.updated_at_ms;
        records.push(SyncRecord {
            payload: SyncPayload::Folder(folder),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    for identity in rows.identities {
        let updated_at_ms = identity.updated_at_ms;
        let refs: Vec<SecretKeyRef> =
            [identity.secret_ref.clone(), identity.passphrase_ref.clone()]
                .into_iter()
                .flatten()
                .collect();
        if !refs.is_empty() {
            bundle_targets.push((identity.id.as_uuid(), updated_at_ms, refs));
        }
        records.push(SyncRecord {
            payload: SyncPayload::Identity(identity),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    for server in rows.servers {
        let updated_at_ms = server.updated_at_ms;
        let refs: Vec<SecretKeyRef> = [
            server.secret_ref.clone(),
            server.passphrase_ref.clone(),
            match &server.transport {
                TransportKind::CloudflareAccessWs {
                    auth: CloudflareAuthMode::ServiceToken { secret_ref, .. },
                    ..
                } => Some(secret_ref.clone()),
                _ => None,
            },
        ]
        .into_iter()
        .flatten()
        .collect();
        if !refs.is_empty() {
            bundle_targets.push((server.id.as_uuid(), updated_at_ms, refs));
        }
        records.push(SyncRecord {
            payload: SyncPayload::Server(server),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    for host_key in rows.host_keys {
        let updated_at_ms = host_key.last_seen_ms;
        records.push(SyncRecord {
            payload: SyncPayload::HostKey(host_key),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    for snippet in rows.snippets {
        let updated_at_ms = snippet.updated_at_ms;
        records.push(SyncRecord {
            payload: SyncPayload::Snippet(snippet),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    for rule in rows.port_forwards {
        let updated_at_ms = rule.updated_at_ms;
        records.push(SyncRecord {
            payload: SyncPayload::PortForward(rule),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    for profile in rows.remote_desktops {
        let updated_at_ms = profile.updated_at_ms;
        if let Some(secret_ref) = profile.secret_ref.clone() {
            bundle_targets.push((profile.id.as_uuid(), updated_at_ms, vec![secret_ref]));
        }
        records.push(SyncRecord {
            payload: SyncPayload::RemoteDesktop(profile.portable()),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }
    if let Some((settings, updated_at_ms)) = rows.settings_entry {
        records.push(SyncRecord {
            payload: SyncPayload::Settings(settings.portable()),
            updated_at_ms,
            device_id: device_id.to_string(),
        });
    }

    for (bundle_id, updated_at_ms, refs) in bundle_targets {
        let mut entries = BTreeMap::new();
        for secret_ref in refs {
            match secret_store.get(&secret_ref).await {
                Ok(secret) => {
                    entries.insert(secret_ref, secret);
                }
                Err(DomainError::SecretNotFound) => {}
                Err(err) => return Err(err),
            }
        }
        if !entries.is_empty() {
            records.push(SyncRecord {
                payload: SyncPayload::SecretBundle {
                    id: bundle_id,
                    entries,
                },
                updated_at_ms,
                device_id: device_id.to_string(),
            });
        }
    }

    let mut tombstones = rows.tombstones;
    let existing_keys: HashSet<(SyncEntityKind, String)> = tombstones
        .iter()
        .map(|t| (t.entity_kind, t.entity_id.clone()))
        .collect();
    let mut extra_secret_tombstones = Vec::new();
    for tomb in &tombstones {
        if matches!(
            tomb.entity_kind,
            SyncEntityKind::Identity | SyncEntityKind::Server | SyncEntityKind::RemoteDesktop
        ) && !existing_keys.contains(&(SyncEntityKind::SecretBundle, tomb.entity_id.clone()))
        {
            extra_secret_tombstones.push(SyncTombstone {
                entity_kind: SyncEntityKind::SecretBundle,
                entity_id: tomb.entity_id.clone(),
                deleted_at_ms: tomb.deleted_at_ms,
                device_id: tomb.device_id.clone(),
            });
        }
    }
    tombstones.extend(extra_secret_tombstones);

    Ok(SyncSnapshot {
        records,
        tombstones,
        state: rows.state,
    })
}

/// Apply validated remote changes produced by `SyncEngine` into SQLite and `SecretStore`
/// atomically without creating phantom local tombstones for incoming remote deletions.
pub async fn apply_remote_sync_changes(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    state: &SyncState,
    local_upserts: &[SyncRecord],
    local_deletes: &[(SyncEntityKind, String)],
    prune_tombstones_before_ms: Option<i64>,
    is_rebootstrap: bool,
) -> DomainResult<()> {
    state.validate()?;

    for record in local_upserts {
        if let SyncPayload::SecretBundle { entries, .. } = &record.payload {
            for (secret_ref, secret) in entries {
                secret_store.set(secret_ref, secret.clone()).await?;
            }
        }
    }

    let state = state.clone();
    let upserts = local_upserts.to_vec();
    let deletes = local_deletes.to_vec();

    handle
        .with_connection(move |conn| {
            apply_plan_in_tx(
                conn,
                &state,
                &upserts,
                &deletes,
                prune_tombstones_before_ms,
                is_rebootstrap,
            )
        })
        .await
}

fn query_vec<T>(
    tx: &Transaction<'_>,
    sql: &str,
    label: &str,
    mapper: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> DomainResult<Vec<T>> {
    let mut stmt = tx
        .prepare(sql)
        .map_err(|err| map_sql_err(&format!("prepare sync {label} read"), err))?;
    stmt.query_map([], mapper)
        .map_err(|err| map_sql_err(&format!("query sync {label}"), err))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|err| map_sql_err(&format!("collect sync {label}"), err))
}

fn read_local_rows(conn: &mut Connection) -> DomainResult<LocalSnapshotRows> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|err| map_sql_err("begin local sync snapshot read", err))?;
    let folders = query_vec(
        &tx,
        "SELECT id, name, parent_id, sort_order, created_at_ms, updated_at_ms FROM folders ORDER BY sort_order ASC, name ASC",
        "folders",
        read_folder,
    )?;
    let identities = query_vec(
        &tx,
        "SELECT id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms FROM identities ORDER BY name ASC",
        "identities",
        read_identity,
    )?;
    let servers = query_vec(
        &tx,
        "SELECT id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms FROM servers ORDER BY name ASC",
        "servers",
        read_server,
    )?;
    let host_keys = query_vec(
        &tx,
        "SELECT id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms FROM host_keys ORDER BY id ASC",
        "host_keys",
        read_host_key,
    )?;
    let snippets = query_vec(
        &tx,
        "SELECT id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms FROM snippets ORDER BY name ASC",
        "snippets",
        read_snippet,
    )?;
    let port_forwards = query_vec(
        &tx,
        "SELECT id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms FROM port_forwards ORDER BY name ASC",
        "port_forwards",
        read_rule,
    )?;
    let remote_desktops = query_vec(
        &tx,
        "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops ORDER BY name ASC",
        "remote_desktops",
        read_profile,
    )?;
    let tombstones = query_vec(
        &tx,
        "SELECT entity_kind, entity_id, deleted_at_ms, device_id FROM sync_tombstones ORDER BY entity_kind, entity_id",
        "tombstones",
        read_tombstone,
    )?;
    let settings_entry = read_app_settings_entry(&tx)?;
    let state = read_state(&tx)?;
    tx.commit()
        .map_err(|err| map_sql_err("commit sync snapshot read", err))?;

    Ok(LocalSnapshotRows {
        folders,
        identities,
        servers,
        host_keys,
        snippets,
        port_forwards,
        remote_desktops,
        settings_entry,
        tombstones,
        state,
    })
}

fn apply_plan_in_tx(
    conn: &mut Connection,
    state: &SyncState,
    upserts: &[SyncRecord],
    deletes: &[(SyncEntityKind, String)],
    prune_tombstones_before_ms: Option<i64>,
    is_rebootstrap: bool,
) -> DomainResult<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|err| map_sql_err("begin apply sync plan transaction", err))?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")
        .map_err(|err| map_sql_err("defer foreign keys during sync apply", err))?;

    let mut before_tombstones: HashMap<(String, String), Option<SyncTombstone>> = HashMap::new();
    for (kind, entity_id) in deletes {
        if *kind == SyncEntityKind::SecretBundle {
            continue;
        }
        let kind_str = kind.as_str().to_string();
        let existing: Option<SyncTombstone> = tx
            .query_row(
                "SELECT entity_kind, entity_id, deleted_at_ms, device_id FROM sync_tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
                params![kind_str, entity_id],
                read_tombstone,
            )
            .optional()
            .map_err(|err| map_sql_err("snapshot tombstone before sync delete", err))?;
        before_tombstones.insert((kind_str, entity_id.clone()), existing);
    }

    if is_rebootstrap {
        for stmt in [
            "DELETE FROM port_forwards",
            "DELETE FROM remote_desktops",
            "DELETE FROM snippets",
            "DELETE FROM servers",
            "DELETE FROM identities",
            "DELETE FROM folders",
            "DELETE FROM host_keys WHERE trust_state <> 'revoked'",
            "DELETE FROM sync_tombstones",
        ] {
            tx.execute(stmt, [])
                .map_err(|err| map_sql_err("clear tables during rebootstrap", err))?;
        }
    }

    upsert_sync_records(&tx, upserts)?;
    apply_sync_deletes(&tx, deletes)?;

    // Incoming remote deletions should not mint fresh local tombstones at device wall time.
    for ((kind_str, entity_id), previous) in before_tombstones {
        match previous {
            Some(prev) => {
                tx.execute(
                    "INSERT INTO sync_tombstones (entity_kind, entity_id, deleted_at_ms, device_id)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(entity_kind, entity_id) DO UPDATE SET
                         deleted_at_ms = excluded.deleted_at_ms,
                         device_id = excluded.device_id",
                    params![kind_str, entity_id, prev.deleted_at_ms, prev.device_id],
                )
                .map_err(|err| map_sql_err("restore prior tombstone after sync delete", err))?;
            }
            None => {
                tx.execute(
                    "DELETE FROM sync_tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
                    params![kind_str, entity_id],
                )
                .map_err(|err| map_sql_err("clear synthetic tombstone after sync delete", err))?;
            }
        }
    }

    save_sync_state_in_tx(&tx, state, is_rebootstrap)?;
    if let Some(cutoff) = prune_tombstones_before_ms {
        let current_ms = current_epoch_ms()?;
        if cutoff < 0 || cutoff > current_ms.saturating_sub(TOMBSTONE_RETENTION_MS) {
            return Err(DomainError::Validation(
                "tombstone prune cutoff must be at least 90 days old".into(),
            ));
        }
        tx.execute(
            "DELETE FROM sync_tombstones WHERE deleted_at_ms < ?1",
            [cutoff],
        )
        .map_err(|err| map_sql_err("prune expired sync tombstones", err))?;
    }

    tx.commit()
        .map_err(|err| map_sql_err("commit apply sync plan transaction", err))
}

fn upsert_sync_records(tx: &Transaction<'_>, records: &[SyncRecord]) -> DomainResult<()> {
    let mut folders = Vec::new();
    let mut identities = Vec::new();
    let mut servers = Vec::new();
    let mut host_keys = Vec::new();
    let mut snippets = Vec::new();
    let mut port_forwards = Vec::new();
    let mut remote_desktops = Vec::new();
    let mut settings_updates = Vec::new();

    for record in records {
        match &record.payload {
            SyncPayload::Folder(folder) => folders.push(folder.clone()),
            SyncPayload::Identity(identity) => identities.push(identity.clone()),
            SyncPayload::Server(server) => servers.push(server.clone()),
            SyncPayload::HostKey(hk) => host_keys.push(hk.clone()),
            SyncPayload::Snippet(snippet) => snippets.push(snippet.clone()),
            SyncPayload::PortForward(rule) => port_forwards.push(rule.clone()),
            SyncPayload::RemoteDesktop(profile) => remote_desktops.push(profile.clone()),
            SyncPayload::Settings(portable) => {
                settings_updates.push((portable.clone(), record.updated_at_ms));
            }
            SyncPayload::SecretBundle { .. } => {}
        }
    }

    for folder in folders {
        folder.validate()?;
        tx.execute(
            "INSERT INTO folders (id, name, parent_id, sort_order, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 parent_id = excluded.parent_id,
                 sort_order = excluded.sort_order,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                folder.id.as_canonical_string(),
                folder.name,
                folder.parent_id.map(|id| id.as_canonical_string()),
                folder.sort_order,
                folder.created_at_ms,
                folder.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("upsert synced folder", err))?;
    }

    for identity in identities {
        identity.validate()?;
        tx.execute(
            "INSERT INTO identities (id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 username = excluded.username,
                 auth_method = excluded.auth_method,
                 secret_ref = excluded.secret_ref,
                 passphrase_ref = excluded.passphrase_ref,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                identity.id.as_canonical_string(),
                identity.name,
                identity.username,
                identity.auth_method.as_str(),
                identity.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                identity.passphrase_ref.as_ref().map(SecretKeyRef::as_key_string),
                identity.created_at_ms,
                identity.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("upsert synced identity", err))?;
    }

    for server in servers {
        server.validate()?;
        let transport_json = serde_json::to_string(&server.transport).map_err(|err| {
            DomainError::Storage(format!("serialize synced server transport: {err}"))
        })?;
        tx.execute(
            "INSERT INTO servers (id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
                 folder_id = excluded.folder_id,
                 name = excluded.name,
                 host = excluded.host,
                 port = excluded.port,
                 username = excluded.username,
                 identity_id = excluded.identity_id,
                 auth_method = excluded.auth_method,
                 secret_ref = excluded.secret_ref,
                 passphrase_ref = excluded.passphrase_ref,
                 transport_kind = excluded.transport_kind,
                 transport_config_json = excluded.transport_config_json,
                 keepalive_interval_secs = excluded.keepalive_interval_secs,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                server.id.as_canonical_string(),
                server.folder_id.map(|id| id.as_canonical_string()),
                server.name,
                server.host,
                server.port as i64,
                server.username,
                server.identity_id.map(|id| id.as_canonical_string()),
                server.auth_method.map(|method| method.as_str()),
                server.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                server.passphrase_ref.as_ref().map(SecretKeyRef::as_key_string),
                server.transport.as_str(),
                transport_json,
                server.keepalive.interval_secs as i64,
                server.created_at_ms,
                server.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("upsert synced server", err))?;
    }

    for hk in host_keys {
        let normalized = normalize_host_key(&hk)?;
        reconcile_backup_host_key(tx, normalized)?;
    }

    for snippet in snippets {
        snippet.validate()?;
        let tags_json = serde_json::to_string(&snippet.tags)
            .map_err(|err| DomainError::Storage(format!("serialize synced snippet tags: {err}")))?;
        tx.execute(
            "INSERT INTO snippets (id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 folder_id = excluded.folder_id,
                 name = excluded.name,
                 description = excluded.description,
                 command = excluded.command,
                 tags_json = excluded.tags_json,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                snippet.id.as_canonical_string(),
                snippet.folder_id.map(|id| id.as_canonical_string()),
                snippet.name,
                snippet.description,
                snippet.command,
                tags_json,
                snippet.created_at_ms,
                snippet.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("upsert synced snippet", err))?;
    }

    for rule in port_forwards {
        rule.validate()?;
        tx.execute(
            "INSERT INTO port_forwards (id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                 server_id = excluded.server_id,
                 name = excluded.name,
                 kind = excluded.kind,
                 bind_host = excluded.bind_host,
                 bind_port = excluded.bind_port,
                 target_host = excluded.target_host,
                 target_port = excluded.target_port,
                 auto_start_on_connect = excluded.auto_start_on_connect,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                rule.id.as_canonical_string(),
                rule.server_id.as_canonical_string(),
                rule.name,
                rule.kind.as_str(),
                rule.bind_host,
                rule.bind_port,
                rule.target_host,
                rule.target_port,
                rule.auto_start_on_connect,
                rule.created_at_ms,
                rule.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("upsert synced port forward", err))?;
    }

    for incoming in remote_desktops {
        incoming.validate()?;
        let existing = tx
            .query_row(
                "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops WHERE id = ?1",
                [incoming.id.as_canonical_string()],
                read_profile,
            )
            .optional()
            .map_err(|err| map_sql_err("lookup existing remote desktop during sync", err))?;
        let reconciled = incoming.with_local_shared_folders(existing.as_ref());
        let transport_json = serde_json::to_string(&reconciled.transport).map_err(|err| {
            DomainError::Storage(format!("serialize synced remote desktop transport: {err}"))
        })?;
        let options_json = serde_json::to_string(&reconciled.options).map_err(|err| {
            DomainError::Storage(format!("serialize synced remote desktop options: {err}"))
        })?;
        tx.execute(
            "INSERT INTO remote_desktops (id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
                 server_id = excluded.server_id,
                 name = excluded.name,
                 protocol = excluded.protocol,
                 host = excluded.host,
                 port = excluded.port,
                 username = excluded.username,
                 domain = excluded.domain,
                 secret_ref = excluded.secret_ref,
                 transport_json = excluded.transport_json,
                 options_json = excluded.options_json,
                 tls_fingerprint_sha256 = excluded.tls_fingerprint_sha256,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                reconciled.id.as_canonical_string(),
                reconciled.server_id.map(|id| id.as_canonical_string()),
                reconciled.name,
                reconciled.protocol.as_str(),
                reconciled.host,
                reconciled.port,
                reconciled.username,
                reconciled.domain,
                reconciled.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                transport_json,
                options_json,
                reconciled.tls_fingerprint_sha256,
                reconciled.created_at_ms,
                reconciled.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("upsert synced remote desktop", err))?;
    }

    for (portable, updated_at_ms) in settings_updates {
        let base = read_app_settings_entry(tx)?
            .map(|(settings, _)| settings)
            .unwrap_or_default();
        let merged = base.with_portable(&portable)?;
        let json = serde_json::to_string(&merged)
            .map_err(|err| DomainError::Storage(format!("serialize synced settings: {err}")))?;
        tx.execute(
            "INSERT INTO app_settings (key, value_json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value_json = excluded.value_json,
                 updated_at_ms = excluded.updated_at_ms",
            params![APP_SETTINGS_KEY, json, updated_at_ms],
        )
        .map_err(|err| map_sql_err("upsert synced app settings", err))?;
    }

    Ok(())
}

fn apply_sync_deletes(
    tx: &Transaction<'_>,
    deletes: &[(SyncEntityKind, String)],
) -> DomainResult<()> {
    let order = [
        SyncEntityKind::PortForward,
        SyncEntityKind::RemoteDesktop,
        SyncEntityKind::Snippet,
        SyncEntityKind::Server,
        SyncEntityKind::Identity,
        SyncEntityKind::Folder,
        SyncEntityKind::HostKey,
    ];
    for target_kind in order {
        for (kind, entity_id) in deletes {
            if *kind != target_kind {
                continue;
            }
            match kind {
                SyncEntityKind::PortForward => {
                    tx.execute("DELETE FROM port_forwards WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::RemoteDesktop => {
                    tx.execute("DELETE FROM remote_desktops WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::Snippet => {
                    tx.execute("DELETE FROM snippets WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::Server => {
                    tx.execute("DELETE FROM servers WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::Identity => {
                    tx.execute("DELETE FROM identities WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::Folder => {
                    tx.execute("DELETE FROM folders WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::HostKey => tx.execute(
                    "DELETE FROM host_keys WHERE trust_state <> 'revoked'
                     AND host_key_sync_entity_id(host_pattern_kind, host, port, algorithm, fingerprint_sha256) = ?1",
                    [entity_id],
                ),
                SyncEntityKind::Settings | SyncEntityKind::SecretBundle => continue,
            }
            .map_err(|err| map_sql_err("delete synced entity", err))?;
        }
    }
    Ok(())
}

fn save_sync_state_in_tx(
    tx: &Transaction<'_>,
    state: &SyncState,
    allow_replace: bool,
) -> DomainResult<()> {
    if !allow_replace
        && let Some(current) = read_state(tx)?
        && current.vault_id == state.vault_id
        && (state.tombstone_horizon_ms < current.tombstone_horizon_ms
            || state.last_sync_at_ms < current.last_sync_at_ms)
    {
        return Err(DomainError::SyncConflict(
            "sync progress cannot move backwards".into(),
        ));
    }
    let json = serde_json::to_string(state)
        .map_err(|err| DomainError::Storage(format!("serialize sync state: {err}")))?;
    tx.execute(
        "INSERT INTO sync_state (key, value_json, updated_at_ms)
         VALUES ('sync_state', ?1, ?2)
         ON CONFLICT(key) DO UPDATE SET
             value_json = excluded.value_json,
             updated_at_ms = excluded.updated_at_ms",
        params![json, current_epoch_ms()?],
    )
    .map_err(|err| map_sql_err("save applied sync state", err))?;
    Ok(())
}

fn current_epoch_ms() -> DomainResult<i64> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|err| DomainError::Storage(format!("system time precedes Unix epoch: {err}")))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|err| DomainError::Storage(format!("system timestamp out of range: {err}")))
}

#[cfg(test)]
mod tests {
    use domain::model::{
        RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProtocol, RemoteDesktopTransport,
        SecretKind, SharedFolderRule, SyncVaultId,
    };
    use domain::traits::RemoteDesktopRepository;

    use super::*;
    use crate::{SessionSecretCache, SqliteRemoteDesktopRepository};

    #[tokio::test]
    async fn snapshot_collects_secrets_and_apply_preserves_matching_shared_folders() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let rdp_repo = SqliteRemoteDesktopRepository::new(handle.clone());

        let rdp_id = RemoteDesktopId::generate();
        let secret_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        secrets
            .set(&secret_ref, domain::SecretString::new("rdp-secret"))
            .await
            .unwrap();

        let local_share = SharedFolderRule {
            name: "Work".into(),
            local_path: "/home/alice/work".into(),
            read_only: true,
        };
        let local_profile = RemoteDesktopProfile {
            id: rdp_id,
            server_id: None,
            name: "Workstation".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "10.0.0.5".into(),
            port: 3389,
            username: Some("alice".into()),
            domain: None,
            secret_ref: Some(secret_ref.clone()),
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions {
                enable_clipboard: true,
                enable_audio: true,
                enable_dynamic_resize: true,
                shared_folders: vec![local_share.clone()],
            },
            tls_fingerprint_sha256: Some("AA:BB".into()),
            created_at_ms: 10,
            updated_at_ms: 20,
        };
        rdp_repo.save(&local_profile).await.unwrap();

        let snapshot = collect_local_sync_snapshot(&handle, &secrets, "device-a")
            .await
            .unwrap();
        assert!(snapshot.records.iter().any(|rec| matches!(
            &rec.payload,
            SyncPayload::RemoteDesktop(p) if p.options.shared_folders.is_empty()
        )));
        assert!(snapshot.records.iter().any(|rec| matches!(
            &rec.payload,
            SyncPayload::SecretBundle { id, entries }
                if *id == rdp_id.as_uuid() && entries.contains_key(&secret_ref)
        )));

        // Applying an updated remote revision for the same peer retains local shared_folders.
        let mut updated_remote = local_profile.portable();
        updated_remote.name = "Renamed Remote".into();
        updated_remote.updated_at_ms = 50;
        let next_state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(100),
            tombstone_horizon_ms: 0,
        };
        apply_remote_sync_changes(
            &handle,
            &secrets,
            &next_state,
            &[SyncRecord {
                payload: SyncPayload::RemoteDesktop(updated_remote),
                updated_at_ms: 50,
                device_id: "device-b".into(),
            }],
            &[],
            None,
            false,
        )
        .await
        .unwrap();

        let loaded = rdp_repo.get(rdp_id).await.unwrap().unwrap();
        assert_eq!(loaded.name, "Renamed Remote");
        assert_eq!(loaded.options.shared_folders, vec![local_share]);
    }
}

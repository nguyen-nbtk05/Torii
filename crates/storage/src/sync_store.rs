//! Transactional SQLite snapshot collection and sync plan application helpers.

use std::collections::{BTreeMap, HashMap, HashSet};

use domain::model::folder::normalize_folder_parents;
use domain::model::{
    AppSettings, CloudflareAuthMode, Folder, HostKeyRecord, Identity, PortForwardRule,
    RemoteDesktopProfile, SecretKeyRef, ServerProfile, Snippet, SyncEntityKind, SyncPayload,
    SyncRecord, SyncSnapshot, SyncState, SyncTombstone, TOMBSTONE_RETENTION_MS, TransportKind,
};
use domain::traits::SecretStore;
use domain::{DomainError, DomainResult};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::backup::collect_db_active_refs;
use crate::db::StorageHandle;
use crate::repositories::port_forward::read_rule;
use crate::repositories::remote_desktop::read_profile;
use crate::repositories::snippet::read_snippet;
use crate::repositories::sync_state::read_state;
use crate::repositories::sync_tombstone::{read_tombstone, save_tombstone};
use crate::repositories::{
    APP_SETTINGS_KEY, map_sql_err, normalize_host_key, read_app_settings_entry, read_folder,
    read_host_key, read_identity, read_server, upsert_synced_host_key,
};

/// Deterministic fingerprint of local synced database tables, tombstones, and sync state
/// captured when collecting a snapshot so stale plans are rejected if local edits occur mid-sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSyncBaseline {
    fingerprint: String,
}

#[derive(serde::Serialize)]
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
/// [`SyncSnapshot`] ready for remote synchronization.
pub async fn collect_local_sync_snapshot(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    device_id: &str,
) -> DomainResult<SyncSnapshot> {
    let (snapshot, _baseline) =
        collect_local_sync_snapshot_with_baseline(handle, secret_store, device_id).await?;
    Ok(snapshot)
}

/// Collect a local [`SyncSnapshot`] paired with a [`LocalSyncBaseline`] fingerprint so callers
/// can detect concurrent local mutations before applying a computed sync plan.
pub async fn collect_local_sync_snapshot_with_baseline(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    device_id: &str,
) -> DomainResult<(SyncSnapshot, LocalSyncBaseline)> {
    if device_id.trim().is_empty() || device_id.contains('\0') {
        return Err(DomainError::Validation(
            "sync device ID must not be empty".into(),
        ));
    }
    let (rows, baseline) = handle.with_connection(read_local_rows_and_baseline).await?;

    let mut records = Vec::new();
    let mut bundle_targets = Vec::new();
    let mut tombstones: BTreeMap<_, _> = rows
        .tombstones
        .into_iter()
        .map(|t| ((t.entity_kind, t.entity_id.clone()), t))
        .collect();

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
        bundle_targets.push((identity.id.as_uuid(), updated_at_ms, refs));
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
        bundle_targets.push((server.id.as_uuid(), updated_at_ms, refs));
        records.push(SyncRecord {
            payload: SyncPayload::Server(server.portable()),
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
        bundle_targets.push((
            profile.id.as_uuid(),
            updated_at_ms,
            collect_remote_desktop_portable_refs(&profile),
        ));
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
        if refs.is_empty() {
            // Never synthesize a SecretBundle tombstone for a live entity without
            // refs: entities that never had a secret (for example SSH Agent servers)
            // would regenerate an aged tombstone every cycle and keep advancing the
            // pruned horizon. Merge instead emits a bundle tombstone only when a
            // stale remote bundle actually exists to delete.
            continue;
        }
        let mut entries = BTreeMap::new();
        let mut missing_secret = false;
        for secret_ref in refs {
            match secret_store.get(&secret_ref).await {
                Ok(secret) => {
                    entries.insert(secret_ref, secret);
                }
                Err(DomainError::SecretNotFound) => {
                    missing_secret = true;
                }
                Err(err) => return Err(err),
            }
        }
        // Never publish a partial bundle: a missing local secret would strip the
        // complete remote entries during merge. Skipping the record preserves
        // whatever complete bundle the vault already holds.
        if !missing_secret && !entries.is_empty() {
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

    let mut extra_secret_tombstones = Vec::new();
    for tomb in tombstones.values() {
        if matches!(
            tomb.entity_kind,
            SyncEntityKind::Identity | SyncEntityKind::Server | SyncEntityKind::RemoteDesktop
        ) {
            extra_secret_tombstones.push(SyncTombstone {
                entity_kind: SyncEntityKind::SecretBundle,
                entity_id: tomb.entity_id.clone(),
                deleted_at_ms: tomb.deleted_at_ms,
                device_id: tomb.device_id.clone(),
            });
        }
    }
    for tombstone in extra_secret_tombstones {
        insert_snapshot_tombstone(&mut tombstones, tombstone);
    }

    Ok((
        SyncSnapshot {
            records,
            tombstones: tombstones.into_values().collect(),
            state: rows.state,
        },
        baseline,
    ))
}

fn insert_snapshot_tombstone(
    tombstones: &mut BTreeMap<(SyncEntityKind, String), SyncTombstone>,
    tombstone: SyncTombstone,
) {
    let key = (tombstone.entity_kind, tombstone.entity_id.clone());
    if tombstones.get(&key).is_none_or(|prior| {
        (tombstone.deleted_at_ms, &tombstone.device_id) > (prior.deleted_at_ms, &prior.device_id)
    }) {
        tombstones.insert(key, tombstone);
    }
}

async fn rollback_sync_secrets(
    secret_store: &dyn SecretStore,
    rollbacks: Vec<(
        SecretKeyRef,
        domain::SecretString,
        Option<domain::SecretString>,
    )>,
) {
    for (secret_ref, written, previous) in rollbacks.into_iter().rev() {
        // A newer local credential edit supersedes this failed sync's staged value.
        match secret_store.get(&secret_ref).await {
            Ok(current) if current.expose_secret() == written.expose_secret() => {}
            Ok(_) | Err(DomainError::SecretNotFound) => continue,
            Err(err) => {
                tracing::warn!(error = %err, kind = %secret_ref.kind(), "could not verify staged sync secret before rollback");
                continue;
            }
        }
        let outcome = match previous {
            Some(old_secret) => secret_store.set(&secret_ref, old_secret).await,
            None => match secret_store.delete(&secret_ref).await {
                Ok(()) | Err(DomainError::SecretNotFound) => Ok(()),
                Err(err) => Err(err),
            },
        };
        if let Err(err) = outcome {
            tracing::warn!(
                error = %err,
                kind = %secret_ref.kind(),
                "failed to roll back staged sync secret after error"
            );
        }
    }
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
    apply_remote_sync_changes_if_unchanged(
        handle,
        secret_store,
        state,
        local_upserts,
        local_deletes,
        prune_tombstones_before_ms,
        is_rebootstrap,
        None,
        None,
    )
    .await
}

/// Apply validated remote sync changes only if SQLite still matches `expected_baseline` (when
/// provided), rolling back any staged `SecretStore` updates if secret writes or SQLite commit fail.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit baseline and rebootstrap controls preserve storage boundary separation"
)]
pub async fn apply_remote_sync_changes_if_unchanged(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    state: &SyncState,
    local_upserts: &[SyncRecord],
    local_deletes: &[(SyncEntityKind, String)],
    prune_tombstones_before_ms: Option<i64>,
    is_rebootstrap: bool,
    expected_baseline: Option<&LocalSyncBaseline>,
    surviving_tombstones: Option<&[SyncTombstone]>,
) -> DomainResult<()> {
    state.validate()?;

    verify_local_baseline(handle, expected_baseline).await?;

    let desired_secrets =
        collect_validated_bundle_secrets(handle, local_upserts, local_deletes, is_rebootstrap)
            .await?;

    let mut prior_secrets = Vec::with_capacity(desired_secrets.len());
    for secret_ref in desired_secrets.keys() {
        match secret_store.get(secret_ref).await {
            Ok(prev) => prior_secrets.push((secret_ref.clone(), Some(prev))),
            Err(DomainError::SecretNotFound) => prior_secrets.push((secret_ref.clone(), None)),
            Err(err) => return Err(err),
        }
    }

    verify_local_baseline(handle, expected_baseline).await?;

    let mut applied_rollbacks = Vec::with_capacity(desired_secrets.len());
    for ((secret_ref, secret), (_, prev)) in desired_secrets.into_iter().zip(prior_secrets) {
        let current = match secret_store.get(&secret_ref).await {
            Ok(value) => Some(value),
            Err(DomainError::SecretNotFound) => None,
            Err(err) => {
                rollback_sync_secrets(secret_store, applied_rollbacks).await;
                return Err(err);
            }
        };
        if current.as_ref().map(domain::SecretString::expose_secret)
            != prev.as_ref().map(domain::SecretString::expose_secret)
        {
            rollback_sync_secrets(secret_store, applied_rollbacks).await;
            return Err(DomainError::SyncConflict(
                "local credential changed during sync staging".into(),
            ));
        }
        if current
            .as_ref()
            .is_some_and(|value| value.expose_secret() == secret.expose_secret())
        {
            continue;
        }
        // Record rollback before writing: a durability failure after the secret
        // store already persisted the value must still roll this key back.
        applied_rollbacks.push((secret_ref.clone(), secret.clone(), prev));
        if let Err(err) = secret_store.set(&secret_ref, secret).await {
            rollback_sync_secrets(secret_store, applied_rollbacks).await;
            return Err(err);
        }
    }

    let state = state.clone();
    let upserts = local_upserts.to_vec();
    let deletes = local_deletes.to_vec();
    let expected_baseline = expected_baseline.cloned();
    let surviving_tombstones = surviving_tombstones.map(<[SyncTombstone]>::to_vec);

    let db_result = handle
        .with_connection(move |conn| {
            apply_plan_in_tx(
                conn,
                &state,
                &upserts,
                &deletes,
                prune_tombstones_before_ms,
                is_rebootstrap,
                expected_baseline.as_ref(),
                surviving_tombstones.as_deref(),
            )
        })
        .await;

    let obsolete_refs = match db_result {
        Ok(refs) => refs,
        Err(err) => {
            rollback_sync_secrets(secret_store, applied_rollbacks).await;
            return Err(err);
        }
    };
    if obsolete_refs.is_empty() {
        return Ok(());
    }
    let current_refs = match handle
        .with_connection(|conn| collect_db_active_refs(conn))
        .await
    {
        Ok(refs) => refs,
        Err(err) => {
            tracing::warn!(error = %err, "skipped obsolete credential cleanup after committed sync");
            return Ok(());
        }
    };
    for reference in obsolete_refs
        .into_iter()
        .filter(|reference| !current_refs.contains(reference))
    {
        if let Err(err) = secret_store.delete(&reference).await
            && err != DomainError::SecretNotFound
        {
            tracing::warn!(error = %err, kind = %reference.kind(), "could not clean up obsolete synced credential");
        }
    }

    Ok(())
}

async fn verify_local_baseline(
    handle: &StorageHandle,
    expected: Option<&LocalSyncBaseline>,
) -> DomainResult<()> {
    if let Some(expected) = expected.cloned() {
        let (_, current) = handle.with_connection(read_local_rows_and_baseline).await?;
        if current != expected {
            return Err(DomainError::SyncConflict(
                "local workspace changed during remote sync; retry required".into(),
            ));
        }
    }
    Ok(())
}

fn collect_identity_portable_refs(identity: &Identity) -> Vec<SecretKeyRef> {
    [identity.secret_ref.clone(), identity.passphrase_ref.clone()]
        .into_iter()
        .flatten()
        .collect()
}

fn collect_server_portable_refs(server: &ServerProfile) -> Vec<SecretKeyRef> {
    [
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
    .collect()
}

fn collect_remote_desktop_portable_refs(profile: &RemoteDesktopProfile) -> Vec<SecretKeyRef> {
    profile.secret_ref.iter().cloned().collect()
}

async fn collect_validated_bundle_secrets(
    handle: &StorageHandle,
    local_upserts: &[SyncRecord],
    local_deletes: &[(SyncEntityKind, String)],
    is_rebootstrap: bool,
) -> DomainResult<BTreeMap<SecretKeyRef, domain::SecretString>> {
    let mut allowed_by_entity_id: HashMap<String, HashSet<SecretKeyRef>> = HashMap::new();
    let mut bundles = Vec::new();
    let mut deleted_ids: HashSet<String> = HashSet::new();
    for (kind, id) in local_deletes {
        if matches!(
            kind,
            SyncEntityKind::Identity | SyncEntityKind::Server | SyncEntityKind::RemoteDesktop
        ) {
            deleted_ids.insert(id.clone());
        }
    }

    for record in local_upserts {
        match &record.payload {
            SyncPayload::Identity(identity) => {
                let id_str = identity.id.as_canonical_string();
                let refs: HashSet<SecretKeyRef> = collect_identity_portable_refs(identity)
                    .into_iter()
                    .collect();
                for r in &refs {
                    if !r.kind().is_sync_portable() {
                        return Err(DomainError::Validation(format!(
                            "synced identity {id_str} carries non-portable secret kind"
                        )));
                    }
                }
                allowed_by_entity_id.insert(id_str, refs);
            }
            SyncPayload::Server(server) => {
                let id_str = server.id.as_canonical_string();
                let refs: HashSet<SecretKeyRef> =
                    collect_server_portable_refs(server).into_iter().collect();
                for r in &refs {
                    if !r.kind().is_sync_portable() {
                        return Err(DomainError::Validation(format!(
                            "synced server {id_str} carries non-portable secret kind"
                        )));
                    }
                }
                allowed_by_entity_id.insert(id_str, refs);
            }
            SyncPayload::RemoteDesktop(profile) => {
                let id_str = profile.id.as_canonical_string();
                let refs: HashSet<SecretKeyRef> = collect_remote_desktop_portable_refs(profile)
                    .into_iter()
                    .collect();
                for r in &refs {
                    if !r.kind().is_sync_portable() {
                        return Err(DomainError::Validation(format!(
                            "synced remote desktop {id_str} carries non-portable secret kind"
                        )));
                    }
                }
                allowed_by_entity_id.insert(id_str, refs);
            }
            SyncPayload::SecretBundle { id, entries } => {
                bundles.push((id.to_string(), entries));
            }
            _ => {}
        }
    }

    if bundles.is_empty() {
        return Ok(BTreeMap::new());
    }

    let missing_ids: Vec<String> = if is_rebootstrap {
        Vec::new()
    } else {
        bundles
            .iter()
            .map(|(id, _)| id.clone())
            .filter(|id| !allowed_by_entity_id.contains_key(id) && !deleted_ids.contains(id))
            .collect()
    };

    if !missing_ids.is_empty() {
        let existing_allowed = handle
            .with_connection(move |conn| {
                let mut found: HashMap<String, HashSet<SecretKeyRef>> = HashMap::new();
                for id in missing_ids {
                    if let Some(identity) = conn
                        .query_row(
                            "SELECT id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms FROM identities WHERE id = ?1",
                            [&id],
                            read_identity,
                        )
                        .optional()
                        .map_err(|err| map_sql_err("lookup identity refs for bundle", err))?
                    {
                        found.insert(
                            id.clone(),
                            collect_identity_portable_refs(&identity).into_iter().collect(),
                        );
                    } else if let Some(server) = conn
                        .query_row(
                            "SELECT id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms FROM servers WHERE id = ?1",
                            [&id],
                            read_server,
                        )
                        .optional()
                        .map_err(|err| map_sql_err("lookup server refs for bundle", err))?
                    {
                        found.insert(
                            id.clone(),
                            collect_server_portable_refs(&server).into_iter().collect(),
                        );
                    } else if let Some(profile) = conn
                        .query_row(
                            "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops WHERE id = ?1",
                            [&id],
                            read_profile,
                        )
                        .optional()
                        .map_err(|err| map_sql_err("lookup remote desktop refs for bundle", err))?
                    {
                        found.insert(
                            id.clone(),
                            collect_remote_desktop_portable_refs(&profile).into_iter().collect(),
                        );
                    }
                }
                Ok(found)
            })
            .await?;
        allowed_by_entity_id.extend(existing_allowed);
    }

    let mut desired_secrets = BTreeMap::new();
    for (bundle_id, entries) in bundles {
        let Some(allowed_refs) = allowed_by_entity_id.get(&bundle_id) else {
            return Err(DomainError::Validation(format!(
                "secret bundle {bundle_id} does not match any active synced entity"
            )));
        };
        for (secret_ref, secret) in entries {
            if !secret_ref.kind().is_sync_portable() || !allowed_refs.contains(secret_ref) {
                return Err(DomainError::Validation(format!(
                    "secret bundle {bundle_id} attempted unauthorized write outside entity scope"
                )));
            }
            desired_secrets.insert(secret_ref.clone(), secret.clone());
        }
    }

    Ok(desired_secrets)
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

fn read_snapshot_parts_in_tx(tx: &Transaction<'_>) -> DomainResult<LocalSnapshotRows> {
    let folders = query_vec(
        tx,
        "SELECT id, name, parent_id, sort_order, created_at_ms, updated_at_ms FROM folders ORDER BY sort_order ASC, name ASC, id ASC",
        "folders",
        read_folder,
    )?;
    let identities = query_vec(
        tx,
        "SELECT id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms FROM identities ORDER BY name ASC, id ASC",
        "identities",
        read_identity,
    )?;
    let servers = query_vec(
        tx,
        "SELECT id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms FROM servers ORDER BY name ASC, id ASC",
        "servers",
        read_server,
    )?;
    let host_keys = query_vec(
        tx,
        "SELECT id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms FROM host_keys ORDER BY id ASC",
        "host_keys",
        read_host_key,
    )?;
    let snippets = query_vec(
        tx,
        "SELECT id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms FROM snippets ORDER BY name ASC, id ASC",
        "snippets",
        read_snippet,
    )?;
    let port_forwards = query_vec(
        tx,
        "SELECT id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms FROM port_forwards ORDER BY name ASC, id ASC",
        "port_forwards",
        read_rule,
    )?;
    let remote_desktops = query_vec(
        tx,
        "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops ORDER BY name ASC, id ASC",
        "remote_desktops",
        read_profile,
    )?;
    let tombstones = query_vec(
        tx,
        "SELECT entity_kind, entity_id, deleted_at_ms, device_id FROM sync_tombstones ORDER BY entity_kind, entity_id",
        "tombstones",
        read_tombstone,
    )?;
    let settings_entry = read_app_settings_entry(tx)?;
    let state = read_state(tx)?;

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

fn compute_baseline(rows: &LocalSnapshotRows) -> DomainResult<LocalSyncBaseline> {
    let bytes = serde_json::to_vec(rows)
        .map_err(|err| DomainError::Storage(format!("serialize local sync baseline: {err}")))?;
    let digest = Sha256::digest(bytes);
    let fingerprint = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(LocalSyncBaseline { fingerprint })
}

fn read_local_rows_and_baseline(
    conn: &mut Connection,
) -> DomainResult<(LocalSnapshotRows, LocalSyncBaseline)> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|err| map_sql_err("begin local sync snapshot read", err))?;
    let rows = read_snapshot_parts_in_tx(&tx)?;
    let baseline = compute_baseline(&rows)?;
    tx.commit()
        .map_err(|err| map_sql_err("commit sync snapshot read", err))?;
    Ok((rows, baseline))
}

/// Capture workspace metadata and revision state without accessing credentials.
pub async fn collect_local_sync_baseline(
    handle: &StorageHandle,
) -> DomainResult<LocalSyncBaseline> {
    handle
        .with_connection(|conn| read_local_rows_and_baseline(conn).map(|(_, baseline)| baseline))
        .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit sync apply transaction inputs"
)]
fn apply_plan_in_tx(
    conn: &mut Connection,
    state: &SyncState,
    upserts: &[SyncRecord],
    deletes: &[(SyncEntityKind, String)],
    prune_tombstones_before_ms: Option<i64>,
    is_rebootstrap: bool,
    expected_baseline: Option<&LocalSyncBaseline>,
    surviving_tombstones: Option<&[SyncTombstone]>,
) -> DomainResult<Vec<SecretKeyRef>> {
    if let Some(cutoff) = prune_tombstones_before_ms
        && (cutoff < 0
            || state.tombstone_horizon_ms < cutoff
            || state
                .last_sync_at_ms
                .is_none_or(|sync_time| cutoff > sync_time.saturating_sub(TOMBSTONE_RETENTION_MS)))
    {
        return Err(DomainError::SyncConflict(
            "tombstone pruning requires an authenticated horizon and an expired cutoff".into(),
        ));
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|err| map_sql_err("begin apply sync plan transaction", err))?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")
        .map_err(|err| map_sql_err("defer foreign keys during sync apply", err))?;
    let current_rows = read_snapshot_parts_in_tx(&tx)?;
    if let Some(expected) = expected_baseline
        && compute_baseline(&current_rows)? != *expected
    {
        return Err(DomainError::SyncConflict(
            "local workspace changed during remote sync; retry required".into(),
        ));
    }
    let refs_before = collect_db_active_refs(&tx)?;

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

    // Delete remote losers first, including replaced host keys. Cascade deletions must not mint
    // unrelated wall-clock tombstones on this device.
    apply_sync_deletes(&tx, deletes)?;
    if is_rebootstrap || surviving_tombstones.is_some() || !deletes.is_empty() {
        tx.execute("DELETE FROM sync_tombstones", [])
            .map_err(|err| map_sql_err("clear synthetic sync-delete tombstones", err))?;
        let retained = surviving_tombstones.unwrap_or(if is_rebootstrap {
            &[]
        } else {
            &current_rows.tombstones
        });
        for tombstone in retained {
            save_tombstone(&tx, tombstone)?;
        }
    }
    upsert_sync_records(&tx, upserts, &current_rows)?;
    normalize_sync_relations(&tx)?;

    save_sync_state_in_tx(&tx, state, is_rebootstrap)?;
    if let Some(cutoff) = prune_tombstones_before_ms {
        tx.execute(
            "DELETE FROM sync_tombstones WHERE deleted_at_ms < ?1",
            [cutoff],
        )
        .map_err(|err| map_sql_err("prune expired sync tombstones", err))?;
    }
    let refs_after = collect_db_active_refs(&tx)?;
    tx.commit()
        .map_err(|err| map_sql_err("commit apply sync plan transaction", err))?;
    Ok(refs_before.difference(&refs_after).cloned().collect())
}

fn upsert_sync_records(
    tx: &Transaction<'_>,
    records: &[SyncRecord],
    local: &LocalSnapshotRows,
) -> DomainResult<()> {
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
        let server = server.with_local_cloudflare_jwt(
            local
                .servers
                .iter()
                .find(|existing| existing.id == server.id),
        );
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
        upsert_synced_host_key(tx, normalized)?;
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
        let reconciled = incoming.with_local_shared_folders(
            local
                .remote_desktops
                .iter()
                .find(|existing| existing.id == incoming.id),
        );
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
                    tx.execute("UPDATE remote_desktops SET server_id = NULL, options_json = json_set(options_json, '$.shared_folders', json('[]')), updated_at_ms = updated_at_ms + (updated_at_ms < 9223372036854775807) WHERE server_id = ?1", [entity_id])
                        .map_err(|err| map_sql_err("detach remote desktops before synced server delete", err))?;
                    // Tunnel/ProxyJump JSON transports are deliberately preserved:
                    // the dependent profiles stay unavailable (NotFound on connect)
                    // rather than silently switching to a direct route.
                    tx.execute("DELETE FROM servers WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::Identity => {
                    tx.execute("UPDATE servers SET identity_id = NULL, updated_at_ms = updated_at_ms + (updated_at_ms < 9223372036854775807) WHERE identity_id = ?1", [entity_id])
                        .map_err(|err| map_sql_err("detach servers before synced identity delete", err))?;
                    tx.execute("DELETE FROM identities WHERE id = ?1", [entity_id])
                }
                SyncEntityKind::Folder => {
                    for (table, column) in [("folders", "parent_id"), ("servers", "folder_id"), ("snippets", "folder_id")] {
                        tx.execute(&format!("UPDATE {table} SET {column} = NULL, updated_at_ms = updated_at_ms + (updated_at_ms < 9223372036854775807) WHERE {column} = ?1"), [entity_id])
                            .map_err(|err| map_sql_err("detach children before synced folder delete", err))?;
                    }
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

/// Repair the final graph after all incoming revisions and deletes, before SQLite checks deferred
/// foreign keys. Nullable relationships stay null when their parent lost reconciliation.
fn normalize_sync_relations(tx: &Transaction<'_>) -> DomainResult<()> {
    let folders = query_vec(
        tx,
        "SELECT id, name, parent_id, sort_order, created_at_ms, updated_at_ms FROM folders ORDER BY id",
        "folder ancestry",
        read_folder,
    )?;
    let mut parents: BTreeMap<_, _> = folders
        .iter()
        .map(|folder| (folder.id, folder.parent_id))
        .collect();
    normalize_folder_parents(&mut parents);
    for folder in folders {
        if parents.get(&folder.id).copied().flatten() != folder.parent_id {
            tx.execute("UPDATE folders SET parent_id = NULL, updated_at_ms = updated_at_ms + (updated_at_ms < 9223372036854775807) WHERE id = ?1", [folder.id.as_canonical_string()])
                .map_err(|err| map_sql_err("repair synced folder ancestry", err))?;
        }
    }
    for (table, column, parent) in [
        ("servers", "folder_id", "folders"),
        ("servers", "identity_id", "identities"),
        ("snippets", "folder_id", "folders"),
    ] {
        tx.execute(&format!("UPDATE {table} SET {column} = NULL, updated_at_ms = updated_at_ms + (updated_at_ms < 9223372036854775807) WHERE {column} IS NOT NULL AND NOT EXISTS(SELECT 1 FROM {parent} WHERE id = {table}.{column})"), [])
            .map_err(|err| map_sql_err("repair dangling synced relationship", err))?;
    }
    let orphan_profiles = query_vec(
        tx,
        "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops WHERE server_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM servers WHERE id = remote_desktops.server_id)",
        "unlinked remote desktops",
        read_profile,
    )?;
    for mut profile in orphan_profiles {
        profile.options.shared_folders.clear();
        let options = serde_json::to_string(&profile.options).map_err(|err| {
            DomainError::Storage(format!("serialize unlinked remote desktop options: {err}"))
        })?;
        tx.execute("UPDATE remote_desktops SET server_id = NULL, options_json = ?1, updated_at_ms = updated_at_ms + (updated_at_ms < 9223372036854775807) WHERE id = ?2", params![options, profile.id.as_canonical_string()])
            .map_err(|err| map_sql_err("repair synced remote desktop link", err))?;
    }
    // ProxyJump / SSH tunnel JSON transports referencing missing servers are
    // preserved unchanged so those profiles stay explicitly unavailable (and
    // backup export refuses the dangling graph) instead of being silently
    // retargeted to a direct connection.
    let orphan_forwards = query_vec(
        tx,
        "SELECT id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms FROM port_forwards WHERE NOT EXISTS(SELECT 1 FROM servers WHERE id = port_forwards.server_id)",
        "orphaned forwards",
        read_rule,
    )?;
    let device_id = read_app_settings_entry(tx)?.and_then(|(settings, _)| settings.sync.device_id);
    for rule in orphan_forwards {
        let id = rule.id.as_canonical_string();
        let prior = tx.query_row("SELECT entity_kind, entity_id, deleted_at_ms, device_id FROM sync_tombstones WHERE entity_kind = 'port_forward' AND entity_id = ?1", [&id], read_tombstone)
            .optional().map_err(|err| map_sql_err("read orphan forward tombstone", err))?;
        tx.execute("DELETE FROM port_forwards WHERE id = ?1", [&id])
            .map_err(|err| map_sql_err("remove orphaned synced forward", err))?;
        if let Some(device_id) = &device_id {
            tx.execute(
                "DELETE FROM sync_tombstones WHERE entity_kind = 'port_forward' AND entity_id = ?1",
                [&id],
            )
            .map_err(|err| map_sql_err("clear synthetic orphan forward tombstone", err))?;
            if let Some(prior) = prior {
                save_tombstone(tx, &prior)?;
            }
            save_tombstone(
                tx,
                &SyncTombstone {
                    entity_kind: SyncEntityKind::PortForward,
                    entity_id: id,
                    deleted_at_ms: rule.updated_at_ms.max(0),
                    device_id: device_id.clone(),
                },
            )?;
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
        params![json, state.last_sync_at_ms.unwrap_or(0)],
    )
    .map_err(|err| map_sql_err("save applied sync state", err))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use domain::model::{
        RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProtocol, RemoteDesktopTransport,
        SecretKind, ServerId, SharedFolderRule, SyncVaultId,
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

    struct FailAfterSecondSecretStore {
        inner: SessionSecretCache,
        write_calls: std::sync::atomic::AtomicUsize,
    }

    impl SecretStore for FailAfterSecondSecretStore {
        fn get<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
        ) -> domain::traits::BoxFuture<'a, DomainResult<domain::SecretString>> {
            self.inner.get(reference)
        }

        fn set<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
            value: domain::SecretString,
        ) -> domain::traits::BoxFuture<'a, DomainResult<()>> {
            Box::pin(async move {
                if self
                    .write_calls
                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                    == 1
                {
                    return Err(DomainError::KeyringUnavailable);
                }
                self.inner.set(reference, value).await
            })
        }

        fn delete<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
        ) -> domain::traits::BoxFuture<'a, DomainResult<()>> {
            self.inner.delete(reference)
        }

        fn is_persistent(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn apply_rolls_back_staged_secrets_on_secret_or_sqlite_conflict_and_guards_baseline() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let backing = SessionSecretCache::new();
        let existing_ref = SecretKeyRef::generate(SecretKind::Password);
        let brand_new_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        backing
            .set(&existing_ref, domain::SecretString::new("old-secret"))
            .await
            .unwrap();

        let (snapshot, baseline) =
            collect_local_sync_snapshot_with_baseline(&handle, &backing, "device-a")
                .await
                .unwrap();
        assert!(snapshot.records.is_empty());

        // Mutate SQLite concurrently after taking baseline.
        let rdp_repo = SqliteRemoteDesktopRepository::new(handle.clone());
        let concurrent_profile = RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: None,
            name: "Local Edit".into(),
            protocol: RemoteDesktopProtocol::Vnc,
            host: "10.1.2.3".into(),
            port: 5900,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions {
                enable_clipboard: true,
                enable_audio: false,
                enable_dynamic_resize: false,
                shared_folders: Vec::new(),
            },
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 50,
        };
        rdp_repo.save(&concurrent_profile).await.unwrap();

        let mut bundle_entries = BTreeMap::new();
        bundle_entries.insert(
            existing_ref.clone(),
            domain::SecretString::new("new-secret"),
        );
        bundle_entries.insert(
            brand_new_ref.clone(),
            domain::SecretString::new("fresh-secret"),
        );
        let owning_server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Sync Target".into(),
            host: "10.0.0.9".into(),
            port: 22,
            username: Some("alice".into()),
            identity_id: None,
            auth_method: Some(domain::model::AuthMethod::Password),
            secret_ref: Some(existing_ref.clone()),
            passphrase_ref: Some(brand_new_ref.clone()),
            transport: TransportKind::DirectTcp,
            keepalive: Default::default(),
            created_at_ms: 10,
            updated_at_ms: 100,
        };
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(200),
            tombstone_horizon_ms: 0,
        };
        let upserts = vec![
            SyncRecord {
                payload: SyncPayload::Server(owning_server.clone()),
                updated_at_ms: 100,
                device_id: "device-b".into(),
            },
            SyncRecord {
                payload: SyncPayload::SecretBundle {
                    id: owning_server.id.as_uuid(),
                    entries: bundle_entries.clone(),
                },
                updated_at_ms: 100,
                device_id: "device-b".into(),
            },
        ];

        let err = apply_remote_sync_changes_if_unchanged(
            &handle,
            &backing,
            &state,
            &upserts,
            &[],
            None,
            false,
            Some(&baseline),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DomainError::SyncConflict(_)));
        assert_eq!(
            backing.get(&existing_ref).await.unwrap().expose_secret(),
            "old-secret"
        );
        assert_eq!(
            backing.get(&brand_new_ref).await.unwrap_err(),
            DomainError::SecretNotFound
        );

        // Partial secret write failure rolls back earlier updated secrets too.
        let failing_store = FailAfterSecondSecretStore {
            inner: backing.clone(),
            write_calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let err =
            apply_remote_sync_changes(&handle, &failing_store, &state, &upserts, &[], None, false)
                .await
                .unwrap_err();
        assert_eq!(err, DomainError::KeyringUnavailable);
        assert_eq!(
            backing.get(&existing_ref).await.unwrap().expose_secret(),
            "old-secret"
        );
        assert_eq!(
            backing.get(&brand_new_ref).await.unwrap_err(),
            DomainError::SecretNotFound
        );
    }

    #[tokio::test]
    async fn apply_rejects_unauthorized_or_non_portable_secret_bundle_refs() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let victim_ref = SecretKeyRef::generate(SecretKind::Password);
        let sync_secret_ref = SecretKeyRef::generate(SecretKind::SyncPassphrase);
        secrets
            .set(&victim_ref, domain::SecretString::new("untouched-victim"))
            .await
            .unwrap();
        secrets
            .set(
                &sync_secret_ref,
                domain::SecretString::new("untouched-sync"),
            )
            .await
            .unwrap();

        let attacker_server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Attacker Server".into(),
            host: "10.9.9.9".into(),
            port: 22,
            username: Some("mallory".into()),
            identity_id: None,
            auth_method: Some(domain::model::AuthMethod::Password),
            secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: Default::default(),
            created_at_ms: 10,
            updated_at_ms: 100,
        };
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(200),
            tombstone_horizon_ms: 0,
        };

        // Case 1: Bundle tries to write another entity's SecretKeyRef.
        let mut cross_entity_entries = BTreeMap::new();
        cross_entity_entries.insert(victim_ref.clone(), domain::SecretString::new("overwritten"));
        let err = apply_remote_sync_changes(
            &handle,
            &secrets,
            &state,
            &[
                SyncRecord {
                    payload: SyncPayload::Server(attacker_server.clone()),
                    updated_at_ms: 100,
                    device_id: "device-x".into(),
                },
                SyncRecord {
                    payload: SyncPayload::SecretBundle {
                        id: attacker_server.id.as_uuid(),
                        entries: cross_entity_entries,
                    },
                    updated_at_ms: 100,
                    device_id: "device-x".into(),
                },
            ],
            &[],
            None,
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DomainError::Validation(_)));
        assert_eq!(
            secrets.get(&victim_ref).await.unwrap().expose_secret(),
            "untouched-victim"
        );

        // Case 2: Malicious synced server claims a SyncPassphrase reference + matching bundle.
        let mut non_portable_server = attacker_server;
        non_portable_server.secret_ref = Some(sync_secret_ref.clone());
        let mut sync_entries = BTreeMap::new();
        sync_entries.insert(sync_secret_ref.clone(), domain::SecretString::new("hijack"));
        let err = apply_remote_sync_changes(
            &handle,
            &secrets,
            &state,
            &[
                SyncRecord {
                    payload: SyncPayload::Server(non_portable_server.clone()),
                    updated_at_ms: 100,
                    device_id: "device-x".into(),
                },
                SyncRecord {
                    payload: SyncPayload::SecretBundle {
                        id: non_portable_server.id.as_uuid(),
                        entries: sync_entries,
                    },
                    updated_at_ms: 100,
                    device_id: "device-x".into(),
                },
            ],
            &[],
            None,
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DomainError::Validation(_)));
        assert_eq!(
            secrets.get(&sync_secret_ref).await.unwrap().expose_secret(),
            "untouched-sync"
        );
    }

    #[tokio::test]
    async fn synced_host_key_reconciliation_records_logical_tombstone_symmetrically() {
        use crate::{SqliteHostKeyRepository, SqliteSettingsRepository};
        use domain::model::{HostKeyId, HostKeyRecord, HostPatternKind, TrustState};
        use domain::traits::HostKeyRepository;
        use domain::traits::SettingsRepository;

        let handle_ab = StorageHandle::open_in_memory().unwrap();
        let handle_ba = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        for (handle, dev_id) in [(&handle_ab, "dev-ab"), (&handle_ba, "dev-ba")] {
            let repo = SqliteSettingsRepository::new(handle.clone());
            let mut settings = repo.load().await.unwrap();
            settings.sync.device_id = Some(dev_id.into());
            repo.save(&settings).await.unwrap();
        }

        let older = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "bastion.example".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![1, 2, 3],
            fingerprint_sha256: "SHA256:olderkey".into(),
            trust_state: TrustState::Trusted,
            first_seen_ms: 100,
            last_seen_ms: 1_000,
        };
        let newer = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "bastion.example".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![4, 5, 6],
            fingerprint_sha256: "SHA256:newerkey".into(),
            trust_state: TrustState::Trusted,
            first_seen_ms: 200,
            last_seen_ms: 2_000,
        };

        let sync_state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(3_000),
            tombstone_horizon_ms: 0,
        };
        let rec_older = SyncRecord {
            payload: SyncPayload::HostKey(older.clone()),
            updated_at_ms: older.last_seen_ms,
            device_id: "peer-1".into(),
        };
        let rec_newer = SyncRecord {
            payload: SyncPayload::HostKey(newer.clone()),
            updated_at_ms: newer.last_seen_ms,
            device_id: "peer-2".into(),
        };

        apply_remote_sync_changes(
            &handle_ab,
            &secrets,
            &sync_state,
            std::slice::from_ref(&rec_older),
            &[],
            None,
            false,
        )
        .await
        .unwrap();
        apply_remote_sync_changes(
            &handle_ab,
            &secrets,
            &sync_state,
            std::slice::from_ref(&rec_newer),
            &[],
            None,
            false,
        )
        .await
        .unwrap();

        apply_remote_sync_changes(
            &handle_ba,
            &secrets,
            &sync_state,
            &[rec_newer],
            &[],
            None,
            false,
        )
        .await
        .unwrap();
        apply_remote_sync_changes(
            &handle_ba,
            &secrets,
            &sync_state,
            &[rec_older],
            &[],
            None,
            false,
        )
        .await
        .unwrap();

        let keys_ab = SqliteHostKeyRepository::new(handle_ab.clone())
            .list()
            .await
            .unwrap();
        let keys_ba = SqliteHostKeyRepository::new(handle_ba.clone())
            .list()
            .await
            .unwrap();
        assert_eq!(keys_ab.len(), 1);
        assert_eq!(keys_ba.len(), 1);
        assert_eq!(keys_ab[0].fingerprint_sha256, "SHA256:newerkey");
        assert_eq!(keys_ba[0].fingerprint_sha256, "SHA256:newerkey");

        let snap_ab = collect_local_sync_snapshot(&handle_ab, &secrets, "dev-ab")
            .await
            .unwrap();
        let snap_ba = collect_local_sync_snapshot(&handle_ba, &secrets, "dev-ba")
            .await
            .unwrap();
        assert_eq!(snap_ab.tombstones.len(), 1);
        assert_eq!(snap_ba.tombstones.len(), 1);
        assert_eq!(snap_ab.tombstones[0].deleted_at_ms, older.last_seen_ms);
        assert_eq!(snap_ba.tombstones[0].deleted_at_ms, older.last_seen_ms);
    }
    #[tokio::test]
    async fn auth_removal_emits_secret_tombstone_and_remote_owner_delete_cleans_secret() {
        use crate::SqliteServerRepository;
        use domain::model::{AuthMethod, KeepalivePolicy};
        use domain::traits::ServerRepository;

        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let repo = SqliteServerRepository::new(handle.clone());
        let reference = SecretKeyRef::generate(SecretKind::Password);
        secrets
            .set(&reference, domain::SecretString::new("old-password"))
            .await
            .unwrap();
        let mut server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "host".into(),
            host: "localhost".into(),
            port: 22,
            username: Some("user".into()),
            identity_id: None,
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(reference.clone()),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 10,
        };
        repo.save(&server).await.unwrap();
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(100),
            tombstone_horizon_ms: 0,
        };
        let mut removed = server.clone();
        removed.auth_method = None;
        removed.secret_ref = None;
        removed.updated_at_ms = 20;
        apply_remote_sync_changes(
            &handle,
            &secrets,
            &state,
            &[SyncRecord {
                payload: SyncPayload::Server(removed.clone()),
                updated_at_ms: 20,
                device_id: "peer".into(),
            }],
            &[],
            None,
            false,
        )
        .await
        .unwrap();
        let snapshot = collect_local_sync_snapshot(&handle, &secrets, "device")
            .await
            .unwrap();
        // A live owner without refs synthesizes no tombstone at collect time; merge
        // creates one only when a stale remote bundle actually exists. This device
        // never uploaded a bundle, so there is nothing to tombstone.
        assert!(
            !snapshot
                .tombstones
                .iter()
                .any(|t| t.entity_kind == SyncEntityKind::SecretBundle
                    && t.entity_id == server.id.as_canonical_string())
        );
        assert!(matches!(
            secrets.get(&reference).await,
            Err(DomainError::SecretNotFound)
        ));

        server.updated_at_ms = 30;
        repo.save(&server).await.unwrap();
        secrets
            .set(&reference, domain::SecretString::new("new-password"))
            .await
            .unwrap();
        let tomb = SyncTombstone {
            entity_kind: SyncEntityKind::Server,
            entity_id: server.id.as_canonical_string(),
            deleted_at_ms: 40,
            device_id: "peer".into(),
        };
        apply_remote_sync_changes_if_unchanged(
            &handle,
            &secrets,
            &state,
            &[],
            &[(SyncEntityKind::Server, server.id.as_canonical_string())],
            None,
            false,
            None,
            Some(std::slice::from_ref(&tomb)),
        )
        .await
        .unwrap();
        assert!(repo.get(server.id).await.unwrap().is_none());
        assert!(matches!(
            secrets.get(&reference).await,
            Err(DomainError::SecretNotFound)
        ));
        assert!(
            collect_local_sync_snapshot(&handle, &secrets, "device")
                .await
                .unwrap()
                .tombstones
                .contains(&tomb)
        );
    }

    #[tokio::test]
    async fn old_agent_server_without_secret_collects_no_secret_bundle_tombstone() {
        use crate::SqliteServerRepository;
        use domain::model::{AuthMethod, KeepalivePolicy};
        use domain::traits::ServerRepository;

        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let repo = SqliteServerRepository::new(handle.clone());
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "agent-host".into(),
            host: "localhost".into(),
            port: 22,
            username: Some("user".into()),
            identity_id: None,
            auth_method: Some(AuthMethod::SshAgent),
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            // Far older than the 90-day tombstone retention window.
            updated_at_ms: 1_000_000,
        };
        repo.save(&server).await.unwrap();
        let snapshot = collect_local_sync_snapshot(&handle, &secrets, "device")
            .await
            .unwrap();
        assert!(
            snapshot
                .records
                .iter()
                .any(|rec| rec.payload.entity_id() == server.id.as_canonical_string())
        );
        assert!(
            !snapshot
                .records
                .iter()
                .any(|rec| matches!(rec.payload, SyncPayload::SecretBundle { .. })),
            "an entity that never had a secret must not upload a bundle"
        );
        assert!(
            !snapshot
                .tombstones
                .iter()
                .any(|t| t.entity_kind == SyncEntityKind::SecretBundle),
            "collecting an old secret-less entity must not synthesize a tombstone"
        );
    }

    #[tokio::test]
    async fn cloudflare_jwt_is_device_local_and_rotation_invalidates_baseline() {
        use crate::SqliteServerRepository;
        use domain::model::KeepalivePolicy;
        use domain::traits::ServerRepository;
        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let repo = SqliteServerRepository::new(handle.clone());
        let first = SecretKeyRef::generate(SecretKind::CloudflareJwt);
        let rotated = SecretKeyRef::generate(SecretKind::CloudflareJwt);
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "cloud".into(),
            host: "localhost".into(),
            port: 22,
            username: None,
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::CloudflareAccessWs {
                hostname: "access.example".into(),
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: Some(first),
                    jwt_expires_at_ms: Some(500),
                },
            },
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 10,
        };
        repo.save(&server).await.unwrap();
        let (snapshot, baseline) =
            collect_local_sync_snapshot_with_baseline(&handle, &secrets, "device")
                .await
                .unwrap();
        let mut incoming = snapshot
            .records
            .iter()
            .find(|record| record.payload.entity_kind() == SyncEntityKind::Server)
            .unwrap()
            .clone();
        assert!(
            matches!(&incoming.payload, SyncPayload::Server(profile) if matches!(&profile.transport, TransportKind::CloudflareAccessWs { auth: CloudflareAuthMode::InteractiveSso { jwt_ref: None, jwt_expires_at_ms: None }, .. }))
        );
        assert!(
            repo.compare_and_set_cloudflare_jwt(
                server.id,
                &server.transport,
                Some(rotated.clone()),
                Some(900)
            )
            .await
            .unwrap()
        );
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(100),
            tombstone_horizon_ms: 0,
        };
        if let SyncPayload::Server(profile) = &mut incoming.payload {
            profile.name = "remote rename".into();
            profile.updated_at_ms = 20;
        }
        incoming.updated_at_ms = 20;
        assert!(matches!(
            apply_remote_sync_changes_if_unchanged(
                &handle,
                &secrets,
                &state,
                std::slice::from_ref(&incoming),
                &[],
                None,
                false,
                Some(&baseline),
                None
            )
            .await,
            Err(DomainError::SyncConflict(_))
        ));
        let (_, fresh) = collect_local_sync_snapshot_with_baseline(&handle, &secrets, "device")
            .await
            .unwrap();
        apply_remote_sync_changes_if_unchanged(
            &handle,
            &secrets,
            &state,
            &[incoming],
            &[],
            None,
            false,
            Some(&fresh),
            None,
        )
        .await
        .unwrap();
        let saved = repo.get(server.id).await.unwrap().unwrap();
        assert_eq!(saved.name, "remote rename");
        assert!(
            matches!(saved.transport, TransportKind::CloudflareAccessWs { auth: CloudflareAuthMode::InteractiveSso { jwt_ref: Some(reference), jwt_expires_at_ms: Some(900) }, .. } if reference == rotated)
        );
    }

    #[tokio::test]
    async fn applying_dangling_relations_and_folder_cycle_repairs_before_commit() {
        use crate::{SqliteFolderRepository, SqlitePortForwardRepository};
        use domain::model::{FolderId, ForwardKind, PortForwardId};
        use domain::traits::{FolderRepository, PortForwardRepository};
        let handle = StorageHandle::open_in_memory().unwrap();
        let a = FolderId::generate();
        let b = FolderId::generate();
        let make = |id, parent_id| SyncRecord {
            payload: SyncPayload::Folder(Folder {
                id,
                name: "folder".into(),
                parent_id,
                sort_order: 0,
                created_at_ms: 1,
                updated_at_ms: 10,
            }),
            updated_at_ms: 10,
            device_id: "peer".into(),
        };
        let forward = PortForwardRule {
            id: PortForwardId::generate(),
            server_id: ServerId::generate(),
            name: "orphan".into(),
            kind: ForwardKind::DynamicSocks5,
            bind_host: "127.0.0.1".into(),
            bind_port: 1080,
            target_host: None,
            target_port: None,
            auto_start_on_connect: false,
            created_at_ms: 1,
            updated_at_ms: 11,
        };
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(100),
            tombstone_horizon_ms: 0,
        };
        let secrets = SessionSecretCache::new();
        apply_remote_sync_changes(
            &handle,
            &secrets,
            &state,
            &[
                make(a, Some(b)),
                make(b, Some(a)),
                make(FolderId::generate(), Some(FolderId::generate())),
                SyncRecord {
                    payload: SyncPayload::PortForward(forward.clone()),
                    updated_at_ms: 11,
                    device_id: "peer".into(),
                },
            ],
            &[],
            None,
            false,
        )
        .await
        .unwrap();
        let folders = SqliteFolderRepository::new(handle.clone())
            .list()
            .await
            .unwrap();
        assert_eq!(
            folders
                .iter()
                .filter(|folder| folder.parent_id.is_none())
                .count(),
            2
        );
        assert!(
            folders
                .iter()
                .any(|folder| folder.id == a.min(b) && folder.parent_id.is_none())
        );
        assert!(
            SqlitePortForwardRepository::new(handle)
                .list()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn synced_server_delete_preserves_tunnel_transport_but_detaches_link() {
        use crate::{SqliteRemoteDesktopRepository, SqliteServerRepository};
        use domain::model::{KeepalivePolicy, RemoteDesktopOptions};
        use domain::traits::{RemoteDesktopRepository, ServerRepository};

        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let servers = SqliteServerRepository::new(handle.clone());
        let profiles = SqliteRemoteDesktopRepository::new(handle.clone());
        let bastion_id = ServerId::generate();
        servers
            .save(&ServerProfile {
                id: bastion_id,
                folder_id: None,
                name: "Bastion".into(),
                host: "localhost".into(),
                port: 22,
                username: None,
                identity_id: None,
                auth_method: None,
                secret_ref: None,
                passphrase_ref: None,
                transport: TransportKind::DirectTcp,
                keepalive: KeepalivePolicy::default(),
                created_at_ms: 1,
                updated_at_ms: 2,
            })
            .await
            .unwrap();
        let profile = RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: Some(bastion_id),
            name: "Tunneled".into(),
            protocol: RemoteDesktopProtocol::Vnc,
            host: "localhost".into(),
            port: 5900,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::SshTunnel {
                server_id: bastion_id,
            },
            options: RemoteDesktopOptions {
                shared_folders: vec![SharedFolderRule {
                    name: "Work".into(),
                    local_path: "/tmp/work".into(),
                    read_only: true,
                }],
                ..RemoteDesktopOptions::default()
            },
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 10,
        };
        profiles.save(&profile).await.unwrap();
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(100),
            tombstone_horizon_ms: 0,
        };
        let tombstone = SyncTombstone {
            entity_kind: SyncEntityKind::Server,
            entity_id: bastion_id.as_canonical_string(),
            deleted_at_ms: 50,
            device_id: "peer".into(),
        };
        apply_remote_sync_changes_if_unchanged(
            &handle,
            &secrets,
            &state,
            &[],
            &[(SyncEntityKind::Server, bastion_id.as_canonical_string())],
            None,
            false,
            None,
            Some(std::slice::from_ref(&tombstone)),
        )
        .await
        .unwrap();
        assert!(servers.get(bastion_id).await.unwrap().is_none());
        let preserved = profiles.get(profile.id).await.unwrap().unwrap();
        assert_eq!(preserved.server_id, None);
        assert_eq!(
            preserved.transport,
            RemoteDesktopTransport::SshTunnel {
                server_id: bastion_id
            },
            "sync deletion must not silently retarget the profile to direct TCP"
        );
        assert!(preserved.options.shared_folders.is_empty());
    }

    #[tokio::test]
    async fn replacement_host_key_is_kept_even_when_its_clock_is_older() {
        use crate::SqliteHostKeyRepository;
        use domain::model::{HostKeyId, HostKeyRecord, HostPatternKind, TrustState};
        use domain::traits::HostKeyRepository;
        let handle = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let state = SyncState {
            vault_id: SyncVaultId::generate(),
            last_sync_at_ms: Some(1000),
            tombstone_horizon_ms: 0,
        };
        let make = |fingerprint: &str, last_seen_ms, key| SyncRecord {
            payload: SyncPayload::HostKey(HostKeyRecord {
                id: HostKeyId::generate(),
                host_pattern_kind: HostPatternKind::Exact,
                host: "host".into(),
                port: 22,
                algorithm: "ssh-ed25519".into(),
                public_key_blob: vec![key],
                fingerprint_sha256: fingerprint.into(),
                trust_state: TrustState::Trusted,
                first_seen_ms: 1,
                last_seen_ms,
            }),
            updated_at_ms: last_seen_ms,
            device_id: "peer".into(),
        };
        let old = make("SHA256:old", 500, 1);
        let replacement = make("SHA256:replacement", 450, 2);
        apply_remote_sync_changes(
            &handle,
            &secrets,
            &state,
            std::slice::from_ref(&old),
            &[],
            None,
            false,
        )
        .await
        .unwrap();
        apply_remote_sync_changes(
            &handle,
            &secrets,
            &state,
            &[replacement],
            &[(SyncEntityKind::HostKey, old.payload.entity_id())],
            None,
            false,
        )
        .await
        .unwrap();
        let keys = SqliteHostKeyRepository::new(handle).list().await.unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].fingerprint_sha256, "SHA256:replacement");
    }
}

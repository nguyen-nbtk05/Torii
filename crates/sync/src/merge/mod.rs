//! Pure deterministic two-way merge, 90-day tombstone pruning, and monotonic host-key rules.

use std::collections::{BTreeMap, BTreeSet};

use domain::model::{
    HostKeyRecord, RemoteDesktopProfile, RemoteDesktopTransport, SyncEntityKind, SyncPayload,
    SyncRecord, SyncSnapshot, SyncTombstone, TOMBSTONE_RETENTION_MS, TrustState,
};
use domain::{DomainError, DomainResult};

use crate::crypto::{VaultMetadata, validate_sync_record};

pub type EntityKey = (SyncEntityKind, String);

/// Remote write operations produced by [`merge_snapshots`].
#[derive(Debug, Clone)]
pub enum RemotePutAction {
    Record(Box<SyncRecord>),
    Tombstone(SyncTombstone),
}

/// Remote delete categories produced by [`merge_snapshots`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteDeleteCategory {
    Record,
    Tombstone,
}

/// Deterministic merge outcome separating local storage updates from remote object operations.
#[derive(Debug, Clone)]
pub struct MergeOutcome {
    pub merged_records: Vec<SyncRecord>,
    pub surviving_tombstones: Vec<SyncTombstone>,
    pub remote_puts: Vec<RemotePutAction>,
    pub remote_deletes: Vec<(RemoteDeleteCategory, SyncEntityKind, String)>,
    pub local_upserts: Vec<SyncRecord>,
    pub local_deletes: Vec<(SyncEntityKind, String)>,
    pub pruned_tombstones: Vec<SyncTombstone>,
    pub prune_cutoff_ms: Option<i64>,
    pub next_tombstone_horizon_ms: i64,
    pub conflicts_resolved: usize,
    pub is_rebootstrap: bool,
}

/// Preserve local RDPDR `shared_folders` ONLY when an incoming portable revision still identifies
/// the exact same profile and RDP peer (`protocol`, `server_id`, `host`, `port`, `transport`,
/// `username`, `domain`, and saved `tls_fingerprint_sha256`).
pub fn reconcile_remote_desktop_for_local_apply(
    incoming: &RemoteDesktopProfile,
    local: Option<&RemoteDesktopProfile>,
) -> RemoteDesktopProfile {
    incoming.with_local_shared_folders(local)
}

/// Merge `local` and `remote` sync snapshots against `vault`, rejecting returning devices whose
/// `last_sync_at_ms` falls behind the vault's pruned `tombstone_horizon_ms`.
pub fn merge_snapshots(
    local: &SyncSnapshot,
    remote: &SyncSnapshot,
    vault: &VaultMetadata,
    now_ms: i64,
) -> DomainResult<MergeOutcome> {
    if local.state.as_ref().is_some_and(|state| {
        state.vault_id == vault.vault_id && vault.tombstone_horizon_ms < state.tombstone_horizon_ms
    }) {
        return Err(DomainError::SyncConflict(
            "remote vault tombstone horizon moved backwards".into(),
        ));
    }
    let effective_last_sync = match &local.state {
        Some(state) if state.vault_id == vault.vault_id => state.last_sync_at_ms.unwrap_or(0),
        _ => 0,
    };
    if vault.tombstone_horizon_ms > 0 && effective_last_sync < vault.tombstone_horizon_ms {
        return Err(DomainError::SyncRebootstrapRequired {
            last_sync_at_ms: effective_last_sync,
            tombstone_horizon_ms: vault.tombstone_horizon_ms,
        });
    }

    let local_records = index_records(&local.records)?;
    let remote_records = index_records(&remote.records)?;
    let local_tombstones = index_tombstones(&local.tombstones)?;
    let remote_tombstones = index_tombstones(&remote.tombstones)?;

    let mut all_keys: BTreeSet<EntityKey> = BTreeSet::new();
    all_keys.extend(local_records.keys().cloned());
    all_keys.extend(remote_records.keys().cloned());
    all_keys.extend(local_tombstones.keys().cloned());
    all_keys.extend(remote_tombstones.keys().cloned());

    let mut merged_records = Vec::new();
    let mut candidate_tombstones = Vec::new();
    let mut remote_puts = Vec::new();
    let mut remote_deletes = Vec::new();
    let mut local_upserts = Vec::new();
    let mut local_deletes = Vec::new();
    let mut conflicts_resolved = 0usize;

    for key in all_keys {
        let local_rec = local_records.get(&key);
        let remote_rec = remote_records.get(&key);
        let local_tomb = local_tombstones.get(&key);
        let remote_tomb = remote_tombstones.get(&key);

        if let Some(revoked) = try_merge_revoked_host_key(local_rec, remote_rec) {
            if let Some(lr) = local_rec
                && let Some(rr) = remote_rec
                && host_keys_conflict(lr, rr)
            {
                conflicts_resolved += 1;
            }
            if local_rec.is_none()
                || local_rec.is_some_and(|lr| host_key_differs_from_merged(lr, &revoked))
            {
                local_upserts.push(revoked.clone());
            }
            if remote_rec.is_none()
                || remote_rec.is_some_and(|rr| host_key_differs_from_merged(rr, &revoked))
            {
                remote_puts.push(RemotePutAction::Record(Box::new(revoked.clone())));
            }
            if remote_tomb.is_some() {
                remote_deletes.push((RemoteDeleteCategory::Tombstone, key.0, key.1.clone()));
                if local_rec.is_some() || remote_rec.is_some() {
                    conflicts_resolved += 1;
                }
            }
            merged_records.push(revoked);
            continue;
        }

        let (winning_rec, rec_conflict) = pick_winning_record(local_rec, remote_rec);
        let winning_tomb = pick_winning_tombstone(local_tomb, remote_tomb);
        if rec_conflict {
            conflicts_resolved += 1;
        }

        match (winning_rec, winning_tomb) {
            (Some(live), None) => {
                if remote_rec.is_none_or(|rr| record_identity_key(&live) > record_identity_key(rr))
                {
                    remote_puts.push(RemotePutAction::Record(Box::new(live.clone())));
                }
                if local_rec.is_none_or(|lr| record_identity_key(&live) > record_identity_key(lr)) {
                    local_upserts.push(live.clone());
                }
                merged_records.push(live);
            }
            (None, Some(tomb)) => {
                if remote_tomb.is_none_or(|rt| tomb_identity_key(tomb) > tomb_identity_key(rt)) {
                    remote_puts.push(RemotePutAction::Tombstone(tomb.clone()));
                }
                candidate_tombstones.push((tomb.clone(), remote_tomb.is_some()));
            }
            (Some(live), Some(tomb)) => {
                if tomb.deleted_at_ms >= live.updated_at_ms {
                    // Deletion wins over live edit on equal or newer timestamp.
                    if local_rec.is_some() {
                        local_deletes.push(key.clone());
                        if remote_tomb.is_some() {
                            conflicts_resolved += 1;
                        }
                    }
                    if remote_rec.is_some() {
                        remote_deletes.push((RemoteDeleteCategory::Record, key.0, key.1.clone()));
                        if local_tomb.is_some() {
                            conflicts_resolved += 1;
                        }
                    }
                    if remote_tomb.is_none_or(|rt| tomb_identity_key(tomb) > tomb_identity_key(rt))
                    {
                        remote_puts.push(RemotePutAction::Tombstone(tomb.clone()));
                    }
                    candidate_tombstones.push((tomb.clone(), remote_tomb.is_some()));
                } else {
                    // Newer live revision supersedes older deletion tombstone.
                    conflicts_resolved += 1;
                    if remote_tomb.is_some() {
                        remote_deletes.push((
                            RemoteDeleteCategory::Tombstone,
                            key.0,
                            key.1.clone(),
                        ));
                    }
                    if remote_rec
                        .is_none_or(|rr| record_identity_key(&live) > record_identity_key(rr))
                    {
                        remote_puts.push(RemotePutAction::Record(Box::new(live.clone())));
                    }
                    if local_rec
                        .is_none_or(|lr| record_identity_key(&live) > record_identity_key(lr))
                    {
                        local_upserts.push(live.clone());
                    }
                    merged_records.push(live);
                }
            }
            (None, None) => {}
        }
    }

    let deleted: BTreeSet<EntityKey> = local_tombstones
        .keys()
        .chain(remote_tombstones.keys())
        .cloned()
        .collect();
    let repairs = sanitize_relations(&mut merged_records, false, &deleted);
    for revised in repairs.revised {
        let key = (revised.payload.entity_kind(), revised.payload.entity_id());
        local_upserts
            .retain(|record| (record.payload.entity_kind(), record.payload.entity_id()) != key);
        remote_puts.retain(|action| !matches!(action, RemotePutAction::Record(record) if (record.payload.entity_kind(), record.payload.entity_id()) == key));
        local_upserts.push(revised.clone());
        remote_puts.push(RemotePutAction::Record(Box::new(revised)));
    }
    let repair_removed_keys: BTreeSet<EntityKey> = repairs
        .removed
        .iter()
        .map(|tombstone| (tombstone.entity_kind, tombstone.entity_id.clone()))
        .collect();
    for tombstone in repairs.removed {
        let key = (tombstone.entity_kind, tombstone.entity_id.clone());
        local_upserts
            .retain(|record| (record.payload.entity_kind(), record.payload.entity_id()) != key);
        remote_puts.retain(|action| !matches!(action, RemotePutAction::Record(record) if (record.payload.entity_kind(), record.payload.entity_id()) == key));
        remote_deletes.retain(|(category, kind, id)| {
            !(*category == RemoteDeleteCategory::Tombstone && *kind == key.0 && id == &key.1)
        });
        if local_records.contains_key(&key) {
            local_deletes.push(key.clone());
        }
        if remote_records.contains_key(&key) {
            remote_deletes.push((RemoteDeleteCategory::Record, key.0, key.1.clone()));
        }
        if remote_tombstones
            .get(&key)
            .is_none_or(|remote| tomb_identity_key(&tombstone) > tomb_identity_key(remote))
        {
            remote_puts.push(RemotePutAction::Tombstone(tombstone.clone()));
        }
        candidate_tombstones.push((tombstone, remote_tombstones.contains_key(&key)));
    }
    // Records whose parent is merely not listed yet (a peer may still be uploading it)
    // stay in the merged view but are neither applied locally nor published this cycle.
    for key in &repairs.deferred {
        local_upserts
            .retain(|record| (record.payload.entity_kind(), record.payload.entity_id()) != *key);
        remote_puts.retain(|action| {
            !matches!(action, RemotePutAction::Record(record) if (record.payload.entity_kind(), record.payload.entity_id()) == *key)
        });
    }

    let cutoff_ms = now_ms.saturating_sub(TOMBSTONE_RETENTION_MS);
    // A local tombstone that is already expired, was never published to the
    // remote vault, and would delete a live remote record must not be pruned in
    // the same cycle that deletes that record: the deletion would be forgotten
    // before the advanced horizon becomes visible to racing peers, letting them
    // resurrect the record. Require rebootstrap instead. Tombstones synthesized
    // by relation repairs reuse old record timestamps and are excluded.
    if cutoff_ms > 0 {
        for (key, tombstone) in &local_tombstones {
            if tombstone.deleted_at_ms >= cutoff_ms
                || repair_removed_keys.contains(key)
                || remote_tombstones.contains_key(key)
                || !remote_records.contains_key(key)
            {
                continue;
            }
            let (winning_rec, _) =
                pick_winning_record(local_records.get(key), remote_records.get(key));
            if winning_rec.is_some_and(|rec| tombstone.deleted_at_ms >= rec.updated_at_ms) {
                return Err(DomainError::SyncRebootstrapRequired {
                    last_sync_at_ms: effective_last_sync,
                    tombstone_horizon_ms: vault.tombstone_horizon_ms.max(cutoff_ms),
                });
            }
        }
    }
    let mut surviving_tombstones = Vec::new();
    let mut pruned_tombstones = Vec::new();

    for (tomb, was_on_remote) in candidate_tombstones {
        if cutoff_ms > 0 && tomb.deleted_at_ms < cutoff_ms {
            pruned_tombstones.push(tomb.clone());
            // Do not keep or upload an already-expired tombstone; schedule removal if stored remotely.
            remote_puts.retain(|action| match action {
                RemotePutAction::Tombstone(pending) => {
                    (pending.entity_kind, pending.entity_id.as_str())
                        != (tomb.entity_kind, tomb.entity_id.as_str())
                }
                RemotePutAction::Record(_) => true,
            });
            if was_on_remote {
                remote_deletes.push((
                    RemoteDeleteCategory::Tombstone,
                    tomb.entity_kind,
                    tomb.entity_id.clone(),
                ));
            }
        } else {
            surviving_tombstones.push(tomb.clone());
        }
    }

    let (prune_cutoff_ms, next_tombstone_horizon_ms) = if pruned_tombstones.is_empty() {
        (None, vault.tombstone_horizon_ms)
    } else {
        (Some(cutoff_ms), vault.tombstone_horizon_ms.max(cutoff_ms))
    };

    Ok(MergeOutcome {
        merged_records,
        surviving_tombstones,
        remote_puts,
        remote_deletes,
        local_upserts,
        local_deletes,
        pruned_tombstones,
        prune_cutoff_ms,
        next_tombstone_horizon_ms,
        conflicts_resolved,
        is_rebootstrap: false,
    })
}

/// Produce a clean authoritative snapshot apply plan for a stale returning device that must
/// rebootstrap from the remote vault without uploading stale local records. Local revoked host
/// keys remain monotonically protected if provided. Local tombstones that would delete a
/// still-live remote record (and were never published) are preserved with a refreshed
/// timestamp so the pending deletion survives recovery and is delivered by the next
/// ordinary cycle instead of being silently dropped.
pub fn rebootstrap_snapshot(
    local_revoked_host_keys: &[SyncRecord],
    local_tombstones: &[SyncTombstone],
    remote: &SyncSnapshot,
    vault: &VaultMetadata,
    now_ms: i64,
) -> DomainResult<MergeOutcome> {
    let local_revoked_only = SyncSnapshot {
        records: local_revoked_host_keys
            .iter()
            .filter(|rec| matches!(&rec.payload, SyncPayload::HostKey(hk) if hk.trust_state == TrustState::Revoked))
            .cloned()
            .collect(),
        tombstones: Vec::new(),
        state: None,
    };
    let remote_records = index_records(&remote.records)?;
    let remote_tombstones = index_tombstones(&remote.tombstones)?;
    let local_revoked_map = index_records(&local_revoked_only.records)?;
    let mut keys: BTreeSet<EntityKey> = remote_records.keys().cloned().collect();
    keys.extend(local_revoked_map.keys().cloned());
    keys.extend(remote_tombstones.keys().cloned());

    let mut local_upserts = Vec::new();
    let mut remote_puts = Vec::new();
    let mut merged_records = Vec::new();
    let mut surviving_tombstones = Vec::new();
    let mut remote_deletes = Vec::new();
    for key in keys {
        let lr = local_revoked_map.get(&key);
        let rr = remote_records.get(&key);
        let rt = remote_tombstones.get(&key);
        if let Some(revoked) = try_merge_revoked_host_key(lr, rr) {
            if rr.is_none_or(|remote_key| host_key_differs_from_merged(remote_key, &revoked)) {
                remote_puts.push(RemotePutAction::Record(Box::new(revoked.clone())));
            }
            local_upserts.push(revoked.clone());
            merged_records.push(revoked);
            if rt.is_some() {
                remote_deletes.push((RemoteDeleteCategory::Tombstone, key.0, key.1.clone()));
            }
        } else if let Some(tombstone) = rt
            && rr.is_none_or(|remote_rec| tombstone.deleted_at_ms >= remote_rec.updated_at_ms)
        {
            surviving_tombstones.push(tombstone.clone());
        } else if let Some(remote_rec) = rr {
            local_upserts.push(remote_rec.clone());
            merged_records.push(remote_rec.clone());
        }
    }

    let mut preserved_keys: BTreeSet<EntityKey> = BTreeSet::new();
    for tombstone in local_tombstones {
        if tombstone.entity_kind == SyncEntityKind::HostKey {
            continue;
        }
        let key = (tombstone.entity_kind, tombstone.entity_id.clone());
        // An obsolete remote tombstone (older than the live remote record it
        // lost to) must not suppress this unpublished local deletion: only a
        // remote tombstone that actually wins over the record counts as
        // already-delivered.
        let remote_tombstone_wins = remote_tombstones.get(&key).is_some_and(|remote_tomb| {
            remote_records.get(&key).is_none_or(|remote_rec| {
                remote_tomb.deleted_at_ms >= remote_rec.updated_at_ms
                    && (remote_tomb.deleted_at_ms, remote_tomb.device_id.as_str())
                        >= (tombstone.deleted_at_ms, tombstone.device_id.as_str())
            })
        });
        if remote_tombstone_wins || !preserved_keys.insert(key.clone()) {
            continue;
        }
        if let Some(remote_rec) = remote_records.get(&key)
            && tombstone.deleted_at_ms >= remote_rec.updated_at_ms
        {
            merged_records
                .retain(|record| (record.payload.entity_kind(), record.payload.entity_id()) != key);
            local_upserts
                .retain(|record| (record.payload.entity_kind(), record.payload.entity_id()) != key);
            surviving_tombstones.push(SyncTombstone {
                entity_kind: tombstone.entity_kind,
                entity_id: tombstone.entity_id.clone(),
                deleted_at_ms: now_ms,
                device_id: tombstone.device_id.clone(),
            });
        }
    }

    let deleted: BTreeSet<EntityKey> = remote_tombstones.keys().cloned().collect();
    let repairs = sanitize_relations(&mut merged_records, true, &deleted);
    local_upserts.clone_from(&merged_records);
    local_upserts.retain(|record| {
        !repairs
            .deferred
            .contains(&(record.payload.entity_kind(), record.payload.entity_id()))
    });

    Ok(MergeOutcome {
        merged_records,
        surviving_tombstones,
        remote_puts,
        remote_deletes,
        local_upserts,
        local_deletes: Vec::new(),
        pruned_tombstones: Vec::new(),
        prune_cutoff_ms: None,
        next_tombstone_horizon_ms: vault.tombstone_horizon_ms,
        conflicts_resolved: 0,
        is_rebootstrap: true,
    })
}

#[derive(Default)]
struct RelationRepairs {
    revised: Vec<SyncRecord>,
    removed: Vec<SyncTombstone>,
    deferred: Vec<EntityKey>,
}

/// Entity keys a record references and needs present (or tombstoned) to be applied safely.
fn record_references(record: &SyncRecord) -> Vec<EntityKey> {
    match &record.payload {
        SyncPayload::Folder(folder) => folder
            .parent_id
            .map(|parent| (SyncEntityKind::Folder, parent.as_canonical_string()))
            .into_iter()
            .collect(),
        SyncPayload::Server(server) => {
            let mut refs = Vec::new();
            if let Some(folder_id) = server.folder_id {
                refs.push((SyncEntityKind::Folder, folder_id.as_canonical_string()));
            }
            if let Some(identity_id) = server.identity_id {
                refs.push((SyncEntityKind::Identity, identity_id.as_canonical_string()));
            }
            // ProxyJump transport references intentionally do not defer: a server
            // whose jump hub has not been listed yet is still applied locally and
            // simply stays unavailable until the hub arrives.
            refs
        }
        SyncPayload::Snippet(snippet) => snippet
            .folder_id
            .map(|folder_id| (SyncEntityKind::Folder, folder_id.as_canonical_string()))
            .into_iter()
            .collect(),
        SyncPayload::PortForward(rule) => {
            vec![(SyncEntityKind::Server, rule.server_id.as_canonical_string())]
        }
        SyncPayload::RemoteDesktop(profile) => {
            let mut refs = Vec::new();
            if let Some(server_id) = profile.server_id {
                refs.push((SyncEntityKind::Server, server_id.as_canonical_string()));
            }
            // SshTunnel transport references intentionally do not defer either;
            // only the optional server_id link above participates in deferral.
            refs
        }
        SyncPayload::SecretBundle { id, .. } => {
            let owner_id = id.hyphenated().to_string();
            [
                SyncEntityKind::Identity,
                SyncEntityKind::Server,
                SyncEntityKind::RemoteDesktop,
            ]
            .into_iter()
            .map(|kind| (kind, owner_id.clone()))
            .collect()
        }
        _ => Vec::new(),
    }
}

fn deletion_for(record: &SyncRecord) -> SyncTombstone {
    SyncTombstone {
        entity_kind: record.payload.entity_kind(),
        entity_id: record.payload.entity_id(),
        deleted_at_ms: record.updated_at_ms,
        device_id: record.device_id.clone(),
    }
}

/// Repair the complete merged graph and restrict secret bundles to the winning owner's refs.
///
/// A referenced parent that is absent from `records` without a tombstone in `deleted` may
/// simply not have been listed yet (a peer uploads objects non-atomically, possibly in
/// UUID order). Such records — and anything depending on them — are deferred untouched
/// instead of being detached, removed, or republished with a bumped timestamp. Repairs
/// are only published for parents confirmed deleted by a tombstone or for folder cycles.
fn sanitize_relations(
    records: &mut Vec<SyncRecord>,
    rebootstrap: bool,
    deleted: &BTreeSet<EntityKey>,
) -> RelationRepairs {
    let mut parents: BTreeMap<_, _> = records
        .iter()
        .filter_map(|record| match &record.payload {
            SyncPayload::Folder(folder) => Some((folder.id, folder.parent_id)),
            _ => None,
        })
        .collect();
    domain::model::folder::normalize_folder_parents(&mut parents);
    let identities: BTreeSet<_> = records
        .iter()
        .filter_map(|record| match &record.payload {
            SyncPayload::Identity(identity) => Some(identity.id),
            _ => None,
        })
        .collect();
    let servers: BTreeSet<_> = records
        .iter()
        .filter_map(|record| match &record.payload {
            SyncPayload::Server(server) => Some(server.id),
            _ => None,
        })
        .collect();
    let present: BTreeSet<EntityKey> = records
        .iter()
        .map(|record| (record.payload.entity_kind(), record.payload.entity_id()))
        .collect();
    // Build a reverse dependency index once, seed deferral from references to
    // parents that are neither present nor tombstoned, then propagate to
    // dependents through a queue — linear in the graph size instead of one
    // full scan per dependency level.
    let mut dependents: BTreeMap<EntityKey, Vec<EntityKey>> = BTreeMap::new();
    let mut deferred: BTreeSet<EntityKey> = BTreeSet::new();
    let mut queue: std::collections::VecDeque<EntityKey> = std::collections::VecDeque::new();
    for record in records.iter() {
        let key = (record.payload.entity_kind(), record.payload.entity_id());
        let references = record_references(record);
        for reference in &references {
            dependents
                .entry(reference.clone())
                .or_default()
                .push(key.clone());
        }
        let should_defer = match &record.payload {
            SyncPayload::SecretBundle { .. } => {
                // references holds the three possible owner keys; the bundle is
                // only initially deferred when no owner is present or tombstoned.
                // A present-but-deferred owner reaches it via the index below.
                !references
                    .iter()
                    .any(|c| present.contains(c) || deleted.contains(c))
            }
            _ => references
                .iter()
                .any(|reference| !present.contains(reference) && !deleted.contains(reference)),
        };
        if should_defer && deferred.insert(key.clone()) {
            queue.push_back(key);
        }
    }
    while let Some(source) = queue.pop_front() {
        if let Some(dependents_of_source) = dependents.get(&source) {
            for dependent in dependents_of_source {
                if deferred.insert(dependent.clone()) {
                    queue.push_back(dependent.clone());
                }
            }
        }
    }
    let mut repairs = RelationRepairs::default();
    records.retain_mut(|record| {
        let key = (record.payload.entity_kind(), record.payload.entity_id());
        if deferred.contains(&key) {
            return true;
        }
        let changed = match &mut record.payload {
            SyncPayload::Folder(folder) => {
                let parent = parents.get(&folder.id).copied().flatten();
                let changed = parent != folder.parent_id;
                folder.parent_id = parent;
                changed
            }
            SyncPayload::Server(server) => {
                // Missing-but-tombstoned parents reach here (deferred records returned
                // above); detach the nullable links.
                let mut changed = false;
                if let Some(folder_id) = server.folder_id
                    && !parents.contains_key(&folder_id)
                {
                    server.folder_id = None;
                    changed = true;
                }
                if let Some(identity_id) = server.identity_id
                    && !identities.contains(&identity_id)
                {
                    server.identity_id = None;
                    changed = true;
                }
                // A ProxyJump to a deleted server is preserved as-is below: the
                // profile stays explicitly unavailable (connection fails NotFound)
                // instead of silently becoming a direct connection on another route.
                changed
            }
            SyncPayload::Snippet(snippet) => {
                let old = snippet.folder_id;
                snippet.folder_id = old.filter(|id| parents.contains_key(id));
                old != snippet.folder_id
            }
            SyncPayload::PortForward(rule) if !servers.contains(&rule.server_id) => {
                repairs.removed.push(deletion_for(record));
                return false;
            }
            SyncPayload::RemoteDesktop(profile) => {
                if rebootstrap && matches!(profile.transport, RemoteDesktopTransport::SshTunnel { server_id } if !servers.contains(&server_id) && deleted.contains(&(SyncEntityKind::Server, server_id.as_canonical_string()))) {
                    repairs.removed.push(deletion_for(record));
                    return false;
                }
                let mut changed = false;
                if let Some(server_id) = profile.server_id
                    && !servers.contains(&server_id)
                {
                    profile.server_id = None;
                    changed = true;
                }
                // A tunnel to a deleted server is preserved as-is: converting it to
                // DirectTcp would silently retarget the profile at this machine
                // instead of through SSH. The profile stays unavailable and
                // connection attempts fail with NotFound until repointed.
                changed
            }
            _ => false,
        };
        if changed {
            record.updated_at_ms = record.updated_at_ms.saturating_add(1);
            match &mut record.payload {
                SyncPayload::Folder(folder) => folder.updated_at_ms = record.updated_at_ms,
                SyncPayload::Server(server) => server.updated_at_ms = record.updated_at_ms,
                SyncPayload::Snippet(snippet) => snippet.updated_at_ms = record.updated_at_ms,
                SyncPayload::RemoteDesktop(profile) => profile.updated_at_ms = record.updated_at_ms,
                _ => {}
            }
            repairs.revised.push(record.clone());
        }
        true
    });
    let owners: BTreeMap<_, _> = records
        .iter()
        .filter_map(|record| {
            record.payload.portable_secret_refs().map(|refs| {
                (
                    record.payload.entity_id(),
                    (refs, record.updated_at_ms, record.device_id.clone()),
                )
            })
        })
        .collect();
    records.retain_mut(|record| {
        if deferred.contains(&(record.payload.entity_kind(), record.payload.entity_id())) {
            return true;
        }
        let SyncPayload::SecretBundle { id, entries } = &mut record.payload else {
            return true;
        };
        let owner = owners.get(&id.to_string());
        // A bundle newer than its owner revision is a replacement whose owner
        // revision has not landed yet; filtering its entries against the older
        // owner's refs would empty it and schedule its deletion at its own
        // timestamp. Keep it intact until the revisions are consistent.
        let bundle_identity = (record.updated_at_ms, record.device_id.clone());
        let bundle_newer_than_owner = owner.is_some_and(|(_, time, device)| {
            (bundle_identity.0, bundle_identity.1.as_str()) > (*time, device.as_str())
        });
        if bundle_newer_than_owner {
            return true;
        }
        let previous_len = entries.len();
        entries.retain(|reference, _| {
            owner.is_some_and(|(refs, _, _)| refs.contains(reference))
                && reference.kind().is_sync_portable()
        });
        if entries.is_empty() {
            // Borrow no timestamp from the owner: a peer may legitimately upload a
            // fresh bundle at the owner's newer timestamp, and an owner-stamped
            // tombstone would win that tie and delete the new secret permanently.
            repairs.removed.push(deletion_for(record));
            return false;
        }
        if previous_len != entries.len() {
            if let Some((_, time, device)) = owner
                && (*time, device.as_str()) > record_identity_key(record)
            {
                record.updated_at_ms = *time;
                record.device_id.clone_from(device);
            }
            repairs.revised.push(record.clone());
        }
        true
    });
    repairs.deferred = deferred.into_iter().collect();
    repairs
}

fn sanitize_record(record: &SyncRecord) -> SyncRecord {
    let payload = match &record.payload {
        SyncPayload::RemoteDesktop(profile) => SyncPayload::RemoteDesktop(profile.portable()),
        SyncPayload::Server(server) => SyncPayload::Server(server.portable()),
        other => other.clone(),
    };
    SyncRecord {
        payload,
        updated_at_ms: record.updated_at_ms,
        device_id: record.device_id.clone(),
    }
}

fn index_records(records: &[SyncRecord]) -> DomainResult<BTreeMap<EntityKey, SyncRecord>> {
    let mut map: BTreeMap<EntityKey, SyncRecord> = BTreeMap::new();
    for raw_record in records {
        validate_sync_record(raw_record)?;
        let record = sanitize_record(raw_record);
        let key = (record.payload.entity_kind(), record.payload.entity_id());
        if let Some(existing) = map.get(&key) {
            let winner =
                if let Some(revoked) = try_merge_revoked_host_key(Some(existing), Some(&record)) {
                    revoked
                } else if record_identity_key(&record) >= record_identity_key(existing) {
                    record
                } else {
                    existing.clone()
                };
            map.insert(key, winner);
        } else {
            map.insert(key, record);
        }
    }
    Ok(map)
}

fn index_tombstones(
    tombstones: &[SyncTombstone],
) -> DomainResult<BTreeMap<EntityKey, SyncTombstone>> {
    let mut map: BTreeMap<EntityKey, SyncTombstone> = BTreeMap::new();
    for tombstone in tombstones {
        tombstone.validate()?;
        let key = (tombstone.entity_kind, tombstone.entity_id.clone());
        if let Some(existing) = map.get(&key) {
            if tomb_identity_key(tombstone) > tomb_identity_key(existing) {
                map.insert(key, tombstone.clone());
            }
        } else {
            map.insert(key, tombstone.clone());
        }
    }
    Ok(map)
}

fn record_identity_key(record: &SyncRecord) -> (i64, &str) {
    (record.updated_at_ms, record.device_id.as_str())
}

fn tomb_identity_key(tombstone: &SyncTombstone) -> (i64, &str) {
    (tombstone.deleted_at_ms, tombstone.device_id.as_str())
}

fn pick_winning_record<'a>(
    local: Option<&'a SyncRecord>,
    remote: Option<&'a SyncRecord>,
) -> (Option<SyncRecord>, bool) {
    match (local, remote) {
        (Some(a), Some(b)) => {
            let conflict = record_identity_key(a) != record_identity_key(b);
            if record_identity_key(a) >= record_identity_key(b) {
                (Some(a.clone()), conflict)
            } else {
                (Some(b.clone()), conflict)
            }
        }
        (Some(a), None) => (Some(a.clone()), false),
        (None, Some(b)) => (Some(b.clone()), false),
        (None, None) => (None, false),
    }
}

fn pick_winning_tombstone<'a>(
    local: Option<&'a SyncTombstone>,
    remote: Option<&'a SyncTombstone>,
) -> Option<&'a SyncTombstone> {
    match (local, remote) {
        (Some(a), Some(b)) => {
            if tomb_identity_key(a) >= tomb_identity_key(b) {
                Some(a)
            } else {
                Some(b)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn as_host_key(record: &SyncRecord) -> Option<&HostKeyRecord> {
    match &record.payload {
        SyncPayload::HostKey(hk) => Some(hk),
        _ => None,
    }
}

fn try_merge_revoked_host_key(
    local: Option<&SyncRecord>,
    remote: Option<&SyncRecord>,
) -> Option<SyncRecord> {
    let any_revoked = local
        .and_then(as_host_key)
        .is_some_and(|hk| hk.trust_state == TrustState::Revoked)
        || remote
            .and_then(as_host_key)
            .is_some_and(|hk| hk.trust_state == TrustState::Revoked);
    if !any_revoked {
        return None;
    }

    let (base, other) = match (local, remote) {
        (Some(a), Some(b)) => {
            if record_identity_key(a) >= record_identity_key(b) {
                (a, Some(b))
            } else {
                (b, Some(a))
            }
        }
        (Some(a), None) => (a, None),
        (None, Some(b)) => (b, None),
        (None, None) => return None,
    };

    let mut merged_hk = as_host_key(base)?.clone();
    merged_hk.trust_state = TrustState::Revoked;
    if let Some(other_hk) = other.and_then(as_host_key) {
        merged_hk.first_seen_ms = merged_hk.first_seen_ms.min(other_hk.first_seen_ms);
        merged_hk.last_seen_ms = merged_hk.last_seen_ms.max(other_hk.last_seen_ms);
    }

    Some(SyncRecord {
        payload: SyncPayload::HostKey(merged_hk),
        updated_at_ms: base.updated_at_ms,
        device_id: base.device_id.clone(),
    })
}

fn host_keys_conflict(a: &SyncRecord, b: &SyncRecord) -> bool {
    match (as_host_key(a), as_host_key(b)) {
        (Some(ha), Some(hb)) => {
            ha.trust_state != hb.trust_state || record_identity_key(a) != record_identity_key(b)
        }
        _ => false,
    }
}

fn host_key_differs_from_merged(original: &SyncRecord, merged: &SyncRecord) -> bool {
    match (as_host_key(original), as_host_key(merged)) {
        (Some(orig_hk), Some(merged_hk)) => {
            orig_hk.trust_state != merged_hk.trust_state
                || orig_hk.first_seen_ms != merged_hk.first_seen_ms
                || orig_hk.last_seen_ms != merged_hk.last_seen_ms
                || record_identity_key(original) != record_identity_key(merged)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use domain::SecretString;
    use domain::model::{
        Folder, FolderId, HostKeyId, HostPatternKind, MonitorSettings, PortableAppSettings,
        PortableTerminalSettings, RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProtocol,
        RemoteDesktopTransport, SecretKeyRef, SecretKind, ServerId, SharedFolderRule, SyncState,
        SyncVaultId, UiLocale, UiThemeMode,
    };

    use super::*;
    use crate::crypto::init_vault_metadata;

    fn folder_record(id: FolderId, name: &str, updated_at_ms: i64, device_id: &str) -> SyncRecord {
        SyncRecord {
            payload: SyncPayload::Folder(Folder {
                id,
                name: name.into(),
                parent_id: None,
                sort_order: 0,
                created_at_ms: 1,
                updated_at_ms,
            }),
            updated_at_ms,
            device_id: device_id.into(),
        }
    }

    fn rdp_record(
        id: RemoteDesktopId,
        host: &str,
        shared_folders: Vec<SharedFolderRule>,
        updated_at_ms: i64,
        device_id: &str,
    ) -> SyncRecord {
        SyncRecord {
            payload: SyncPayload::RemoteDesktop(RemoteDesktopProfile {
                id,
                server_id: None,
                name: "Workstation".into(),
                protocol: RemoteDesktopProtocol::Rdp,
                host: host.into(),
                port: 3389,
                username: Some("alice".into()),
                domain: None,
                secret_ref: None,
                transport: RemoteDesktopTransport::DirectTcp,
                options: RemoteDesktopOptions {
                    enable_clipboard: true,
                    enable_audio: true,
                    enable_dynamic_resize: true,
                    shared_folders,
                },
                tls_fingerprint_sha256: Some("AA:BB".into()),
                created_at_ms: 1,
                updated_at_ms,
            }),
            updated_at_ms,
            device_id: device_id.into(),
        }
    }

    fn host_key_record(
        row_id: HostKeyId,
        trust_state: TrustState,
        updated_at_ms: i64,
        device_id: &str,
    ) -> SyncRecord {
        SyncRecord {
            payload: SyncPayload::HostKey(HostKeyRecord {
                id: row_id,
                host_pattern_kind: HostPatternKind::Exact,
                host: "Edge.Internal".into(),
                port: 22,
                algorithm: "ssh-ed25519".into(),
                public_key_blob: vec![1, 2, 3],
                fingerprint_sha256: "SHA256:fixture".into(),
                trust_state,
                first_seen_ms: 10,
                last_seen_ms: updated_at_ms,
            }),
            updated_at_ms,
            device_id: device_id.into(),
        }
    }

    async fn test_vault(horizon: i64) -> (VaultMetadata, crate::crypto::SyncVaultKey) {
        let (meta, key) = init_vault_metadata(SecretString::new("merge-test-pass"))
            .await
            .unwrap();
        let meta = meta.with_tombstone_horizon(&key, horizon).unwrap();
        (meta, key)
    }

    #[tokio::test]
    async fn repairs_cycles_and_orphaned_secret_bundles_deterministically() {
        let (vault, _) = test_vault(0).await;
        let a = FolderId::generate();
        let b = FolderId::generate();
        let mut first = folder_record(a, "a", 10, "alpha");
        let mut second = folder_record(b, "b", 10, "bravo");
        if let SyncPayload::Folder(folder) = &mut first.payload {
            folder.parent_id = Some(b);
        }
        if let SyncPayload::Folder(folder) = &mut second.payload {
            folder.parent_id = Some(a);
        }
        let owner = RemoteDesktopId::generate();
        let profile = rdp_record(owner, "host", vec![], 20, "alpha");
        let bundle = SyncRecord {
            payload: SyncPayload::SecretBundle {
                id: owner.as_uuid(),
                entries: BTreeMap::from([(
                    SecretKeyRef::generate(SecretKind::RemoteDesktopPassword),
                    SecretString::new("old"),
                )]),
            },
            updated_at_ms: 30,
            device_id: "bravo".into(),
        };
        let local = SyncSnapshot {
            records: vec![first, profile],
            ..Default::default()
        };
        let remote = SyncSnapshot {
            records: vec![second, bundle],
            ..Default::default()
        };
        for (left, right) in [(&local, &remote), (&remote, &local)] {
            let outcome = merge_snapshots(left, right, &vault, 100).unwrap();
            assert!(outcome.merged_records.iter().any(|r| matches!(&r.payload, SyncPayload::Folder(folder) if folder.id == a.min(b) && folder.parent_id.is_none() && folder.updated_at_ms == 11)));
            // The bundle (t=30) is newer than its owner revision (t=20) with a
            // different ref, so cleanup defers: the bundle is kept intact this
            // cycle instead of being emptied and tombstoned at its own timestamp.
            assert!(
                outcome
                    .merged_records
                    .iter()
                    .any(|r| r.payload.entity_kind() == SyncEntityKind::SecretBundle)
            );
            assert!(
                !outcome
                    .surviving_tombstones
                    .iter()
                    .any(|t| t.entity_kind == SyncEntityKind::SecretBundle)
            );
        }
    }

    #[tokio::test]
    async fn rejects_rolled_back_horizon_and_keeps_standalone_rebootstrap_tombstones() {
        let (vault, _) = test_vault(50).await;
        let local = SyncSnapshot {
            state: Some(SyncState {
                vault_id: vault.vault_id,
                last_sync_at_ms: Some(100),
                tombstone_horizon_ms: 80,
            }),
            ..Default::default()
        };
        assert!(matches!(
            merge_snapshots(&local, &SyncSnapshot::default(), &vault, 100),
            Err(DomainError::SyncConflict(_))
        ));
        let revoked = host_key_record(HostKeyId::generate(), TrustState::Revoked, 20, "local");
        let revoked_id = revoked.payload.entity_id();
        let standalone = SyncTombstone {
            entity_kind: SyncEntityKind::Folder,
            entity_id: FolderId::generate().as_canonical_string(),
            deleted_at_ms: 60,
            device_id: "remote".into(),
        };
        let competing = SyncTombstone {
            entity_kind: SyncEntityKind::HostKey,
            entity_id: revoked_id.clone(),
            deleted_at_ms: 70,
            device_id: "remote".into(),
        };
        let remote = SyncSnapshot {
            tombstones: vec![standalone.clone(), competing],
            ..Default::default()
        };
        let outcome = rebootstrap_snapshot(&[revoked], &[], &remote, &vault, 1_000).unwrap();
        assert_eq!(outcome.surviving_tombstones.len(), 1);
        assert_eq!(outcome.surviving_tombstones[0], standalone);
        assert!(outcome.remote_deletes.contains(&(
            RemoteDeleteCategory::Tombstone,
            SyncEntityKind::HostKey,
            revoked_id
        )));
    }

    #[tokio::test]
    async fn concurrent_edits_equal_timestamp_tie_break_and_delete_vs_edit_rules() {
        let (vault, _) = test_vault(0).await;
        let state = Some(SyncState {
            vault_id: vault.vault_id,
            last_sync_at_ms: Some(100),
            tombstone_horizon_ms: 0,
        });

        let concurrent_id = FolderId::generate();
        let tie_id = FolderId::generate();
        let dead_wins_id = FolderId::generate();
        let live_wins_id = FolderId::generate();

        let local = SyncSnapshot {
            records: vec![
                folder_record(concurrent_id, "Local Old", 150, "dev-a"),
                folder_record(tie_id, "Local Tie Alpha", 200, "dev-a"),
                folder_record(dead_wins_id, "Deleted Edit", 250, "dev-a"),
                folder_record(live_wins_id, "Revived Edit", 350, "dev-a"),
            ],
            tombstones: vec![],
            state: state.clone(),
        };

        let remote = SyncSnapshot {
            records: vec![
                folder_record(concurrent_id, "Remote Newer", 180, "dev-b"),
                folder_record(tie_id, "Remote Tie Bravo", 200, "dev-b"),
            ],
            tombstones: vec![
                SyncTombstone {
                    entity_kind: SyncEntityKind::Folder,
                    entity_id: dead_wins_id.as_canonical_string(),
                    deleted_at_ms: 250,
                    device_id: "dev-b".into(),
                },
                SyncTombstone {
                    entity_kind: SyncEntityKind::Folder,
                    entity_id: live_wins_id.as_canonical_string(),
                    deleted_at_ms: 300,
                    device_id: "dev-b".into(),
                },
            ],
            state: None,
        };

        let outcome = merge_snapshots(&local, &remote, &vault, 500).unwrap();
        assert_eq!(outcome.conflicts_resolved, 4);

        // Newer remote timestamp wins; equal timestamp tie breaks lexicographically (`dev-b` > `dev-a`).
        let merged_names: BTreeMap<String, String> = outcome
            .merged_records
            .iter()
            .filter_map(|r| match &r.payload {
                SyncPayload::Folder(f) => Some((f.id.as_canonical_string(), f.name.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            merged_names
                .get(&concurrent_id.as_canonical_string())
                .unwrap(),
            "Remote Newer"
        );
        assert_eq!(
            merged_names.get(&tie_id.as_canonical_string()).unwrap(),
            "Remote Tie Bravo"
        );
        assert!(!merged_names.contains_key(&dead_wins_id.as_canonical_string()));
        assert_eq!(
            merged_names
                .get(&live_wins_id.as_canonical_string())
                .unwrap(),
            "Revived Edit"
        );
        assert_eq!(
            outcome.local_deletes,
            vec![(SyncEntityKind::Folder, dead_wins_id.as_canonical_string())]
        );
        assert!(outcome.remote_deletes.iter().any(|(cat, kind, id)| {
            *cat == RemoteDeleteCategory::Tombstone
                && *kind == SyncEntityKind::Folder
                && id == &live_wins_id.as_canonical_string()
        }));
    }

    #[tokio::test]
    async fn revoked_host_key_beats_newer_trusted_and_tombstones_across_device_uuids() {
        let (vault, _) = test_vault(0).await;
        let revoked_old = host_key_record(HostKeyId::generate(), TrustState::Revoked, 10, "dev-a");
        let newer_trusted =
            host_key_record(HostKeyId::generate(), TrustState::Trusted, 999, "dev-z");
        let hk_entity_id = revoked_old.payload.entity_id();

        let local = SyncSnapshot {
            records: vec![newer_trusted],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::HostKey,
                entity_id: hk_entity_id.clone(),
                deleted_at_ms: 2_000,
                device_id: "dev-z".into(),
            }],
            state: None,
        };
        let remote = SyncSnapshot {
            records: vec![revoked_old],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::HostKey,
                entity_id: hk_entity_id.clone(),
                deleted_at_ms: 3_000,
                device_id: "dev-y".into(),
            }],
            state: None,
        };

        let outcome = merge_snapshots(&local, &remote, &vault, 5_000).unwrap();
        assert_eq!(outcome.merged_records.len(), 1);
        match &outcome.merged_records[0].payload {
            SyncPayload::HostKey(hk) => {
                assert_eq!(hk.trust_state, TrustState::Revoked);
                assert_eq!(hk.last_seen_ms, 999);
            }
            _ => panic!("expected host key"),
        }
        assert!(outcome.surviving_tombstones.is_empty());
        assert!(outcome.local_deletes.is_empty());
        assert!(outcome.remote_deletes.contains(&(
            RemoteDeleteCategory::Tombstone,
            SyncEntityKind::HostKey,
            hk_entity_id
        )));
    }

    #[tokio::test]
    async fn tombstone_90_day_pruning_and_stale_device_rejoin_guard() {
        let now_ms = 200 * 24 * 60 * 60 * 1000i64;
        let expected_cutoff = now_ms - TOMBSTONE_RETENTION_MS;
        let (vault, key) = test_vault(0).await;

        let expired_id = FolderId::generate();
        let fresh_id = FolderId::generate();
        let local = SyncSnapshot {
            records: vec![],
            tombstones: vec![
                SyncTombstone {
                    entity_kind: SyncEntityKind::Folder,
                    entity_id: expired_id.as_canonical_string(),
                    deleted_at_ms: expected_cutoff - 1,
                    device_id: "dev-a".into(),
                },
                SyncTombstone {
                    entity_kind: SyncEntityKind::Folder,
                    entity_id: fresh_id.as_canonical_string(),
                    deleted_at_ms: expected_cutoff + 1_000,
                    device_id: "dev-a".into(),
                },
            ],
            state: Some(SyncState {
                vault_id: vault.vault_id,
                last_sync_at_ms: Some(now_ms - 1_000),
                tombstone_horizon_ms: 0,
            }),
        };
        let remote = SyncSnapshot {
            records: vec![],
            tombstones: vec![local.tombstones[0].clone()],
            state: None,
        };

        let outcome = merge_snapshots(&local, &remote, &vault, now_ms).unwrap();
        assert_eq!(outcome.pruned_tombstones.len(), 1);
        assert_eq!(outcome.surviving_tombstones.len(), 1);
        assert_eq!(outcome.prune_cutoff_ms, Some(expected_cutoff));
        assert_eq!(outcome.next_tombstone_horizon_ms, expected_cutoff);
        assert!(outcome.remote_deletes.contains(&(
            RemoteDeleteCategory::Tombstone,
            SyncEntityKind::Folder,
            expired_id.as_canonical_string()
        )));

        // Advance vault horizon; stale returning device or different vault must trigger SyncRebootstrapRequired.
        let advanced_vault = vault.with_tombstone_horizon(&key, expected_cutoff).unwrap();

        let stale_local = SyncSnapshot {
            records: vec![folder_record(expired_id, "Zombie Folder", 10, "stale-dev")],
            tombstones: vec![],
            state: Some(SyncState {
                vault_id: advanced_vault.vault_id,
                last_sync_at_ms: Some(expected_cutoff - 500),
                tombstone_horizon_ms: 0,
            }),
        };
        assert!(matches!(
            merge_snapshots(
                &stale_local,
                &SyncSnapshot::default(),
                &advanced_vault,
                now_ms
            ),
            Err(DomainError::SyncRebootstrapRequired { .. })
        ));

        // Progress from an unrelated vault does NOT exempt this device from rebootstrap.
        let other_vault_local = SyncSnapshot {
            records: vec![],
            tombstones: vec![],
            state: Some(SyncState {
                vault_id: SyncVaultId::generate(),
                last_sync_at_ms: Some(now_ms),
                tombstone_horizon_ms: expected_cutoff,
            }),
        };
        assert!(matches!(
            merge_snapshots(
                &other_vault_local,
                &SyncSnapshot::default(),
                &advanced_vault,
                now_ms
            ),
            Err(DomainError::SyncRebootstrapRequired { .. })
        ));
    }

    #[tokio::test]
    async fn remote_desktop_shared_folders_preserved_only_for_unchanged_peer() {
        let (vault, _) = test_vault(0).await;
        let id = RemoteDesktopId::generate();
        let local_shares = vec![SharedFolderRule {
            name: "LocalShare".into(),
            local_path: "/tmp/share".into(),
            read_only: true,
        }];
        let local_profile =
            match rdp_record(id, "rdp.internal", local_shares.clone(), 100, "dev-a").payload {
                SyncPayload::RemoteDesktop(p) => p,
                _ => unreachable!(),
            };

        // Sync upload strips `shared_folders` cleanly.
        let local = SyncSnapshot {
            records: vec![rdp_record(
                id,
                "rdp.internal",
                local_shares.clone(),
                200,
                "dev-a",
            )],
            tombstones: vec![],
            state: None,
        };
        let outcome = merge_snapshots(&local, &SyncSnapshot::default(), &vault, 300).unwrap();
        match &outcome.remote_puts[0] {
            RemotePutAction::Record(rec) => match &rec.payload {
                SyncPayload::RemoteDesktop(profile) => {
                    assert!(profile.options.shared_folders.is_empty())
                }
                _ => panic!("expected rdp"),
            },
            _ => panic!("expected record put"),
        }

        // Local apply retains shares ONLY for unchanged peer, clears when host/peer changes.
        let same_peer_incoming = match rdp_record(id, "rdp.internal", vec![], 250, "dev-b").payload
        {
            SyncPayload::RemoteDesktop(p) => p,
            _ => unreachable!(),
        };
        let applied_same =
            reconcile_remote_desktop_for_local_apply(&same_peer_incoming, Some(&local_profile));
        assert_eq!(applied_same.options.shared_folders, local_shares);

        let changed_peer_incoming =
            match rdp_record(id, "changed.internal", vec![], 260, "dev-b").payload {
                SyncPayload::RemoteDesktop(p) => p,
                _ => unreachable!(),
            };
        let applied_changed =
            reconcile_remote_desktop_for_local_apply(&changed_peer_incoming, Some(&local_profile));
        assert!(applied_changed.options.shared_folders.is_empty());

        // Portable settings check passes validation too.
        let portable_rec = SyncRecord {
            payload: SyncPayload::Settings(PortableAppSettings {
                ui_locale: UiLocale::Vi,
                ui_theme: UiThemeMode::Dark,
                terminal: PortableTerminalSettings {
                    font_family: "JetBrains Mono".into(),
                    font_size: 14.0,
                    theme_name: "torii-dark".into(),
                    scrollback_lines: 5_000,
                    paste_protection: true,
                    osc52_policy: domain::model::Osc52Policy::Disabled,
                },
                monitor: MonitorSettings::default(),
            }),
            updated_at_ms: 100,
            device_id: "dev-a".into(),
        };
        assert!(validate_sync_record(&portable_rec).is_ok());
    }

    #[tokio::test]
    async fn rebootstrap_excludes_remote_records_shadowed_by_remote_tombstones() {
        let (vault, _) = test_vault(0).await;
        let deleted_id = FolderId::generate();
        let surviving_id = FolderId::generate();
        let remote = SyncSnapshot {
            records: vec![
                SyncRecord {
                    payload: SyncPayload::Folder(Folder {
                        id: deleted_id,
                        name: "DeletedAt200".into(),
                        parent_id: None,
                        sort_order: 1,
                        created_at_ms: 10,
                        updated_at_ms: 100,
                    }),
                    updated_at_ms: 100,
                    device_id: "dev-a".into(),
                },
                SyncRecord {
                    payload: SyncPayload::Folder(Folder {
                        id: surviving_id,
                        name: "LiveAt300".into(),
                        parent_id: None,
                        sort_order: 2,
                        created_at_ms: 10,
                        updated_at_ms: 300,
                    }),
                    updated_at_ms: 300,
                    device_id: "dev-a".into(),
                },
            ],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Folder,
                entity_id: deleted_id.as_canonical_string(),
                deleted_at_ms: 200,
                device_id: "dev-b".into(),
            }],
            state: None,
        };

        let outcome = rebootstrap_snapshot(&[], &[], &remote, &vault, 1_000).unwrap();
        assert_eq!(outcome.local_upserts.len(), 1);
        assert_eq!(
            outcome.local_upserts[0].payload.entity_id(),
            surviving_id.as_canonical_string()
        );
        assert_eq!(outcome.surviving_tombstones.len(), 1);
    }

    #[tokio::test]
    async fn rebootstrap_clears_dangling_nullable_parents_of_tombstoned_records() {
        let (vault, _) = test_vault(0).await;
        let deleted_parent_id = FolderId::generate();
        let child_folder_id = FolderId::generate();
        let remote = SyncSnapshot {
            records: vec![
                SyncRecord {
                    payload: SyncPayload::Folder(Folder {
                        id: deleted_parent_id,
                        name: "DeletedParent".into(),
                        parent_id: None,
                        sort_order: 1,
                        created_at_ms: 10,
                        updated_at_ms: 100,
                    }),
                    updated_at_ms: 100,
                    device_id: "dev-a".into(),
                },
                SyncRecord {
                    payload: SyncPayload::Folder(Folder {
                        id: child_folder_id,
                        name: "SurvivingChild".into(),
                        parent_id: Some(deleted_parent_id),
                        sort_order: 2,
                        created_at_ms: 10,
                        updated_at_ms: 300,
                    }),
                    updated_at_ms: 300,
                    device_id: "dev-a".into(),
                },
            ],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Folder,
                entity_id: deleted_parent_id.as_canonical_string(),
                deleted_at_ms: 200,
                device_id: "dev-b".into(),
            }],
            state: None,
        };

        let outcome = rebootstrap_snapshot(&[], &[], &remote, &vault, 1_000).unwrap();
        assert_eq!(outcome.local_upserts.len(), 1);
        match &outcome.local_upserts[0].payload {
            SyncPayload::Folder(f) => {
                assert_eq!(f.id, child_folder_id);
                assert_eq!(f.parent_id, None);
            }
            other => panic!("expected folder upsert, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn rebootstrap_drops_orphaned_secret_bundles_of_dropped_tunneled_rdp_profiles() {
        let (vault, _) = test_vault(0).await;
        let dead_bastion_id = ServerId::generate();
        let tunneled_rdp_id = RemoteDesktopId::generate();
        let live_rdp_id = RemoteDesktopId::generate();
        let tunneled_pw_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        let live_pw_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);

        let remote = SyncSnapshot {
            records: vec![
                SyncRecord {
                    payload: SyncPayload::RemoteDesktop(RemoteDesktopProfile {
                        id: tunneled_rdp_id,
                        server_id: Some(dead_bastion_id),
                        name: "Orphaned Tunneled".into(),
                        protocol: RemoteDesktopProtocol::Rdp,
                        host: "10.0.0.10".into(),
                        port: 3389,
                        username: Some("alice".into()),
                        domain: None,
                        secret_ref: Some(tunneled_pw_ref.clone()),
                        transport: RemoteDesktopTransport::SshTunnel {
                            server_id: dead_bastion_id,
                        },
                        options: RemoteDesktopOptions::default(),
                        tls_fingerprint_sha256: None,
                        created_at_ms: 10,
                        updated_at_ms: 200,
                    }),
                    updated_at_ms: 200,
                    device_id: "dev-a".into(),
                },
                SyncRecord {
                    payload: SyncPayload::SecretBundle {
                        id: tunneled_rdp_id.as_uuid(),
                        entries: BTreeMap::from([(
                            tunneled_pw_ref,
                            domain::SecretString::new("orphaned-secret"),
                        )]),
                    },
                    updated_at_ms: 200,
                    device_id: "dev-a".into(),
                },
                SyncRecord {
                    payload: SyncPayload::RemoteDesktop(RemoteDesktopProfile {
                        id: live_rdp_id,
                        server_id: None,
                        name: "Live Direct".into(),
                        protocol: RemoteDesktopProtocol::Vnc,
                        host: "10.0.0.20".into(),
                        port: 5900,
                        username: None,
                        domain: None,
                        secret_ref: Some(live_pw_ref.clone()),
                        transport: RemoteDesktopTransport::DirectTcp,
                        options: RemoteDesktopOptions::default(),
                        tls_fingerprint_sha256: None,
                        created_at_ms: 10,
                        updated_at_ms: 200,
                    }),
                    updated_at_ms: 200,
                    device_id: "dev-a".into(),
                },
                SyncRecord {
                    payload: SyncPayload::SecretBundle {
                        id: live_rdp_id.as_uuid(),
                        entries: BTreeMap::from([(
                            live_pw_ref,
                            domain::SecretString::new("kept-secret"),
                        )]),
                    },
                    updated_at_ms: 200,
                    device_id: "dev-a".into(),
                },
            ],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Server,
                entity_id: dead_bastion_id.as_canonical_string(),
                deleted_at_ms: 300,
                device_id: "dev-b".into(),
            }],
            state: None,
        };

        let outcome = rebootstrap_snapshot(&[], &[], &remote, &vault, 1_000).unwrap();
        assert_eq!(outcome.local_upserts.len(), 2);
        assert!(outcome.local_upserts.iter().any(|rec| matches!(
            &rec.payload,
            SyncPayload::RemoteDesktop(p) if p.id == live_rdp_id
        )));
        assert!(outcome.local_upserts.iter().any(|rec| matches!(
            &rec.payload,
            SyncPayload::SecretBundle { id, .. } if *id == live_rdp_id.as_uuid()
        )));
        assert!(!outcome.local_upserts.iter().any(|rec| matches!(
            &rec.payload,
            SyncPayload::SecretBundle { id, .. } if *id == tunneled_rdp_id.as_uuid()
        )));
    }

    #[tokio::test]
    async fn missing_parent_without_tombstone_defers_child_instead_of_detaching() {
        let (vault, _) = test_vault(0).await;
        let parent_id = FolderId::generate();
        let child_id = FolderId::generate();
        let mut child = folder_record(child_id, "child", 100, "dev-a");
        if let SyncPayload::Folder(folder) = &mut child.payload {
            folder.parent_id = Some(parent_id);
        }
        let local = SyncSnapshot {
            records: vec![child.clone()],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &SyncSnapshot::default(), &vault, 2_000).unwrap();
        let merged_child = outcome
            .merged_records
            .iter()
            .find(|rec| rec.payload.entity_id() == child_id.as_canonical_string())
            .expect("deferred child stays in merged view");
        match &merged_child.payload {
            SyncPayload::Folder(folder) => {
                assert_eq!(folder.parent_id, Some(parent_id));
                assert_eq!(folder.updated_at_ms, 100);
            }
            other => panic!("expected folder, got {other:?}"),
        }
        assert!(
            !outcome
                .local_upserts
                .iter()
                .any(|rec| rec.payload.entity_id() == child_id.as_canonical_string())
        );
        assert!(!outcome.remote_puts.iter().any(|action| matches!(
            action,
            RemotePutAction::Record(rec) if rec.payload.entity_id() == child_id.as_canonical_string()
        )));
        assert!(outcome.pruned_tombstones.is_empty());
        assert_eq!(outcome.next_tombstone_horizon_ms, 0);

        // A tombstone for the parent confirms deletion, so detaching is a real repair.
        let local = SyncSnapshot {
            records: vec![child],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Folder,
                entity_id: parent_id.as_canonical_string(),
                deleted_at_ms: 50,
                device_id: "dev-b".into(),
            }],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &SyncSnapshot::default(), &vault, 2_000).unwrap();
        let merged_child = outcome
            .merged_records
            .iter()
            .find(|rec| rec.payload.entity_id() == child_id.as_canonical_string())
            .unwrap();
        match &merged_child.payload {
            SyncPayload::Folder(folder) => {
                assert_eq!(folder.parent_id, None);
                assert_eq!(folder.updated_at_ms, 101);
            }
            other => panic!("expected folder, got {other:?}"),
        }
        assert!(
            outcome
                .local_upserts
                .iter()
                .any(|rec| rec.payload.entity_id() == child_id.as_canonical_string())
        );
        assert!(outcome.remote_puts.iter().any(|action| matches!(
            action,
            RemotePutAction::Record(rec) if rec.payload.entity_id() == child_id.as_canonical_string()
        )));
    }

    #[tokio::test]
    async fn stale_bundle_tombstone_keeps_bundle_timestamp_not_owner() {
        let (vault, _) = test_vault(0).await;
        let owner_id = RemoteDesktopId::generate();
        let old_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        let new_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        let mut profile = rdp_record(owner_id, "host", vec![], 200, "dev-a");
        if let SyncPayload::RemoteDesktop(p) = &mut profile.payload {
            p.secret_ref = Some(new_ref.clone());
        }
        let old_bundle = SyncRecord {
            payload: SyncPayload::SecretBundle {
                id: owner_id.as_uuid(),
                entries: BTreeMap::from([(old_ref, SecretString::new("old"))]),
            },
            updated_at_ms: 100,
            device_id: "dev-b".into(),
        };
        let local = SyncSnapshot {
            records: vec![profile.clone()],
            ..Default::default()
        };
        let remote = SyncSnapshot {
            records: vec![old_bundle],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &remote, &vault, 1_000).unwrap();
        assert!(
            !outcome
                .merged_records
                .iter()
                .any(|rec| rec.payload.entity_kind() == SyncEntityKind::SecretBundle)
        );
        assert_eq!(outcome.surviving_tombstones.len(), 1);
        assert_eq!(
            outcome.surviving_tombstones[0].deleted_at_ms, 100,
            "tombstone must use the stale bundle timestamp, not the owner timestamp"
        );
        let tombstone = outcome.surviving_tombstones[0].clone();

        // The owner's fresh bundle at its own timestamp 200 now beats the tombstone.
        let fresh_bundle = SyncRecord {
            payload: SyncPayload::SecretBundle {
                id: owner_id.as_uuid(),
                entries: BTreeMap::from([(new_ref.clone(), SecretString::new("new"))]),
            },
            updated_at_ms: 200,
            device_id: "dev-a".into(),
        };
        let remote = SyncSnapshot {
            records: vec![fresh_bundle],
            tombstones: vec![tombstone],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &remote, &vault, 1_000).unwrap();
        assert!(outcome.merged_records.iter().any(|rec| matches!(
            &rec.payload,
            SyncPayload::SecretBundle { entries, .. } if entries.contains_key(&new_ref)
        )));
        assert!(outcome.surviving_tombstones.is_empty());
    }

    #[tokio::test]
    async fn deleted_tunnel_server_preserves_tunneled_profile_transport() {
        let (vault, _) = test_vault(0).await;
        let dead_server_id = ServerId::generate();
        let profile_id = RemoteDesktopId::generate();
        let mut profile = rdp_record(profile_id, "localhost", vec![], 100, "dev-a");
        if let SyncPayload::RemoteDesktop(p) = &mut profile.payload {
            p.server_id = Some(dead_server_id);
            p.transport = RemoteDesktopTransport::SshTunnel {
                server_id: dead_server_id,
            };
        }
        let local = SyncSnapshot {
            records: vec![profile],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Server,
                entity_id: dead_server_id.as_canonical_string(),
                deleted_at_ms: 200,
                device_id: "dev-b".into(),
            }],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &SyncSnapshot::default(), &vault, 1_000).unwrap();
        let merged = outcome
            .merged_records
            .iter()
            .find(|rec| rec.payload.entity_id() == profile_id.as_canonical_string())
            .expect("tunneled profile survives its tunnel server deletion");
        match &merged.payload {
            SyncPayload::RemoteDesktop(p) => {
                assert_eq!(p.server_id, None, "optional server link detaches");
                assert_eq!(
                    p.transport,
                    RemoteDesktopTransport::SshTunnel {
                        server_id: dead_server_id
                    },
                    "transport must not silently become direct TCP"
                );
            }
            other => panic!("expected remote desktop, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn expired_unpublished_local_tombstone_deleting_remote_record_requires_rebootstrap() {
        let (vault, _) = test_vault(0).await;
        let folder_id = FolderId::generate();
        let now_ms = 200 * 24 * 60 * 60 * 1000i64;
        let cutoff = now_ms - TOMBSTONE_RETENTION_MS;
        let local = SyncSnapshot {
            records: vec![],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Folder,
                entity_id: folder_id.as_canonical_string(),
                deleted_at_ms: cutoff - 1_000,
                device_id: "dev-a".into(),
            }],
            state: Some(SyncState {
                vault_id: vault.vault_id,
                last_sync_at_ms: Some(now_ms - 1_000),
                tombstone_horizon_ms: 0,
            }),
        };
        let remote = SyncSnapshot {
            records: vec![folder_record(folder_id, "Live", cutoff - 2_000, "dev-b")],
            tombstones: vec![],
            state: None,
        };
        assert!(matches!(
            merge_snapshots(&local, &remote, &vault, now_ms),
            Err(DomainError::SyncRebootstrapRequired { .. })
        ));

        // The same tombstone present on the remote prunes normally instead.
        let remote = SyncSnapshot {
            records: vec![folder_record(folder_id, "Live", cutoff - 2_000, "dev-b")],
            tombstones: vec![local.tombstones[0].clone()],
            state: None,
        };
        let outcome = merge_snapshots(&local, &remote, &vault, now_ms).unwrap();
        assert_eq!(outcome.pruned_tombstones.len(), 1);
    }

    #[tokio::test]
    async fn missing_tunnel_server_without_tombstone_is_neither_deferred_nor_removed() {
        let (vault, _) = test_vault(0).await;
        let dead_server_id = ServerId::generate();
        let profile_id = RemoteDesktopId::generate();
        let mut profile = rdp_record(profile_id, "localhost", vec![], 100, "dev-a");
        if let SyncPayload::RemoteDesktop(p) = &mut profile.payload {
            p.server_id = None;
            p.transport = RemoteDesktopTransport::SshTunnel {
                server_id: dead_server_id,
            };
        }
        let local = SyncSnapshot {
            records: vec![profile.clone()],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &SyncSnapshot::default(), &vault, 1_000).unwrap();
        assert!(
            outcome
                .merged_records
                .iter()
                .any(|rec| rec.payload.entity_id() == profile_id.as_canonical_string())
        );
        // Not deferred: the profile is published as-is (already present locally,
        // so it needs no local upsert) instead of being withheld from the cycle.
        assert!(outcome.remote_puts.iter().any(|action| matches!(
            action,
            RemotePutAction::Record(rec) if rec.payload.entity_id() == profile_id.as_canonical_string()
        )));

        let remote = SyncSnapshot {
            records: vec![profile],
            ..Default::default()
        };
        let outcome = rebootstrap_snapshot(&[], &[], &remote, &vault, 1_000).unwrap();
        assert!(
            outcome
                .local_upserts
                .iter()
                .any(|rec| rec.payload.entity_id() == profile_id.as_canonical_string()),
            "rebootstrap keeps the profile until a tombstone confirms the tunnel server is gone"
        );
    }

    #[tokio::test]
    async fn rebootstrap_preserves_unpublished_local_deletion_of_remote_record() {
        let (vault, _) = test_vault(0).await;
        let folder_id = FolderId::generate();
        let remote = SyncSnapshot {
            records: vec![folder_record(folder_id, "Live", 100, "dev-b")],
            tombstones: vec![],
            state: None,
        };
        let local_tombstones = vec![SyncTombstone {
            entity_kind: SyncEntityKind::Folder,
            entity_id: folder_id.as_canonical_string(),
            deleted_at_ms: 200,
            device_id: "dev-a".into(),
        }];
        let outcome = rebootstrap_snapshot(&[], &local_tombstones, &remote, &vault, 5_000).unwrap();
        assert!(
            !outcome
                .local_upserts
                .iter()
                .any(|rec| rec.payload.entity_id() == folder_id.as_canonical_string()),
            "the remotely live record must not be resurrected locally"
        );
        assert_eq!(outcome.surviving_tombstones.len(), 1);
        assert_eq!(
            outcome.surviving_tombstones[0].entity_kind,
            SyncEntityKind::Folder
        );
        assert_eq!(outcome.surviving_tombstones[0].deleted_at_ms, 5_000);
        assert_eq!(outcome.surviving_tombstones[0].device_id, "dev-a");
    }

    #[tokio::test]
    async fn rebootstrap_obsolete_remote_tombstone_does_not_suppress_local_deletion() {
        let (vault, _) = test_vault(0).await;
        let folder_id = FolderId::generate();
        let remote = SyncSnapshot {
            records: vec![folder_record(folder_id, "Live", 300, "dev-b")],
            tombstones: vec![SyncTombstone {
                entity_kind: SyncEntityKind::Folder,
                entity_id: folder_id.as_canonical_string(),
                deleted_at_ms: 100,
                device_id: "dev-c".into(),
            }],
            state: None,
        };
        let local_tombstones = vec![SyncTombstone {
            entity_kind: SyncEntityKind::Folder,
            entity_id: folder_id.as_canonical_string(),
            deleted_at_ms: 400,
            device_id: "dev-a".into(),
        }];
        let outcome = rebootstrap_snapshot(&[], &local_tombstones, &remote, &vault, 5_000).unwrap();
        assert!(
            !outcome
                .local_upserts
                .iter()
                .any(|rec| rec.payload.entity_id() == folder_id.as_canonical_string())
        );
        assert!(
            outcome
                .surviving_tombstones
                .iter()
                .any(|t| t.entity_id == folder_id.as_canonical_string()
                    && t.deleted_at_ms == 5_000),
            "the newer unpublished local deletion must be preserved: {:?}",
            outcome.surviving_tombstones
        );
    }

    #[tokio::test]
    async fn newer_secret_bundle_is_not_cleaned_up_against_older_owner() {
        let (vault, _) = test_vault(0).await;
        let owner_id = RemoteDesktopId::generate();
        let new_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        let mut profile = rdp_record(owner_id, "host", vec![], 100, "dev-a");
        if let SyncPayload::RemoteDesktop(p) = &mut profile.payload {
            p.secret_ref = Some(SecretKeyRef::generate(SecretKind::RemoteDesktopPassword));
        }
        let bundle = SyncRecord {
            payload: SyncPayload::SecretBundle {
                id: owner_id.as_uuid(),
                entries: BTreeMap::from([(new_ref.clone(), SecretString::new("replacement"))]),
            },
            updated_at_ms: 200,
            device_id: "dev-a".into(),
        };
        let local = SyncSnapshot {
            records: vec![profile],
            ..Default::default()
        };
        let remote = SyncSnapshot {
            records: vec![bundle],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &remote, &vault, 1_000).unwrap();
        assert!(
            outcome.merged_records.iter().any(|rec| matches!(
                &rec.payload,
                SyncPayload::SecretBundle { entries, .. } if entries.contains_key(&new_ref)
            )),
            "a newer replacement bundle must survive cleanup against the older owner"
        );
        assert!(
            !outcome
                .surviving_tombstones
                .iter()
                .any(|t| t.entity_kind == SyncEntityKind::SecretBundle)
        );
    }

    #[tokio::test]
    async fn old_agent_server_without_secret_never_advances_tombstone_horizon() {
        use domain::model::{AuthMethod, ServerProfile, TransportKind};

        let (vault, _) = test_vault(0).await;
        let updated_at_ms = 1_000_000;
        let now_ms = updated_at_ms + TOMBSTONE_RETENTION_MS + 86_400_000;
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "agent-host".into(),
            host: "localhost".into(),
            port: 22,
            username: Some("alice".into()),
            identity_id: None,
            auth_method: Some(AuthMethod::SshAgent),
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: Default::default(),
            created_at_ms: 1,
            updated_at_ms,
        };
        let local = SyncSnapshot {
            records: vec![SyncRecord {
                payload: SyncPayload::Server(server),
                updated_at_ms,
                device_id: "dev-a".into(),
            }],
            ..Default::default()
        };
        let outcome = merge_snapshots(&local, &SyncSnapshot::default(), &vault, now_ms).unwrap();
        assert!(outcome.pruned_tombstones.is_empty());
        assert_eq!(outcome.next_tombstone_horizon_ms, 0);
        assert_eq!(outcome.prune_cutoff_ms, None);
    }
}

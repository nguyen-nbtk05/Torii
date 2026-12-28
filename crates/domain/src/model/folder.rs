//! Folder tree model for organizing server profiles.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::error::DomainError;
use crate::model::ids::FolderId;

/// Logical folder used to group server profiles in the sidebar tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    pub id: FolderId,
    pub name: String,
    pub parent_id: Option<FolderId>,
    pub sort_order: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl Folder {
    /// Validate folder invariants before persisting.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.name.trim().is_empty() {
            return Err(DomainError::Validation(
                "folder name must not be empty".into(),
            ));
        }
        if self.parent_id == Some(self.id) {
            return Err(DomainError::Validation(
                "folder cannot be its own parent".into(),
            ));
        }
        Ok(())
    }
}

/// Normalize a complete folder graph by detaching missing parents and the smallest ID in
/// each cycle. The result is independent of arrival order or database row order.
pub fn normalize_folder_parents(parents: &mut BTreeMap<FolderId, Option<FolderId>>) {
    let ids: BTreeSet<_> = parents.keys().copied().collect();
    for parent in parents.values_mut() {
        if parent.is_some_and(|id| !ids.contains(&id)) {
            *parent = None;
        }
    }
    let mut processed = BTreeSet::new();
    for id in ids {
        let mut path = Vec::new();
        let mut positions = BTreeMap::new();
        let mut current = Some(id);
        while let Some(next) = current {
            if processed.contains(&next) {
                break;
            }
            if let Some(&start) = positions.get(&next) {
                if let Some(cycle_root) = path[start..].iter().min().copied() {
                    parents.insert(cycle_root, None);
                }
                break;
            }
            positions.insert(next, path.len());
            path.push(next);
            current = parents.get(&next).copied().flatten();
        }
        processed.extend(path);
    }
}

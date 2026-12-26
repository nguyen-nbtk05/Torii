//! Folder tree model for organizing server profiles.

use serde::{Deserialize, Serialize};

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

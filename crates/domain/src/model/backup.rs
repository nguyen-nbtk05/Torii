//! Options and results for encrypted configuration backup and restore.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupRestoreMode {
    Merge,
    Replace,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupExportOptions {
    pub include_secrets: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupSummary {
    pub folders: usize,
    pub identities: usize,
    pub servers: usize,
    pub host_keys: usize,
    pub snippets: usize,
    pub port_forwards: usize,
    pub remote_desktops: usize,
    pub includes_settings: bool,
    pub secrets: usize,
    pub warnings: Vec<String>,
}

//! Platform-independent remote paths, file metadata and transfer state.

use std::fmt;
use std::str::FromStr;

use crate::model::TransferId;
use crate::{DomainError, DomainResult};

/// A lexically normalized POSIX remote path, independent of the local OS.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemotePath(String);

impl RemotePath {
    /// Return the POSIX root path (`/`).
    pub fn root() -> Self {
        Self("/".into())
    }

    pub fn new(path: impl AsRef<str>) -> DomainResult<Self> {
        let path = path.as_ref();
        if path.is_empty() || path.contains('\0') {
            return Err(DomainError::Validation(
                "empty or NUL-containing remote path".into(),
            ));
        }
        let absolute = path.starts_with('/');
        let mut components = Vec::new();
        for component in path.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    if components.pop().is_none() {
                        return Err(DomainError::PathTraversalRejected(path.into()));
                    }
                }
                component => components.push(component),
            }
        }
        let joined = components.join("/");
        let normalized = if absolute {
            format!("/{joined}")
        } else if joined.is_empty() {
            ".".into()
        } else {
            joined
        };
        Ok(Self(normalized))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_absolute(&self) -> bool {
        self.0.starts_with('/')
    }

    pub fn file_name(&self) -> Option<&str> {
        if matches!(self.as_str(), "/" | ".") {
            return None;
        }
        self.0.rsplit('/').next()
    }

    pub fn parent(&self) -> Option<Self> {
        self.file_name()?;
        match self.0.rsplit_once('/') {
            Some(("", _)) => Some(Self("/".into())),
            Some((parent, _)) => Some(Self(parent.into())),
            None => Some(Self(".".into())),
        }
    }

    /// Join a single server-provided entry name without allowing path separators.
    pub fn join(&self, name: &str) -> DomainResult<Self> {
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            return Err(DomainError::PathTraversalRejected(name.into()));
        }
        Self::new(format!("{}/{name}", self.0))
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for RemotePath {
    type Err = DomainError;

    fn from_str(value: &str) -> DomainResult<Self> {
        Self::new(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteEntryKind {
    File,
    Directory,
    Symlink { target: Option<String> },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFileMetadata {
    pub size: u64,
    pub mtime_secs: Option<u64>,
    pub posix_mode: Option<u32>,
    pub is_symlink: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub path: RemotePath,
    pub kind: RemoteEntryKind,
    pub metadata: RemoteFileMetadata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Download,
    Upload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferProgress {
    pub id: TransferId,
    pub direction: TransferDirection,
    pub bytes_transferred: u64,
    pub total_bytes: Option<u64>,
    pub files_completed: u64,
    pub symlinks_skipped: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransferSummary {
    pub files_completed: u64,
    pub bytes_transferred: u64,
    pub symlinks_skipped: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_posix_paths_without_local_os_rules() {
        for (input, expected) in [
            ("///home//user/./files/../", "/home/user"),
            ("./a//b/../c", "a/c"),
            ("/", "/"),
            ("a/..", "."),
            ("/thư mục/đọc.txt", "/thư mục/đọc.txt"),
            ("./", "."),
        ] {
            assert_eq!(RemotePath::new(input).unwrap().as_str(), expected);
        }
        for input in ["", "a\0b", "../secret", "/../secret", "a/../../b"] {
            assert!(RemotePath::new(input).is_err(), "accepted {input}");
        }
    }

    #[test]
    fn joins_single_components_and_handles_root_parent() {
        let root = RemotePath::new("/").unwrap();
        let home = root.join("home").unwrap();
        assert_eq!(home.as_str(), "/home");
        assert_eq!(home.parent(), Some(root.clone()));
        assert_eq!(root.parent(), None);
        assert_eq!(home.file_name(), Some("home"));
        let relative = RemotePath::new(".").unwrap();
        assert_eq!(relative.join("Việt.txt").unwrap().parent(), Some(relative));
        for name in ["", ".", "..", "../etc", "a/b", "a\\b", "a\0b"] {
            assert!(root.join(name).is_err(), "accepted {name}");
        }
    }
}

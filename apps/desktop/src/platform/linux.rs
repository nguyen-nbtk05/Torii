//! Linux and Unix desktop platform helpers.

use std::path::PathBuf;

/// Return the default OpenSSH `known_hosts` path under `$HOME/.ssh`.
pub fn known_hosts_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".ssh").join("known_hosts"))
}

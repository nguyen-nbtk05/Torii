//! Windows desktop platform helpers.

use std::path::PathBuf;

/// Return the default OpenSSH `known_hosts` path under `%USERPROFILE%\.ssh`.
pub fn known_hosts_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(|profile| PathBuf::from(profile).join(".ssh").join("known_hosts"))
}

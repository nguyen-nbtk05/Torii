//! Minimal OS-specific desktop helpers (data directory, `known_hosts`, browser launch).

#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod windows;

use std::path::PathBuf;

use directories::ProjectDirs;
use domain::traits::{BoxFuture, UrlLauncher};
use domain::{DomainError, DomainResult};

/// Resolve Torii's per-user local data directory for SQLite persistence.
pub fn app_data_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("", "Torii", "Torii") {
        return dirs.data_local_dir().to_path_buf();
    }
    PathBuf::from(".torii-data")
}

/// Resolve the default SQLite database file path (`torii.db`).
pub fn database_path() -> PathBuf {
    app_data_dir().join("torii.db")
}

/// Resolve the user's default download directory without blocking filesystem inspection.
pub fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join("Downloads"))
        .unwrap_or_else(app_data_dir)
}

/// Return the platform user's `~/.ssh/known_hosts` path if detectable.
pub fn default_known_hosts_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        windows::known_hosts_path()
    }
    #[cfg(not(windows))]
    {
        linux::known_hosts_path()
    }
}

/// Register with the OS installer restart mechanism when supported (Windows Restart Manager).
pub fn register_restart_for_updates() {
    #[cfg(windows)]
    if let Err(hr) = windows::register_restart_for_updates() {
        tracing::warn!(
            hresult = hr,
            "failed to register with Windows Restart Manager for silent upgrades"
        );
    }
}

/// Browser launcher opening Cloudflare Access SSO URLs in the OS default browser.
#[derive(Debug, Default, Clone)]
pub struct OsUrlLauncher;

impl UrlLauncher for OsUrlLauncher {
    fn open_url<'a>(&'a self, url: &'a str) -> BoxFuture<'a, DomainResult<()>> {
        let owned = url.to_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                open::that_detached(&owned).map_err(|err| {
                    DomainError::CloudflareAuthFailed(format!(
                        "failed to open default browser: {err}"
                    ))
                })
            })
            .await
            .map_err(|err| {
                DomainError::CloudflareAuthFailed(format!("browser task failed: {err}"))
            })?
        })
    }
}

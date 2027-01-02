//! Windows desktop platform helpers.

use std::path::PathBuf;

/// Do not restart after an unhandled crash.
const RESTART_NO_CRASH: u32 = 1;
/// Do not restart after a hang.
const RESTART_NO_HANG: u32 = 2;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn RegisterApplicationRestart(pwz_commandline: *const u16, dw_flags: u32) -> i32;
}

/// Return the default OpenSSH `known_hosts` path under `%USERPROFILE%\.ssh`.
pub fn known_hosts_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(|profile| PathBuf::from(profile).join(".ssh").join("known_hosts"))
}

/// Register the process with Windows Restart Manager so silent Inno Setup upgrades
/// (`/SILENT /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS`) can close and reopen Torii.
pub fn register_restart_for_updates() -> Result<(), i32> {
    // SAFETY: Passing a null command-line pointer with restart flags is explicitly
    // supported by Win32 `RegisterApplicationRestart` to restart with no extra args.
    let hr =
        unsafe { RegisterApplicationRestart(std::ptr::null(), RESTART_NO_CRASH | RESTART_NO_HANG) };
    if hr >= 0 { Ok(()) } else { Err(hr) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_restart_manager_registration_succeeds() {
        assert_eq!(register_restart_for_updates(), Ok(()));
    }
}

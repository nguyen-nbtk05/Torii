//! Cross-platform local PTY interface (Windows ConPTY and Unix PTY).

pub mod discovery;
pub mod session;

pub use discovery::{
    ShellDiscovery, default_pty_env, discover_local_shells, discover_local_shells_detailed,
    local_pty_config_from_profile,
};
pub use session::{
    LocalPtyControl, LocalPtyReader, LocalPtyRegistry, LocalPtySession, LocalPtyWriter,
    local_pty_resize, spawn_local_pty,
};

//! Terminal emulation state, cross-platform local PTY abstraction,
//! color themes, keybindings, and clipboard/paste policy.

use domain as _;

pub mod config;
pub mod emulator;
pub mod pty;

//! Reusable internal desktop UI components (sidebar, host-key prompt, paste guard modal).

use std::rc::Rc;

use gpui_kit::{App, Window};

pub mod confirm_dialog;
pub mod host_key_dialog;
pub mod paste_confirm_dialog;
pub mod sidebar;
pub mod tls_verify_dialog;

/// Shared zero-argument UI action callback passed to stateless view renderers.
pub type ActionCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Shared typed UI action callback passed to stateless view renderers.
pub type ValueCallback<T> = Rc<dyn Fn(T, &mut Window, &mut App) + 'static>;

pub use confirm_dialog::{ConfirmDialogProps, render_confirm_dialog};
pub use host_key_dialog::render_host_key_dialog;
pub use paste_confirm_dialog::render_paste_confirm_dialog;
pub use sidebar::{SidebarProps, render_sidebar};
pub use tls_verify_dialog::render_tls_verify_dialog;

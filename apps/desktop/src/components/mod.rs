//! Reusable internal desktop UI components (sidebar, host-key prompt, paste guard modal).

use std::rc::Rc;

use gpui_kit::{App, Window};

pub mod command_palette;
pub mod confirm_dialog;
pub mod host_key_dialog;
pub mod password_prompt_dialog;
pub mod paste_confirm_dialog;
pub mod privacy;
pub mod sidebar;
pub mod tls_verify_dialog;
pub mod ui;

/// Shared zero-argument UI action callback passed to stateless view renderers.
pub type ActionCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Shared typed UI action callback passed to stateless view renderers.
pub type ValueCallback<T> = Rc<dyn Fn(T, &mut Window, &mut App) + 'static>;

pub use command_palette::{
    CommandPaletteProps, PaletteAction, PaletteMode, build_palette_entries,
    palette_scroll_child_index, render_command_palette, resolve_palette_enter_action,
    wrap_selection,
};
pub use confirm_dialog::{ConfirmDialogProps, render_confirm_dialog};
pub use host_key_dialog::render_host_key_dialog;
pub use password_prompt_dialog::render_ssh_password_dialog;
pub use paste_confirm_dialog::render_paste_confirm_dialog;
pub use privacy::{PrivacyRedactionLevel, render_redaction_banner};
pub use sidebar::{
    LibraryCounts, SidebarProps, ordered_sidebar_workspace_ids, render_closed_tab_undo,
    render_sidebar,
};
pub use tls_verify_dialog::render_tls_verify_dialog;

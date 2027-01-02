//! Pure desktop application state, tab lifecycle, and dialog state definitions.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use domain::SecretString;
use domain::model::{
    AppSettings, BackupRestoreMode, BackupSummary, Folder, HostKeyDecision, HostKeyPrompt,
    HostKeyRecord, Identity, KnownHostsImportSummary, LocalShellProfile, MonitorSample,
    PortForwardRule, RemoteDesktopId, RemoteDesktopProfile, ServerId, ServerProfile, Snippet,
    SyncReport, TlsCertificateInfo, TlsTrustDecision,
};
use terminal::{SearchMatch, TerminalEngine};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::vault_store::VaultUiStatus;
use super::workspace::{PaneId, PaneTool, WorkspaceLayout};
use crate::components::command_palette::PaletteMode;
use crate::components::privacy::PrivacyRedactionLevel;
use crate::views::servers::{ServersProtocolFilter, ServersViewMode};
use crate::views::settings::SettingsCategory;

/// Maximum number of recently closed workspaces retained for one-click undo reopen.
pub const MAX_CLOSED_TAB_UNDO: usize = 10;

/// Maximum number of recent Quick Connect commands retained in the Home hero chip bar.
pub const MAX_RECENT_QUICK_CONNECTS: usize = 6;

/// Hold duration before revealing `Ctrl+1..9` session shortcut badges in the Sidebar so quick
/// `Ctrl+C` / `Ctrl+V` / `Ctrl+L` chord presses never flash shortcut chrome.
pub const CTRL_HINT_DELAY_MS: u64 = 350;

/// Metadata for a closed workspace eligible for one-click undo reopen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedWorkspaceEntry {
    pub id: u64,
    pub title: String,
    pub target: WorkspaceTabTarget,
}

/// Active top-level navigation page in the left sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NavSection {
    #[default]
    Home,
    Servers,
    Identities,
    Workspace,
    PortForwards,
    Snippets,
    RemoteDesktop,
    Settings,
}

/// Live connection state displayed on terminal tab indicators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabStatus {
    Connecting,
    Connected,
    Disconnected,
    Error(String),
}

/// Command sent from the GPUI terminal view to the background SSH channel task.
#[derive(Debug, Clone)]
pub enum TerminalInputCommand {
    Bytes(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close,
}

/// Tab-bar header entry representing an open remote or local workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceTabEntry {
    pub id: u64,
    pub target: WorkspaceTabTarget,
    pub title: String,
    pub status: TabStatus,
}

/// Target of a workspace tab: a remote SSH server, a standalone remote desktop, or a local shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTabTarget {
    Remote {
        server_id: ServerId,
        is_ephemeral: bool,
    },
    Local {
        profile: LocalShellProfile,
    },
    RemoteDesktop {
        profile_id: RemoteDesktopId,
    },
}

impl WorkspaceTabTarget {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local { .. })
    }

    pub fn is_ephemeral(&self) -> bool {
        matches!(
            self,
            Self::Remote {
                is_ephemeral: true,
                ..
            }
        )
    }

    pub fn remote_server_id(&self) -> Option<ServerId> {
        match self {
            Self::Remote { server_id, .. } => Some(*server_id),
            Self::Local { .. } | Self::RemoteDesktop { .. } => None,
        }
    }

    pub fn remote_desktop_profile_id(&self) -> Option<RemoteDesktopId> {
        match self {
            Self::RemoteDesktop { profile_id } => Some(*profile_id),
            Self::Remote { .. } | Self::Local { .. } => None,
        }
    }
}

/// State owned by one open SSH or local terminal tab in the workspace.
pub struct TerminalTab {
    pub id: u64,
    pub workspace_id: u64,
    pub target: WorkspaceTabTarget,
    pub title: String,
    pub status: TabStatus,
    pub engine: Arc<Mutex<TerminalEngine>>,
    pub input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
    pub cancel: CancellationToken,
    pub search_open: bool,
    pub search_matches: Vec<SearchMatch>,
    pub search_index: usize,
}

/// Pending blocking modal asking for SSH credentials after Quick Connect SSH agent fallback.
#[derive(Debug, Clone)]
pub struct PendingSshPasswordDialog {
    pub prompt_id: u64,
    pub tab_id: u64,
    pub profile: ServerProfile,
    pub error_message: Option<String>,
}

/// Pending host-key prompt waiting for explicit user approval.
pub struct PendingHostKeyDialog {
    pub prompt: HostKeyPrompt,
    pub responder: Option<oneshot::Sender<HostKeyDecision>>,
}

/// Pending RDP TLS certificate TOFU prompt waiting for user verification.
pub struct PendingTlsVerifyDialog {
    pub id: u64,
    pub prompt: TlsCertificateInfo,
    pub responder: Option<oneshot::Sender<TlsTrustDecision>>,
}

/// Pending RDPDR root-directory sharing confirmation modal before opening an RDP session,
/// pinned to the approved canonicalized profile revision.
#[derive(Debug, Clone)]
pub struct PendingRootShareDialog {
    pub workspace_id: u64,
    pub pane_id: PaneId,
    pub approved_profile: RemoteDesktopProfile,
    pub paths: Vec<String>,
}

/// Pending destructive confirmation modal before Replace backup restore overwrites SQLite.
pub struct PendingReplaceBackupDialog {
    pub path: String,
    pub passphrase: SecretString,
}

/// Pending confirmation modal before stale-device E2EE sync rebootstrap runs.
#[derive(Debug, Clone, Copy)]
pub struct PendingRebootstrapSyncDialog {
    pub stale_history: Option<(i64, i64)>,
}

/// UI state for encrypted `.torii-backup` export/restore workflows.
#[derive(Debug, Clone)]
pub struct BackupUiState {
    pub in_progress: bool,
    pub mode: BackupRestoreMode,
    pub include_secrets: bool,
    pub last_summary: Option<BackupSummary>,
    pub last_is_restore: bool,
    pub last_error: Option<String>,
}

impl Default for BackupUiState {
    fn default() -> Self {
        Self {
            in_progress: false,
            mode: BackupRestoreMode::Merge,
            include_secrets: true,
            last_summary: None,
            last_is_restore: false,
            last_error: None,
        }
    }
}

/// UI state for E2EE sync configuration and latest sync execution results.
#[derive(Debug, Clone, Default)]
pub struct SyncUiState {
    pub in_progress: bool,
    pub testing: bool,
    pub last_report: Option<SyncReport>,
    pub last_error: Option<String>,
}

/// Pending confirmation modal before deleting an identity referenced by saved servers.
#[derive(Debug, Clone)]
pub struct PendingDeleteIdentityDialog {
    pub identity_id: domain::model::IdentityId,
    pub identity_name: String,
    pub affected_servers: Vec<String>,
}

/// Pending multi-line paste confirmation modal.
#[derive(Debug, Clone)]
pub struct PendingPasteDialog {
    pub tab_id: u64,
    pub target_title: String,
    pub is_local_target: bool,
    pub text: String,
    pub line_count: usize,
    pub preview: String,
    pub contains_control_chars: bool,
    pub has_trailing_newline: bool,
    pub execute_on_confirm: bool,
}

/// Filter applied to the server list on the Servers view.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FolderFilter {
    #[default]
    All,
    Ungrouped,
    Folder(domain::model::FolderId),
}

/// Visual severity tone of a floating bottom-right status toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Success,
    Warning,
    Error,
    Info,
}

impl ToastTone {
    /// Auto-dismiss duration in milliseconds matched to severity.
    pub const fn auto_dismiss_ms(self) -> u64 {
        match self {
            Self::Success | Self::Info => 3_500,
            Self::Warning => 5_000,
            Self::Error => 6_000,
        }
    }
}

/// Active bottom-right floating status toast notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusToast {
    pub id: u64,
    pub tone: ToastTone,
    pub message: String,
}

/// Classify a localized English or Vietnamese toast message into a semantic severity tone
/// when the caller did not specify an explicit [`ToastTone`].
pub fn infer_toast_tone(message: &str) -> ToastTone {
    let lower = message.to_lowercase();
    const ERROR_MARKERS: [&str; 17] = [
        "failed",
        "error",
        "invalid",
        "denied",
        "rejected",
        "refused",
        "timeout",
        "timed out",
        "mismatch",
        "corrupt",
        "lỗi",
        "thất bại",
        "không hợp lệ",
        "từ chối",
        "hết thời gian",
        "không thể",
        "sai mật khẩu",
    ];
    if ERROR_MARKERS.iter().any(|needle| lower.contains(needle)) {
        return ToastTone::Error;
    }

    const WARNING_MARKERS: [&str; 17] = [
        "keyring",
        "unavailable",
        "fallback",
        "requires",
        "missing",
        "no active",
        "stale",
        "cannot",
        "must ",
        "required",
        "chưa mở khóa",
        "không khả dụng",
        "bắt buộc",
        "không có phiên",
        "cần ",
        "đang khóa",
        "bị khóa",
    ];
    if WARNING_MARKERS.iter().any(|needle| lower.contains(needle))
        || (!lower.contains("unlocked") && (lower.contains("locked") || lower.contains("unlock")))
    {
        return ToastTone::Warning;
    }

    const SUCCESS_MARKERS: [&str; 18] = [
        "saved",
        "succeeded",
        "exported",
        "restored",
        "unlocked",
        "created",
        "deleted",
        "synced",
        "up to date",
        "updated",
        "connected",
        "đã lưu",
        "thành công",
        "đã mở khóa",
        "đã tạo",
        "đã xóa",
        "đã đồng bộ",
        "hoàn tất",
    ];
    if SUCCESS_MARKERS.iter().any(|needle| lower.contains(needle)) {
        return ToastTone::Success;
    }

    ToastTone::Info
}

/// Global UI-facing state reduced exclusively on the GPUI main thread.
#[derive(Default)]
pub struct AppState {
    pub active_section: NavSection,
    pub last_library_section: NavSection,
    pub sidebar_collapsed: bool,
    pub sidebar_width_override: Option<f32>,
    pub sidebar_resizing: bool,
    pub sidebar_resize_grab_offset_px: f32,
    pub always_show_session_tabs: bool,
    pub home_servers_collapsed: bool,
    pub terminal_snippets_open: bool,
    pub split_overlay_pane: Option<(u64, PaneId)>,
    pub open_terminals_menu_open: bool,
    pub ctrl_held: bool,
    pub ctrl_hint_generation: u64,
    pub hovered_server_id: Option<ServerId>,
    pub privacy_redaction: PrivacyRedactionLevel,
    pub palette_mode: Option<PaletteMode>,
    pub palette_selected: usize,
    pub closed_tabs_undo: VecDeque<ClosedWorkspaceEntry>,
    pub next_closed_tab_id: u64,
    pub undo_banner_visible: bool,
    pub recent_quick_connects: VecDeque<String>,
    pub latest_monitor_samples: HashMap<ServerId, MonitorSample>,
    pub settings: AppSettings,
    pub folders: Vec<Folder>,
    pub servers: Vec<ServerProfile>,
    pub identities: Vec<Identity>,
    pub host_keys: Vec<HostKeyRecord>,
    pub remote_desktops: Vec<RemoteDesktopProfile>,
    pub snippets: Vec<Snippet>,
    pub port_forwards: Vec<PortForwardRule>,
    pub workspace_tabs: Vec<WorkspaceTabEntry>,
    pub tabs: Vec<TerminalTab>,
    pub active_tab_id: Option<u64>,
    pub workspace_layouts: HashMap<u64, WorkspaceLayout>,
    pub next_tab_id: u64,
    pub db_recovery_path: Option<String>,
    pub keyring_unavailable_notice: bool,
    pub vault_status: VaultUiStatus,
    pub local_vault_initialized: bool,
    pub local_vault_unlocked: bool,
    pub backup_ui: BackupUiState,
    pub sync_ui: SyncUiState,
    pub toast_message: Option<String>,
    pub toast_tone: Option<ToastTone>,
    pub toast_seq: u64,
    pub last_import_summary: Option<KnownHostsImportSummary>,
    pub pending_host_keys: VecDeque<PendingHostKeyDialog>,
    pub pending_ssh_passwords: VecDeque<PendingSshPasswordDialog>,
    pub pending_tls_verify: VecDeque<PendingTlsVerifyDialog>,
    pub pending_root_shares: VecDeque<PendingRootShareDialog>,
    pub pending_replace_backup: Option<PendingReplaceBackupDialog>,
    pub pending_rebootstrap_sync: Option<PendingRebootstrapSyncDialog>,
    pub pending_delete_identity: Option<PendingDeleteIdentityDialog>,
    pub pending_pastes: VecDeque<PendingPasteDialog>,
    pub next_dialog_id: u64,
    pub folder_filter: FolderFilter,
    pub servers_protocol_filter: ServersProtocolFilter,
    pub servers_view_mode: ServersViewMode,
    pub settings_category: SettingsCategory,
    pub settings_history: Vec<SettingsCategory>,
    pub settings_history_index: usize,
    pub settings_animate_detail: bool,
    pub settings_preview_visible: bool,
    pub server_editor_open: bool,
    pub folder_modal_open: bool,
    pub identity_editor_open: bool,
    pub remote_desktop_editor_open: bool,
    pub editing_server_id: Option<ServerId>,
    pub editing_remote_desktop_id: Option<RemoteDesktopId>,
    pub renaming_folder_id: Option<domain::model::FolderId>,
    pub clear_server_form: bool,
    pub clear_identity_form: bool,
    pub clear_folder_form: bool,
    pub clear_remote_desktop_form: bool,
    pub pending_connect_server_id: Option<ServerId>,
    pub pending_connect_remote_desktop_id: Option<RemoteDesktopId>,
    pub pending_focus_terminal: bool,
    pub sync_refresh_form: bool,
    pub settings_refresh_form: bool,
}

impl AppState {
    /// Switch the visible detail page without closing or tearing down any active workspace sessions.
    pub fn navigate_to(&mut self, section: NavSection) {
        let changed = self.active_section != section;
        self.active_section = section;
        if changed {
            self.hovered_server_id = None;
        }
        if changed && section == NavSection::Settings {
            // Entering Settings from another section animates the outer page once; suppress the
            // nested detail reveal to prevent `p²` alpha attenuation.
            self.settings_animate_detail = false;
        }
        if section != NavSection::Workspace {
            self.last_library_section = section;
            self.split_overlay_pane = None;
        }
    }

    /// Return true when a blocking security or destructive confirmation modal (without text inputs) is active.
    pub fn has_blocking_modal(&self) -> bool {
        !self.pending_host_keys.is_empty()
            || !self.pending_tls_verify.is_empty()
            || !self.pending_root_shares.is_empty()
            || self.pending_replace_backup.is_some()
            || self.pending_rebootstrap_sync.is_some()
            || self.pending_delete_identity.is_some()
            || !self.pending_pastes.is_empty()
    }

    /// Active expanded Main Sidebar width in pixels, clamped to `[SIDEBAR_MIN_PX, SIDEBAR_MAX_PX]`.
    pub fn sidebar_width_px(&self) -> f32 {
        self.sidebar_width_override
            .unwrap_or(crate::theme::SIDEBAR_DEFAULT_PX)
            .clamp(crate::theme::SIDEBAR_MIN_PX, crate::theme::SIDEBAR_MAX_PX)
    }

    /// Update the user-resized Main Sidebar width, clamping within safe layout bounds.
    pub fn set_sidebar_width_px(&mut self, width_px: f32) {
        self.sidebar_width_override =
            Some(width_px.clamp(crate::theme::SIDEBAR_MIN_PX, crate::theme::SIDEBAR_MAX_PX));
    }

    /// Reset the Main Sidebar width back to its default (`SIDEBAR_DEFAULT_PX`).
    pub fn reset_sidebar_width(&mut self) {
        self.sidebar_width_override = None;
    }

    /// Record a bottom-right status toast with explicit severity tone, advancing the
    /// monotonic sequence counter so repeated identical messages restart auto-dismiss.
    pub fn set_toast(&mut self, tone: ToastTone, message: String) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.toast_tone = Some(tone);
        self.toast_message = Some(message);
    }

    /// Clear any active floating status toast.
    pub fn clear_toast(&mut self) {
        self.toast_message = None;
        self.toast_tone = None;
    }

    /// Allocate a monotonically increasing tab identifier.
    pub fn allocate_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id.saturating_add(1);
        self.next_tab_id = id;
        id
    }

    /// Queue (or replace) a Quick Connect password prompt for `tab_id` with a fresh `prompt_id`.
    ///
    /// Keeping a monotonic `prompt_id` lets the UI track which front dialog owns the shared
    /// username/password inputs without resetting them when a different tab queues behind it.
    pub fn queue_ssh_password_prompt(
        &mut self,
        tab_id: u64,
        profile: ServerProfile,
        error_message: Option<String>,
    ) -> u64 {
        self.next_dialog_id = self.next_dialog_id.saturating_add(1);
        let prompt_id = self.next_dialog_id;
        self.pending_ssh_passwords
            .retain(|item| item.tab_id != tab_id);
        self.pending_ssh_passwords
            .push_back(PendingSshPasswordDialog {
                prompt_id,
                tab_id,
                profile,
                error_message,
            });
        prompt_id
    }

    #[cfg(test)]
    pub fn has_local_tab(&self) -> bool {
        self.workspace_tabs.iter().any(|tab| tab.target.is_local())
    }

    /// Add a new terminal tab and focus it inside the workspace view.
    pub fn open_tab(&mut self, tab: TerminalTab) {
        let workspace_id = tab.workspace_id;
        if tab.id == workspace_id {
            self.workspace_layouts.insert(
                workspace_id,
                WorkspaceLayout::new_with_kind(tab.id, tab.target.is_local()),
            );
            self.workspace_tabs.push(WorkspaceTabEntry {
                id: workspace_id,
                target: tab.target.clone(),
                title: tab.title.clone(),
                status: tab.status.clone(),
            });
            self.active_tab_id = Some(workspace_id);
            self.active_section = NavSection::Workspace;
        }
        self.tabs.push(tab);
    }

    pub fn attach_terminal(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        terminal_id: u64,
    ) -> bool {
        let attached = self
            .workspace_layouts
            .get_mut(&workspace_id)
            .is_some_and(|layout| layout.attach_terminal(pane_id, terminal_id));
        if attached {
            self.sync_workspace_status(workspace_id);
        }
        attached
    }

    pub fn active_terminal_id(&self) -> Option<u64> {
        self.active_tab_id
            .and_then(|id| self.workspace_layouts.get(&id))
            .and_then(WorkspaceLayout::active_terminal)
    }

    #[allow(dead_code)]
    pub fn workspace_tab_count(&self) -> usize {
        self.workspace_tabs.len()
    }

    pub fn sync_workspace_status(&mut self, workspace_id: u64) {
        let active_terminal = self
            .workspace_layouts
            .get(&workspace_id)
            .and_then(WorkspaceLayout::active_terminal);
        let status = active_terminal
            .and_then(|id| self.tabs.iter().find(|tab| tab.id == id))
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|tab| tab.workspace_id == workspace_id)
            })
            .map(|tab| tab.status.clone())
            .unwrap_or(TabStatus::Connected);
        if let Some(workspace) = self
            .workspace_tabs
            .iter_mut()
            .find(|entry| entry.id == workspace_id)
        {
            workspace.status = status;
        }
    }

    /// Close a single terminal pane session without closing the enclosing workspace.
    pub fn close_terminal(&mut self, terminal_id: u64) -> Option<TerminalTab> {
        let index = self.tabs.iter().position(|tab| tab.id == terminal_id)?;
        let removed = self.tabs.remove(index);
        self.pending_pastes
            .retain(|paste| paste.tab_id != terminal_id);
        self.pending_ssh_passwords
            .retain(|prompt| prompt.tab_id != terminal_id);
        if removed.input_tx.send(TerminalInputCommand::Close).is_err() {
            tracing::debug!("terminal channel already closed");
        }
        removed.cancel.cancel();
        self.sync_workspace_status(removed.workspace_id);
        Some(removed)
    }

    /// Close an entire workspace tab without disconnecting sibling tabs on the same server pool.
    ///
    /// When closing the active tab, focus moves deterministically to:
    /// 1. Another open tab targeting the same remote server (closest neighbor first),
    /// 2. The next tab in the visible list (`index`),
    /// 3. The previous tab (`index - 1`),
    /// 4. Returning to [`Self::last_library_section`] when no workspace tabs remain.
    pub fn close_tab(&mut self, tab_id: u64) -> Option<WorkspaceTabEntry> {
        let index = self
            .workspace_tabs
            .iter()
            .position(|entry| entry.id == tab_id)?;
        let closing_active = self.active_tab_id == Some(tab_id);
        let closed_server_id = self.workspace_tabs[index].target.remote_server_id();
        let next_active_id = if closing_active {
            let same_server_next = closed_server_id.and_then(|sid| {
                self.workspace_tabs[index + 1..]
                    .iter()
                    .find(|entry| entry.target.remote_server_id() == Some(sid))
                    .or_else(|| {
                        self.workspace_tabs[..index]
                            .iter()
                            .rev()
                            .find(|entry| entry.target.remote_server_id() == Some(sid))
                    })
                    .map(|entry| entry.id)
            });
            same_server_next
                .or_else(|| self.workspace_tabs.get(index + 1).map(|entry| entry.id))
                .or_else(|| {
                    index
                        .checked_sub(1)
                        .and_then(|prev| self.workspace_tabs.get(prev).map(|entry| entry.id))
                })
        } else {
            self.active_tab_id
        };

        let removed = self.workspace_tabs.remove(index);
        self.workspace_layouts.remove(&tab_id);
        if self
            .split_overlay_pane
            .is_some_and(|(ws_id, _)| ws_id == tab_id)
        {
            self.split_overlay_pane = None;
        }
        let mut closed_terminal_ids = Vec::new();
        self.tabs.retain(|tab| {
            if tab.workspace_id == tab_id {
                closed_terminal_ids.push(tab.id);
                if tab.input_tx.send(TerminalInputCommand::Close).is_err() {
                    tracing::debug!("workspace terminal channel already closed");
                }
                tab.cancel.cancel();
                false
            } else {
                true
            }
        });
        if !closed_terminal_ids.is_empty() {
            self.pending_pastes
                .retain(|paste| !closed_terminal_ids.contains(&paste.tab_id));
            self.pending_ssh_passwords
                .retain(|prompt| !closed_terminal_ids.contains(&prompt.tab_id));
        }

        if closing_active {
            self.active_tab_id = next_active_id;
            if self.active_tab_id.is_none() && self.active_section == NavSection::Workspace {
                self.active_section = self.last_library_section;
            }
        }
        if !removed.target.is_ephemeral() {
            self.push_closed_tab_undo(ClosedWorkspaceEntry {
                id: 0,
                title: removed.title.clone(),
                target: removed.target.clone(),
            });
        }
        Some(removed)
    }

    /// Push a closed workspace onto the bounded undo stack and reveal the undo notice.
    pub fn push_closed_tab_undo(&mut self, mut entry: ClosedWorkspaceEntry) {
        if entry.id == 0 {
            self.next_closed_tab_id = self.next_closed_tab_id.wrapping_add(1);
            entry.id = self.next_closed_tab_id;
        }
        while self.closed_tabs_undo.len() >= MAX_CLOSED_TAB_UNDO {
            self.closed_tabs_undo.pop_front();
        }
        self.closed_tabs_undo.push_back(entry);
        self.undo_banner_visible = true;
    }

    /// Pop the most recently closed workspace for one-click reopen.
    pub fn pop_closed_tab_undo(&mut self) -> Option<ClosedWorkspaceEntry> {
        let entry = self.closed_tabs_undo.pop_back();
        if self.closed_tabs_undo.is_empty() {
            self.undo_banner_visible = false;
        }
        entry
    }

    /// Dismiss the floating Closed Tab Undo notice without losing history.
    pub fn dismiss_closed_tab_undo(&mut self) {
        self.undo_banner_visible = false;
    }

    /// Record a successful Quick Connect command string for Home chip recall.
    pub fn record_quick_connect(&mut self, raw: String) {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.recent_quick_connects.retain(|item| item != &trimmed);
        self.recent_quick_connects.push_front(trimmed);
        while self.recent_quick_connects.len() > MAX_RECENT_QUICK_CONNECTS {
            self.recent_quick_connects.pop_back();
        }
    }

    /// Select a Settings category while recording back/forward navigation history.
    pub fn select_settings_category(&mut self, category: SettingsCategory) {
        if self.settings_history.is_empty() {
            self.settings_history.push(self.settings_category);
            self.settings_history_index = 0;
        }
        if self.settings_category == category {
            return;
        }
        self.settings_history
            .truncate(self.settings_history_index + 1);
        self.settings_history.push(category);
        self.settings_history_index = self.settings_history.len() - 1;
        self.settings_category = category;
        self.settings_animate_detail = true;
    }

    pub fn can_settings_back(&self) -> bool {
        self.settings_history_index > 0
    }

    pub fn can_settings_forward(&self) -> bool {
        self.settings_history_index + 1 < self.settings_history.len()
    }

    pub fn settings_back(&mut self) {
        if self.can_settings_back() {
            self.settings_history_index -= 1;
            if let Some(&cat) = self.settings_history.get(self.settings_history_index) {
                self.settings_category = cat;
                self.settings_animate_detail = true;
            }
        }
    }

    pub fn settings_forward(&mut self) {
        if self.can_settings_forward() {
            self.settings_history_index += 1;
            if let Some(&cat) = self.settings_history.get(self.settings_history_index) {
                self.settings_category = cat;
                self.settings_animate_detail = true;
            }
        }
    }

    /// Update the status badge for a specific tab.
    pub fn set_tab_status(&mut self, tab_id: u64, status: TabStatus) {
        let mut workspace_id = None;
        if let Some(tab) = self.tabs.iter_mut().find(|item| item.id == tab_id) {
            tab.status = status;
            workspace_id = Some(tab.workspace_id);
        }
        if let Some(id) = workspace_id {
            self.sync_workspace_status(id);
        }
    }

    /// Update the window/tab title when the shell emits OSC title sequences.
    pub fn set_tab_title(&mut self, tab_id: u64, title: String) {
        let mut workspace_id = None;
        if let Some(tab) = self.tabs.iter_mut().find(|item| item.id == tab_id) {
            tab.title = title.clone();
            workspace_id = Some(tab.workspace_id);
        }
        if let Some(ws_id) = workspace_id {
            let active_terminal = self
                .workspace_layouts
                .get(&ws_id)
                .and_then(WorkspaceLayout::active_terminal);
            let is_only_terminal = self
                .tabs
                .iter()
                .filter(|item| item.workspace_id == ws_id)
                .count()
                == 1;
            if (tab_id == ws_id || active_terminal == Some(tab_id) || is_only_terminal)
                && let Some(workspace) = self.workspace_tabs.iter_mut().find(|w| w.id == ws_id)
            {
                workspace.title = title;
            }
        }
    }

    /// Mutably borrow the active terminal tab.
    pub fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        let active_id = self.active_terminal_id()?;
        self.tabs.iter_mut().find(|tab| tab.id == active_id)
    }

    /// Open (or reuse focus on) a standalone Remote Desktop workspace tab.
    pub fn open_remote_desktop_tab(&mut self, profile_id: RemoteDesktopId, title: String) -> u64 {
        let workspace_id = self.allocate_tab_id();
        self.workspace_layouts.insert(
            workspace_id,
            WorkspaceLayout::new_with_tool(PaneTool::RemoteDesktop, false),
        );
        self.workspace_tabs.push(WorkspaceTabEntry {
            id: workspace_id,
            target: WorkspaceTabTarget::RemoteDesktop { profile_id },
            title,
            status: TabStatus::Connecting,
        });
        self.active_tab_id = Some(workspace_id);
        self.active_section = NavSection::Workspace;
        workspace_id
    }

    /// Update status indicator for standalone Remote Desktop tabs bound to `profile_id`.
    pub fn set_remote_desktop_tab_status(
        &mut self,
        profile_id: RemoteDesktopId,
        status: TabStatus,
    ) {
        for entry in &mut self.workspace_tabs {
            if entry.target.remote_desktop_profile_id() == Some(profile_id) {
                entry.status = status.clone();
            }
        }
    }

    /// Drop queued TLS TOFU prompts whose async session waiter has already been cancelled.
    pub fn prune_closed_tls_verifies(&mut self) {
        self.pending_tls_verify.retain(|dialog| {
            dialog
                .responder
                .as_ref()
                .is_some_and(|responder| !responder.is_closed())
        });
    }

    /// Allocate a unique dialog identifier so responses bind strictly to the shown prompt.
    pub fn allocate_tls_prompt_id(&mut self) -> u64 {
        let id = self.next_dialog_id.wrapping_add(1).max(1);
        self.next_dialog_id = id;
        id
    }

    /// Reply to the specific TLS TOFU prompt identified by `id`; never forwards a stale click to
    /// another queued certificate prompt.
    pub fn resolve_tls_verify(&mut self, id: u64, decision: TlsTrustDecision) {
        if let Some(pos) = self.pending_tls_verify.iter().position(|d| d.id == id)
            && let Some(mut dialog) = self.pending_tls_verify.remove(pos)
            && let Some(responder) = dialog.responder.take()
            && !responder.is_closed()
            && responder.send(decision).is_err()
        {
            tracing::debug!("RDP TLS prompt waiter dropped before decision arrived");
        }
    }

    /// Reply to the front pending host-key dialog without dropping queued prompts.
    pub fn resolve_host_key(&mut self, decision: HostKeyDecision) {
        if let Some(mut dialog) = self.pending_host_keys.pop_front()
            && let Some(responder) = dialog.responder.take()
            && responder.send(decision).is_err()
        {
            tracing::debug!("host-key prompt waiter dropped before decision arrived");
        }
    }
}

#[cfg(test)]
mod tests {
    use domain::model::Osc52Policy;
    use terminal::resolve_bundled_theme;

    use super::*;

    fn make_dummy_tab(id: u64) -> TerminalTab {
        let (input_tx, _input_rx) = mpsc::unbounded_channel();
        let engine = TerminalEngine::new(
            80,
            24,
            1000,
            resolve_bundled_theme("torii-dark"),
            Osc52Policy::Disabled,
        );
        let server_id = ServerId::generate();
        TerminalTab {
            id,
            workspace_id: id,
            target: WorkspaceTabTarget::Remote {
                server_id,
                is_ephemeral: false,
            },
            title: format!("Tab {id}"),
            status: TabStatus::Connecting,
            engine: Arc::new(Mutex::new(engine)),
            input_tx,
            cancel: CancellationToken::new(),
            search_open: false,
            search_matches: Vec::new(),
            search_index: 0,
        }
    }

    #[test]
    fn tab_lifecycle_switches_focus_and_preserves_siblings() {
        let mut state = AppState::default();
        let first_id = state.allocate_tab_id();
        let second_id = state.allocate_tab_id();

        state.open_tab(make_dummy_tab(first_id));
        state.open_tab(make_dummy_tab(second_id));
        assert_eq!(state.active_section, NavSection::Workspace);
        assert_eq!(state.active_tab_id, Some(second_id));

        state.set_tab_status(first_id, TabStatus::Connected);
        state.close_tab(second_id).expect("close active tab");
        assert_eq!(state.active_tab_id, Some(first_id));
        assert_eq!(state.tabs.len(), 1);
        assert!(!state.tabs[0].cancel.is_cancelled());
    }

    #[test]
    fn local_tab_target_is_tracked_and_closing_root_pane_terminates_its_pty() {
        use domain::model::{LocalShellKind, LocalShellProfile};

        let profile = LocalShellProfile {
            kind: LocalShellKind::Custom,
            display_name: "sh".into(),
            program: "/bin/sh".into(),
            args: Vec::new(),
        };
        let mut root_tab = make_dummy_tab(7);
        root_tab.target = WorkspaceTabTarget::Local {
            profile: profile.clone(),
        };
        let mut split_tab = make_dummy_tab(8);
        split_tab.workspace_id = 7;
        split_tab.target = WorkspaceTabTarget::Local { profile };

        let mut state = AppState::default();
        state.open_tab(make_dummy_tab(3));
        state.open_tab(root_tab);
        let pane_two = state
            .workspace_layouts
            .get_mut(&7)
            .unwrap()
            .split(
                1,
                super::super::workspace::SplitAxis::Horizontal,
                super::super::workspace::PaneTool::Terminal,
            )
            .unwrap();
        state.open_tab(split_tab);
        assert!(state.attach_terminal(7, pane_two, 8));
        assert!(state.has_local_tab());

        // Closing the root pane (terminal_id == workspace_id == 7) cancels terminal 7
        // while keeping workspace 7 and split terminal 8 open.
        let closed_pane_one = state
            .workspace_layouts
            .get_mut(&7)
            .unwrap()
            .close(1)
            .expect("close pane 1");
        assert_eq!(closed_pane_one.terminal_id, Some(7));
        let removed_terminal = state.close_terminal(7).expect("close root pane terminal");
        assert!(removed_terminal.cancel.is_cancelled());
        assert!(state.has_local_tab());
        assert_eq!(state.workspace_tabs.len(), 2);
        assert!(
            state
                .tabs
                .iter()
                .any(|tab| tab.id == 8 && !tab.cancel.is_cancelled())
        );

        state.close_tab(7).expect("close local tab");
        assert!(!state.has_local_tab());
        assert_eq!(state.tabs.len(), 1);
        assert!(!state.tabs[0].cancel.is_cancelled());
    }

    #[test]
    fn host_key_dialog_delivers_user_decision_once() {
        let mut state = AppState::default();
        let (tx_first, mut rx_first) = oneshot::channel();
        let (tx_second, mut rx_second) = oneshot::channel();
        for tx in [tx_first, tx_second] {
            state.pending_host_keys.push_back(PendingHostKeyDialog {
                prompt: HostKeyPrompt {
                    host: "example.internal".into(),
                    port: 22,
                    algorithm: "ssh-ed25519".into(),
                    public_key_blob: vec![1, 2, 3],
                    fingerprint_sha256: "SHA256:abc".into(),
                    check_result: domain::model::HostKeyCheckResult::Unknown,
                },
                responder: Some(tx),
            });
        }
        state.resolve_host_key(HostKeyDecision::TrustAndSave);
        assert_eq!(state.pending_host_keys.len(), 1);
        assert_eq!(rx_first.try_recv(), Ok(HostKeyDecision::TrustAndSave));
        state.resolve_host_key(HostKeyDecision::Reject);
        assert!(state.pending_host_keys.is_empty());
        assert_eq!(rx_second.try_recv(), Ok(HostKeyDecision::Reject));
    }

    #[tokio::test]
    async fn desktop_m3_settings_round_trip_through_sqlite_repository() {
        use domain::model::{AppSettings, MonitorSettings};
        use domain::traits::SettingsRepository;
        use storage::{SqliteSettingsRepository, StorageHandle};

        let storage = StorageHandle::open_in_memory().expect("open in-memory storage");
        let repo = SqliteSettingsRepository::new(storage);

        let mut settings = AppSettings::default();
        settings.terminal.local_shell_program = Some("/bin/zsh".to_string());
        settings.monitor = MonitorSettings {
            interval_secs: 5,
            history_capacity: 240,
        };
        settings.validate().expect("valid M3 settings");
        repo.save(&settings).await.expect("save M3 settings");

        let loaded = repo.load().await.expect("load saved M3 settings");
        assert_eq!(
            loaded.terminal.local_shell_program.as_deref(),
            Some("/bin/zsh")
        );
        assert_eq!(loaded.monitor.interval_secs, 5);
        assert_eq!(loaded.monitor.history_capacity, 240);
    }

    #[test]
    fn switching_selected_pane_refreshes_workspace_status() {
        let mut state = AppState::default();
        state.open_tab(make_dummy_tab(10));
        state.set_tab_status(10, TabStatus::Connected);

        let mut split = make_dummy_tab(11);
        split.workspace_id = 10;
        let pane_two = state
            .workspace_layouts
            .get_mut(&10)
            .expect("workspace layout")
            .split(
                1,
                super::super::workspace::SplitAxis::Horizontal,
                super::super::workspace::PaneTool::Terminal,
            )
            .expect("split pane");
        state.open_tab(split);
        assert!(state.attach_terminal(10, pane_two, 11));
        state.set_tab_status(11, TabStatus::Disconnected);
        assert_eq!(state.workspace_tabs[0].status, TabStatus::Disconnected);

        // Selecting connected pane 1 shows Connected; selecting exited pane 2 restores Disconnected.
        state.workspace_layouts.get_mut(&10).unwrap().select(1);
        state.sync_workspace_status(10);
        assert_eq!(state.workspace_tabs[0].status, TabStatus::Connected);

        state
            .workspace_layouts
            .get_mut(&10)
            .unwrap()
            .select(pane_two);
        state.sync_workspace_status(10);
        assert_eq!(state.workspace_tabs[0].status, TabStatus::Disconnected);
    }

    #[test]
    fn remote_desktop_tab_and_tls_verify_dialog_track_status_and_decisions() {
        let mut state = AppState::default();
        let profile_id = RemoteDesktopId::generate();
        let workspace_id = state.open_remote_desktop_tab(profile_id, "Lab RDP".into());
        assert_eq!(state.active_tab_id, Some(workspace_id));
        assert_eq!(state.active_section, NavSection::Workspace);
        assert_eq!(
            state.workspace_layouts[&workspace_id]
                .root
                .pane(1)
                .unwrap()
                .tool,
            PaneTool::RemoteDesktop
        );
        state.set_remote_desktop_tab_status(profile_id, TabStatus::Connected);
        assert_eq!(state.workspace_tabs[0].status, TabStatus::Connected);

        let id_first = state.allocate_tls_prompt_id();
        let (tx, mut rx) = oneshot::channel();
        state.pending_tls_verify.push_back(PendingTlsVerifyDialog {
            id: id_first,
            prompt: TlsCertificateInfo {
                host: "127.0.0.1".into(),
                port: 3389,
                fingerprint_sha256: "aa:bb:cc".into(),
            },
            responder: Some(tx),
        });
        state.resolve_tls_verify(id_first, TlsTrustDecision::TrustAndSave);
        assert!(state.pending_tls_verify.is_empty());
        assert_eq!(rx.try_recv(), Ok(TlsTrustDecision::TrustAndSave));

        // Stale click for timed-out prompt A must NOT deliver a decision to queued prompt B!
        let stale_id = state.allocate_tls_prompt_id();
        let live_id = state.allocate_tls_prompt_id();
        let (closed_tx, closed_rx) = oneshot::channel();
        drop(closed_rx);
        let (live_tx, mut live_rx) = oneshot::channel();
        state.pending_tls_verify.push_back(PendingTlsVerifyDialog {
            id: stale_id,
            prompt: TlsCertificateInfo {
                host: "stale.example".into(),
                port: 3389,
                fingerprint_sha256: "00".into(),
            },
            responder: Some(closed_tx),
        });
        state.pending_tls_verify.push_back(PendingTlsVerifyDialog {
            id: live_id,
            prompt: TlsCertificateInfo {
                host: "live.example".into(),
                port: 3389,
                fingerprint_sha256: "11".into(),
            },
            responder: Some(live_tx),
        });
        state.resolve_tls_verify(stale_id, TlsTrustDecision::TrustAndSave);
        assert_eq!(state.pending_tls_verify.len(), 1);
        assert_eq!(state.pending_tls_verify[0].id, live_id);
        assert!(matches!(
            live_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        state.prune_closed_tls_verifies();
        assert_eq!(state.pending_tls_verify.len(), 1);
        assert_eq!(state.pending_tls_verify[0].prompt.host, "live.example");
        state.resolve_tls_verify(live_id, TlsTrustDecision::TrustOnce);
        assert_eq!(live_rx.try_recv(), Ok(TlsTrustDecision::TrustOnce));
    }

    #[test]
    fn closed_tab_undo_is_bounded_and_settings_history_navigates_cleanly() {
        let mut state = AppState::default();
        assert!(!state.can_settings_back());
        assert!(!state.can_settings_forward());
        state.navigate_to(NavSection::Settings);
        assert!(!state.settings_animate_detail);
        state.select_settings_category(SettingsCategory::Monitor);
        assert!(state.settings_animate_detail);
        assert!(state.can_settings_back());
        assert!(!state.can_settings_forward());
        state.settings_back();
        assert_eq!(state.settings_category, SettingsCategory::General);
        assert!(state.settings_animate_detail);
        assert!(state.can_settings_forward());
        state.settings_forward();
        assert_eq!(state.settings_category, SettingsCategory::Monitor);
        state.navigate_to(NavSection::Home);
        state.navigate_to(NavSection::Settings);
        assert!(!state.settings_animate_detail);

        for i in 0..(MAX_CLOSED_TAB_UNDO + 3) {
            state.push_closed_tab_undo(ClosedWorkspaceEntry {
                id: 0,
                title: format!("Host {i}"),
                target: WorkspaceTabTarget::Remote {
                    server_id: ServerId::generate(),
                    is_ephemeral: false,
                },
            });
        }
        assert_eq!(state.closed_tabs_undo.len(), MAX_CLOSED_TAB_UNDO);
        assert!(state.undo_banner_visible);
        let latest = state.pop_closed_tab_undo().expect("latest closed tab");
        assert_eq!(latest.title, format!("Host {}", MAX_CLOSED_TAB_UNDO + 2));
        let prev = state.pop_closed_tab_undo().expect("previous closed tab");
        assert_ne!(latest.id, prev.id);

        // Two consecutive closures with identical titles still receive distinct monotonic IDs.
        state.push_closed_tab_undo(ClosedWorkspaceEntry {
            id: 0,
            title: "PowerShell".into(),
            target: WorkspaceTabTarget::Remote {
                server_id: ServerId::generate(),
                is_ephemeral: false,
            },
        });
        state.push_closed_tab_undo(ClosedWorkspaceEntry {
            id: 0,
            title: "PowerShell".into(),
            target: WorkspaceTabTarget::Remote {
                server_id: ServerId::generate(),
                is_ephemeral: false,
            },
        });
        let second_ps = state.pop_closed_tab_undo().expect("second PowerShell");
        let first_ps = state.pop_closed_tab_undo().expect("first PowerShell");
        assert!(second_ps.id > first_ps.id);

        state.dismiss_closed_tab_undo();
        assert!(!state.undo_banner_visible);

        for i in 0..(MAX_RECENT_QUICK_CONNECTS + 2) {
            state.record_quick_connect(format!("ssh ops@node-{i}.local"));
        }
        state.record_quick_connect("ssh ops@node-2.local".into());
        assert_eq!(state.recent_quick_connects.len(), MAX_RECENT_QUICK_CONNECTS);
        assert_eq!(state.recent_quick_connects[0], "ssh ops@node-2.local");
    }

    #[test]
    fn nav_section_round_trips_preserve_open_workspaces_and_active_panes() {
        use domain::model::{LocalShellKind, LocalShellProfile};

        let mut state = AppState::default();
        let remote_ws = state.allocate_tab_id();
        state.open_tab(make_dummy_tab(remote_ws));
        let split_pane = state
            .workspace_layouts
            .get_mut(&remote_ws)
            .expect("remote layout")
            .split(
                1,
                super::super::workspace::SplitAxis::Horizontal,
                PaneTool::Monitor,
            )
            .expect("split monitor pane");
        state
            .workspace_layouts
            .get_mut(&remote_ws)
            .unwrap()
            .select(split_pane);

        let local_ws = state.allocate_tab_id();
        let mut local_tab = make_dummy_tab(local_ws);
        local_tab.target = WorkspaceTabTarget::Local {
            profile: LocalShellProfile {
                kind: LocalShellKind::Custom,
                display_name: "pwsh".into(),
                program: "pwsh".into(),
                args: Vec::new(),
            },
        };
        state.open_tab(local_tab);
        state.active_tab_id = Some(remote_ws);
        state.split_overlay_pane = Some((remote_ws, split_pane));

        for section in [
            NavSection::Home,
            NavSection::Servers,
            NavSection::Identities,
            NavSection::PortForwards,
            NavSection::Snippets,
            NavSection::RemoteDesktop,
            NavSection::Settings,
            NavSection::Workspace,
        ] {
            state.navigate_to(section);
            assert_eq!(state.active_section, section);
            assert_eq!(state.workspace_tabs.len(), 2);
            assert_eq!(state.workspace_layouts.len(), 2);
            assert_eq!(state.active_tab_id, Some(remote_ws));
            assert_eq!(state.workspace_layouts[&remote_ws].active, split_pane);
            assert!(state.tabs.iter().all(|tab| !tab.cancel.is_cancelled()));
        }
        assert_eq!(state.split_overlay_pane, None);
    }

    #[test]
    fn status_toast_tones_and_sequence_reset_behave_deterministically() {
        assert_eq!(infer_toast_tone("Settings saved."), ToastTone::Success);
        assert_eq!(infer_toast_tone("Đã lưu cài đặt."), ToastTone::Success);
        assert_eq!(
            infer_toast_tone("OS keyring is unavailable; storing secrets for this session only."),
            ToastTone::Warning
        );
        assert_eq!(
            infer_toast_tone("Kho bí mật cục bộ đang khóa."),
            ToastTone::Warning
        );
        assert_eq!(
            infer_toast_tone("Snippet name and command are required."),
            ToastTone::Warning
        );
        assert_eq!(
            infer_toast_tone("Connection timed out while syncing."),
            ToastTone::Error
        );
        assert_eq!(
            infer_toast_tone(
                "authentication failed: failed to connect to Windows OpenSSH agent pipe"
            ),
            ToastTone::Error
        );
        assert_eq!(infer_toast_tone("Lỗi: không hợp lệ."), ToastTone::Error);
        assert_eq!(
            infer_toast_tone("Local secret vault unlocked."),
            ToastTone::Success
        );
        assert_eq!(
            infer_toast_tone("Kho bí mật cục bộ đã mở khóa."),
            ToastTone::Success
        );
        assert_eq!(
            infer_toast_tone("Vault is locked. Unlock to access secrets."),
            ToastTone::Warning
        );
        assert_eq!(
            infer_toast_tone("Failed to unlock local secret vault."),
            ToastTone::Error
        );
        assert_eq!(infer_toast_tone("Torii ready."), ToastTone::Info);

        assert!(ToastTone::Success.auto_dismiss_ms() < ToastTone::Warning.auto_dismiss_ms());
        assert!(ToastTone::Warning.auto_dismiss_ms() < ToastTone::Error.auto_dismiss_ms());

        let mut state = AppState::default();
        state.set_toast(ToastTone::Success, "Settings saved.".into());
        let first_seq = state.toast_seq;
        state.set_toast(ToastTone::Success, "Settings saved.".into());
        assert_eq!(state.toast_seq, first_seq + 1);
        assert_eq!(state.toast_tone, Some(ToastTone::Success));
        state.clear_toast();
        assert_eq!(state.toast_message, None);
        assert_eq!(state.toast_tone, None);
    }

    #[test]
    fn sidebar_resize_width_clamps_bounds_and_resets_to_default() {
        let mut state = AppState::default();
        assert_eq!(state.sidebar_width_px(), crate::theme::SIDEBAR_DEFAULT_PX);

        state.set_sidebar_width_px(90.0);
        assert_eq!(state.sidebar_width_px(), crate::theme::SIDEBAR_MIN_PX);

        state.set_sidebar_width_px(600.0);
        assert_eq!(state.sidebar_width_px(), crate::theme::SIDEBAR_MAX_PX);

        state.set_sidebar_width_px(248.0);
        assert_eq!(state.sidebar_width_px(), 248.0);

        state.reset_sidebar_width();
        assert_eq!(state.sidebar_width_px(), crate::theme::SIDEBAR_DEFAULT_PX);
    }

    #[test]
    fn closing_tabs_prefers_same_host_then_adjacent_neighbor_and_prunes_stale_pastes() {
        let shared_server = ServerId::generate();
        let other_server = ServerId::generate();

        let mut tab_a = make_dummy_tab(1);
        tab_a.target = WorkspaceTabTarget::Remote {
            server_id: shared_server,
            is_ephemeral: false,
        };
        let mut tab_b = make_dummy_tab(2);
        tab_b.target = WorkspaceTabTarget::Remote {
            server_id: other_server,
            is_ephemeral: false,
        };
        let mut tab_c = make_dummy_tab(3);
        tab_c.target = WorkspaceTabTarget::Remote {
            server_id: shared_server,
            is_ephemeral: false,
        };

        let mut state = AppState::default();
        state.navigate_to(NavSection::Servers);
        state.open_tab(tab_a);
        state.open_tab(tab_b);
        state.open_tab(tab_c);

        // Queue a pending paste on tab_a and focus tab_a.
        state.active_tab_id = Some(1);
        state.pending_pastes.push_back(PendingPasteDialog {
            tab_id: 1,
            target_title: "Tab 1".into(),
            is_local_target: false,
            text: "echo 1\necho 2\n".into(),
            line_count: 2,
            preview: "echo 1\necho 2".into(),
            contains_control_chars: false,
            has_trailing_newline: true,
            execute_on_confirm: false,
        });
        assert!(state.has_blocking_modal());

        // Closing background tab 2 preserves focus on tab 1.
        state.close_tab(2).expect("close background tab");
        assert_eq!(state.active_tab_id, Some(1));
        assert_eq!(state.pending_pastes.len(), 1);

        // Closing active tab 1 selects same-host tab 3 and prunes tab 1's pending paste and password prompt.
        let sample_profile = |name: &str, host: &str| ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: name.into(),
            host: host.into(),
            port: 22,
            username: Some("ops".into()),
            identity_id: None,
            auth_method: Some(domain::model::AuthMethod::SshAgent),
            secret_ref: None,
            passphrase_ref: None,
            transport: domain::model::TransportKind::DirectTcp,
            keepalive: domain::model::KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let first_prompt_id =
            state.queue_ssh_password_prompt(1, sample_profile("ops@10.0.0.1", "10.0.0.1"), None);
        // Queuing a second tab behind tab 1 must keep tab 1's front prompt_id unchanged.
        let second_prompt_id =
            state.queue_ssh_password_prompt(3, sample_profile("ops@10.0.0.3", "10.0.0.3"), None);
        assert_ne!(first_prompt_id, second_prompt_id);
        assert_eq!(
            state.pending_ssh_passwords.front().map(|p| p.prompt_id),
            Some(first_prompt_id)
        );
        state.close_tab(1).expect("close active tab");
        assert_eq!(state.active_tab_id, Some(3));
        assert!(state.pending_pastes.is_empty());
        assert_eq!(
            state.pending_ssh_passwords.front().map(|p| p.prompt_id),
            Some(second_prompt_id)
        );
        state.pending_ssh_passwords.clear();
        assert!(!state.has_blocking_modal());

        // Closing the final workspace tab returns cleanly to last visited library section.
        state.close_tab(3).expect("close final tab");
        assert_eq!(state.active_tab_id, None);
        assert_eq!(state.active_section, NavSection::Servers);
    }

    #[test]
    fn closing_first_tab_among_distinct_hosts_selects_next_neighbor_not_last() {
        let mut state = AppState::default();
        state.open_tab(make_dummy_tab(10));
        state.open_tab(make_dummy_tab(20));
        state.open_tab(make_dummy_tab(30));
        state.active_tab_id = Some(10);

        state.close_tab(10).expect("close first tab");
        assert_eq!(
            state.active_tab_id,
            Some(20),
            "closing first tab must select adjacent next tab rather than jumping to last"
        );
    }
}

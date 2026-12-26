//! Pure desktop application state, tab lifecycle, and dialog state definitions.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use domain::model::{
    AppSettings, Folder, HostKeyDecision, HostKeyPrompt, Identity, KnownHostsImportSummary,
    ServerId, ServerProfile,
};
use terminal::{SearchMatch, TerminalEngine};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Active top-level navigation page in the left sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NavSection {
    #[default]
    Home,
    Servers,
    Identities,
    Workspace,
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

/// State owned by one open SSH terminal tab in the workspace.
pub struct TerminalTab {
    pub id: u64,
    pub server_id: ServerId,
    pub is_ephemeral: bool,
    pub title: String,
    pub status: TabStatus,
    pub engine: Arc<Mutex<TerminalEngine>>,
    pub input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
    pub cancel: CancellationToken,
    pub search_open: bool,
    pub search_matches: Vec<SearchMatch>,
    pub search_index: usize,
}

/// Pending host-key prompt waiting for explicit user approval.
pub struct PendingHostKeyDialog {
    pub prompt: HostKeyPrompt,
    pub responder: Option<oneshot::Sender<HostKeyDecision>>,
}

/// Pending multi-line paste confirmation modal.
#[derive(Debug, Clone)]
pub struct PendingPasteDialog {
    pub tab_id: u64,
    pub text: String,
    pub line_count: usize,
    pub preview: String,
    pub contains_control_chars: bool,
}

/// Filter applied to the server list on the Servers view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FolderFilter {
    #[default]
    All,
    Ungrouped,
    Folder(domain::model::FolderId),
}

/// Global UI-facing state reduced exclusively on the GPUI main thread.
#[derive(Default)]
pub struct AppState {
    pub active_section: NavSection,
    pub sidebar_collapsed: bool,
    pub settings: AppSettings,
    pub folders: Vec<Folder>,
    pub servers: Vec<ServerProfile>,
    pub identities: Vec<Identity>,
    pub tabs: Vec<TerminalTab>,
    pub active_tab_id: Option<u64>,
    pub next_tab_id: u64,
    pub db_recovery_path: Option<String>,
    pub keyring_unavailable_notice: bool,
    pub toast_message: Option<String>,
    pub last_import_summary: Option<KnownHostsImportSummary>,
    pub pending_host_keys: VecDeque<PendingHostKeyDialog>,
    pub pending_pastes: VecDeque<PendingPasteDialog>,
    pub folder_filter: FolderFilter,
    pub editing_server_id: Option<ServerId>,
    pub clear_server_form: bool,
    pub clear_identity_form: bool,
}

impl AppState {
    /// Allocate a monotonically increasing tab identifier.
    pub fn allocate_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id.saturating_add(1);
        self.next_tab_id = id;
        id
    }

    /// Add a new terminal tab and focus it inside the workspace view.
    pub fn open_tab(&mut self, tab: TerminalTab) {
        let tab_id = tab.id;
        self.tabs.push(tab);
        self.active_tab_id = Some(tab_id);
        self.active_section = NavSection::Workspace;
    }

    /// Close a single terminal tab without disconnecting sibling tabs on the same server pool.
    pub fn close_tab(&mut self, tab_id: u64) -> Option<TerminalTab> {
        let index = self.tabs.iter().position(|tab| tab.id == tab_id)?;
        let removed = self.tabs.remove(index);
        drop(removed.input_tx.send(TerminalInputCommand::Close));
        removed.cancel.cancel();

        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self
                .tabs
                .get(index.saturating_sub(1))
                .or_else(|| self.tabs.first())
                .map(|tab| tab.id);
        }
        Some(removed)
    }

    /// Update the status badge for a specific tab.
    pub fn set_tab_status(&mut self, tab_id: u64, status: TabStatus) {
        if let Some(tab) = self.tabs.iter_mut().find(|item| item.id == tab_id) {
            tab.status = status;
        }
    }

    /// Update the window/tab title when the remote shell emits OSC title sequences.
    pub fn set_tab_title(&mut self, tab_id: u64, title: String) {
        if let Some(tab) = self.tabs.iter_mut().find(|item| item.id == tab_id) {
            tab.title = title;
        }
    }

    /// Mutably borrow the active terminal tab.
    pub fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        let active_id = self.active_tab_id?;
        self.tabs.iter_mut().find(|tab| tab.id == active_id)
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
        TerminalTab {
            id,
            server_id: ServerId::generate(),
            is_ephemeral: false,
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
        let removed = state.close_tab(second_id).expect("close active tab");
        assert!(removed.cancel.is_cancelled());
        assert_eq!(state.active_tab_id, Some(first_id));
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
}

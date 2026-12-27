//! Pure desktop application state, tab lifecycle, and dialog state definitions.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use domain::model::{
    AppSettings, Folder, HostKeyDecision, HostKeyPrompt, Identity, KnownHostsImportSummary,
    LocalShellProfile, ServerId, ServerProfile,
};
use terminal::{SearchMatch, TerminalEngine};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::workspace::{PaneId, WorkspaceLayout};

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

/// Target of a workspace tab: a remote SSH server or a local shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTabTarget {
    Remote {
        server_id: ServerId,
        is_ephemeral: bool,
    },
    Local {
        profile: LocalShellProfile,
    },
}

impl WorkspaceTabTarget {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local { .. })
    }
}

/// State owned by one open SSH or local terminal tab in the workspace.
pub struct TerminalTab {
    pub id: u64,
    pub workspace_id: u64,
    pub target: WorkspaceTabTarget,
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
    pub workspace_layouts: HashMap<u64, WorkspaceLayout>,
    pub next_tab_id: u64,
    pub db_recovery_path: Option<String>,
    pub keyring_unavailable_notice: bool,
    pub toast_message: Option<String>,
    pub last_import_summary: Option<KnownHostsImportSummary>,
    pub pending_host_keys: VecDeque<PendingHostKeyDialog>,
    pub pending_pastes: VecDeque<PendingPasteDialog>,
    pub folder_filter: FolderFilter,
    pub editing_server_id: Option<ServerId>,
    pub renaming_folder_id: Option<domain::model::FolderId>,
    pub clear_server_form: bool,
    pub clear_identity_form: bool,
    pub clear_folder_form: bool,
}

impl AppState {
    /// Allocate a monotonically increasing tab identifier.
    pub fn allocate_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id.saturating_add(1);
        self.next_tab_id = id;
        id
    }

    pub fn has_local_tab(&self) -> bool {
        self.tabs.iter().any(|tab| tab.target.is_local())
    }

    /// Add a new terminal tab and focus it inside the workspace view.
    pub fn open_tab(&mut self, tab: TerminalTab) {
        let workspace_id = tab.workspace_id;
        if tab.id == workspace_id {
            self.workspace_layouts.insert(
                workspace_id,
                WorkspaceLayout::new_with_kind(tab.id, tab.target.is_local()),
            );
        }
        self.tabs.push(tab);
        self.active_tab_id = Some(workspace_id);
        self.active_section = NavSection::Workspace;
    }

    pub fn attach_terminal(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        terminal_id: u64,
    ) -> bool {
        self.workspace_layouts
            .get_mut(&workspace_id)
            .is_some_and(|layout| layout.attach_terminal(pane_id, terminal_id))
    }

    pub fn active_terminal_id(&self) -> Option<u64> {
        self.active_tab_id
            .and_then(|id| self.workspace_layouts.get(&id))
            .and_then(WorkspaceLayout::active_terminal)
    }

    pub fn workspace_tab_count(&self) -> usize {
        self.workspace_layouts.len()
    }

    pub fn close_terminal(&mut self, terminal_id: u64) -> Option<TerminalTab> {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.id == terminal_id && tab.workspace_id != terminal_id)?;
        let removed = self.tabs.remove(index);
        if removed.input_tx.send(TerminalInputCommand::Close).is_err() {
            tracing::debug!("terminal channel already closed");
        }
        removed.cancel.cancel();
        Some(removed)
    }

    /// Close a single terminal tab without disconnecting sibling tabs on the same server pool.
    pub fn close_tab(&mut self, tab_id: u64) -> Option<TerminalTab> {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.id == tab_id && tab.workspace_id == tab_id)?;
        let removed = self.tabs.remove(index);
        drop(removed.input_tx.send(TerminalInputCommand::Close));
        removed.cancel.cancel();
        self.workspace_layouts.remove(&tab_id);
        self.tabs.retain(|tab| {
            if tab.workspace_id == tab_id {
                if tab.input_tx.send(TerminalInputCommand::Close).is_err() {
                    tracing::debug!("workspace terminal channel already closed");
                }
                tab.cancel.cancel();
                false
            } else {
                true
            }
        });

        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self
                .tabs
                .iter()
                .rfind(|tab| tab.id == tab.workspace_id)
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
        let active_id = self.active_terminal_id()?;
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
        let server_id = ServerId::generate();
        TerminalTab {
            id,
            workspace_id: id,
            target: WorkspaceTabTarget::Remote {
                server_id,
                is_ephemeral: false,
            },
            server_id,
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
    fn local_tab_target_is_tracked_and_siblings_survive_close() {
        use domain::model::{LocalShellKind, LocalShellProfile};

        let mut tab = make_dummy_tab(7);
        tab.target = WorkspaceTabTarget::Local {
            profile: LocalShellProfile {
                kind: LocalShellKind::Custom,
                display_name: "sh".into(),
                program: "/bin/sh".into(),
                args: Vec::new(),
            },
        };
        let mut state = AppState::default();
        state.open_tab(make_dummy_tab(3));
        state.open_tab(tab);
        assert!(state.has_local_tab());
        let layout = state.workspace_layouts.get(&7).expect("local layout");
        assert!(layout.root.pane(1).unwrap().is_local);

        let removed = state.close_tab(7).expect("close local tab");
        assert!(removed.cancel.is_cancelled());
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
}

//! Root GPUI application composition view wiring storage, SSH pool, terminal tabs,
//! localization, host-key dialogs, paste confirmation, and async UI event marshaling.

pub mod i18n;
pub mod remote_desktop_registry;
pub mod runtime;
mod security_actions;
pub mod state;
pub mod sync_coordinator;
pub mod transfers;
pub mod vault_store;
mod workflow;
pub mod workspace;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use domain::model::{
    AppSettings, AuthMethod, BackupRestoreMode, BackupSummary, CloudflareAuthMode, Folder,
    FolderId, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity, IdentityId,
    KeepalivePolicy, KnownHostsImportSummary, LocalShellKind, LocalShellProfile, Osc52Policy,
    PortForwardRule, RemoteDesktopId, RemoteDesktopProfile, RemoteDesktopTransport, RemotePath,
    SecretKeyRef, SecretKind, ServerId, ServerProfile, Snippet, SyncBackendKind, SyncReport,
    SyncSettings, TlsCertificateInfo, TlsTrustDecision, TransportKind, TrustState, UiLocale,
    UiThemeMode,
};
use domain::traits::{
    BoxFuture, FolderRepository, HostKeyRepository, HostKeyVerifier, IdentityRepository,
    PortForwardRepository, RemoteDesktopRepository, SecretStore, ServerRepository,
    SettingsRepository, SnippetRepository,
};
use domain::{DomainError, DomainResult, SecretString};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::select::{SearchableVec, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme, IndexPath, h_flex, v_flex};
use gpui_kit::{
    AnimationExt, App, AppContext, ClipboardItem, Context, Decorations, ElementId, Entity,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ModifiersChangedEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, WindowControlArea, div,
    px, relative,
};
use monitor::{MonitorControllerHandle, MonitorEvent};
use ssh::forward::ForwardManager;
use ssh::sftp::{SftpFileStore, TransferEvent, TransferQueue};
use ssh::snippet::BatchSnippetRunner;
use ssh::{PoolDependencies, ResolvedAuth, ResolvedCredentials, SessionPool, ShellEvent};
use storage::{
    CompositeSecretStore, DatabaseRecoveryNotice, LocalVaultSecretStore, OsKeyringSecretStore,
    SessionSecretCache, SqliteFolderRepository, SqliteHostKeyRepository, SqliteIdentityRepository,
    SqlitePortForwardRepository, SqliteRemoteDesktopRepository, SqliteServerRepository,
    SqliteSettingsRepository, SqliteSnippetRepository, StorageHandle, import_known_hosts_file,
};
use sync::SyncEngine;
use terminal::{
    DEFAULT_OUTPUT_BYTE_CEILING, DEFAULT_OUTPUT_QUEUE_CAPACITY, LocalPtyRegistry, OutputReceiver,
    PasteDecision, ShellDiscovery, TerminalEngine, bounded_output_channel,
    discover_local_shells_detailed, evaluate_paste, local_pty_config_from_profile,
    resolve_bundled_theme,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use self::remote_desktop_registry::RemoteDesktopRegistry;
use self::sync_coordinator::AutoSyncScheduler;
use self::transfers::TransferDrawer;
use self::vault_store::{SwitchablePersistentStore, VaultUiStatus};
use self::workspace::{PaneId, PaneTool};
use crate::app::i18n::I18n;
use crate::app::runtime::AsyncRuntime;
use crate::app::state::{
    AppState, CTRL_HINT_DELAY_MS, FolderFilter, NavSection, PendingDeleteIdentityDialog,
    PendingHostKeyDialog, PendingPasteDialog, PendingRebootstrapSyncDialog, PendingTlsVerifyDialog,
    StatusToast, TabStatus, TerminalInputCommand, TerminalTab, ToastTone, WorkspaceTabTarget,
    infer_toast_tone,
};
use crate::components::ui::{render_floating_overlay_stack, render_status_toast, ui_icon};
use crate::components::{
    CommandPaletteProps, ConfirmDialogProps, LibraryCounts, PaletteAction, PaletteMode,
    PrivacyRedactionLevel, SidebarProps, build_palette_entries, ordered_sidebar_workspace_ids,
    palette_scroll_child_index, render_closed_tab_undo, render_command_palette,
    render_confirm_dialog, render_host_key_dialog, render_paste_confirm_dialog, render_sidebar,
    render_ssh_password_dialog, render_tls_verify_dialog, resolve_palette_enter_action,
    wrap_selection,
};
use crate::platform::{OsUrlLauncher, app_data_dir, default_known_hosts_path};
use crate::theme::fonts::{
    ResolvedTerminalFont, build_terminal_font_dropdown_list, resolve_installed_font_family,
    resolve_terminal_font_spec,
};
use crate::theme::motion::page_arrival_animation;
use crate::theme::{SIDEBAR_COLLAPSED_PX, UiPalette, apply_ui_theme};
use crate::views::editor::RemoteEditorView;
use crate::views::file_transfer::FileTransferView;
use crate::views::home::quick_connect::{
    ParsedQuickConnect, parse_quick_connect_input, resolve_effective_username,
};
use crate::views::home::{HomeViewProps, QuickConnectForm, render_home_view};
use crate::views::identities::{
    IdentityEditorForm, render_identities_view, render_identity_editor_modal,
};
use crate::views::monitor::MonitorView;
use crate::views::port_forward::PortForwardView;
use crate::views::remote_desktop::{
    RemoteDesktopEditorCallbacks, RemoteDesktopForm, RemoteDesktopView,
    render_remote_desktop_editor_modal, render_remote_desktop_manager,
};
use crate::views::servers::{
    ServerEditorForm, ServerEditorModalCallbacks, ServerTransportChoice, ServersProtocolFilter,
    ServersViewCallbacks, render_folder_modal, render_server_editor_modal, render_servers_view,
};
use crate::views::settings::{
    BackupForm, SecuritySyncCallbacks, SettingsCallbacks, SettingsCategory, SettingsForm, SyncForm,
    VaultForm, render_settings_view,
};
use crate::views::snippets::{QuickSnippetsDrawer, SnippetsView};
use crate::views::terminal::TerminalView;
use crate::views::workspace::{WorkspaceCallbacks, render_workspace_view};

/// Events marshaled from background Tokio tasks onto the GPUI main thread.
pub enum UiEvent {
    DataLoaded {
        folders: Vec<Folder>,
        servers: Vec<ServerProfile>,
        identities: Vec<Identity>,
        host_keys: Vec<HostKeyRecord>,
        remote_desktops: Vec<RemoteDesktopProfile>,
        snippets: Vec<Snippet>,
        port_forwards: Vec<PortForwardRule>,
        // None when the settings load failed; handlers must keep the current
        // settings and vault routing instead of falling back to defaults.
        settings: Option<AppSettings>,
        vault_status: VaultUiStatus,
        vault_initialized: bool,
        vault_unlocked: bool,
    },
    NavigateTo(NavSection),
    ServerSaved {
        folders: Vec<Folder>,
        servers: Vec<ServerProfile>,
        identities: Vec<Identity>,
        settings: Option<AppSettings>,
        connect_after_save: Option<ServerId>,
    },
    IdentitySaved {
        folders: Vec<Folder>,
        servers: Vec<ServerProfile>,
        identities: Vec<Identity>,
        settings: Option<AppSettings>,
    },
    FolderSaved {
        folders: Vec<Folder>,
        servers: Vec<ServerProfile>,
        identities: Vec<Identity>,
        settings: Option<AppSettings>,
    },
    HostKeyPromptRequested {
        prompt: HostKeyPrompt,
        responder: oneshot::Sender<HostKeyDecision>,
    },
    QuickConnectPasswordRequired {
        tab_id: u64,
        profile: ServerProfile,
        retry_after_password: bool,
    },
    TabStatusChanged {
        tab_id: u64,
        status: TabStatus,
    },
    TabTitleChanged {
        tab_id: u64,
        title: String,
    },
    TerminalDirty {
        tab_id: u64,
    },
    WriteClipboard(String),
    ReadClipboardForTerminal {
        tab_id: u64,
    },
    KnownHostsImported(KnownHostsImportSummary),
    KeyringStatus(bool),
    KeyringUnavailable(String),
    Toast(String),
    StatusToast {
        tone: ToastTone,
        message: String,
    },
    SendSnippetToTerminal(String),
    SnippetsChanged,
    SnippetsLoaded(Vec<Snippet>),
    OpenRemoteEditor {
        workspace_id: u64,
        pane_id: PaneId,
        path: RemotePath,
    },
    Transfer {
        label: String,
        event: TransferEvent,
    },
    MonitorControllerReady {
        workspace_id: u64,
        pane_id: PaneId,
        generation: u64,
        handle: MonitorControllerHandle,
    },
    MonitorEvent {
        workspace_id: u64,
        pane_id: PaneId,
        generation: u64,
        event: Box<MonitorEvent>,
    },
    LocalShellsDiscovered {
        generation: u64,
        discovery: ShellDiscovery,
        show_fallback_toast: bool,
    },
    RemoteDesktopProfilesUpdated(Vec<RemoteDesktopProfile>),
    RemoteDesktopSaveSucceeded {
        profiles: Vec<RemoteDesktopProfile>,
        saved_id: RemoteDesktopId,
        toast: String,
        connect_after_save: bool,
    },
    RemoteDesktopTlsVerifyRequested {
        prompt: TlsCertificateInfo,
        responder: oneshot::Sender<TlsTrustDecision>,
    },
    RemoteDesktopTlsLearned {
        profile_id: RemoteDesktopId,
        host: String,
        port: u16,
        transport: RemoteDesktopTransport,
        fingerprint_sha256: String,
    },
    RemoteDesktopTabStatusChanged {
        profile_id: RemoteDesktopId,
        status: TabStatus,
    },
    BackupCompleted {
        summary: BackupSummary,
        is_restore: bool,
    },
    BackupFailed(String),
    VaultStatusChanged {
        status: VaultUiStatus,
        initialized: bool,
        unlocked: bool,
        toast: Option<String>,
    },
    VaultSwitchSucceeded {
        settings: AppSettings,
        status: VaultUiStatus,
        initialized: bool,
        unlocked: bool,
        toast: String,
    },
    SyncTestFinished(DomainResult<()>),
    SyncConfigSaved {
        sync: SyncSettings,
        refresh_form: bool,
        toast: String,
    },
    SettingsSaved {
        kind: SettingsAckKind,
        settings: AppSettings,
    },
    SyncCompleted {
        report: SyncReport,
        silent: bool,
    },
    SyncFailed {
        error: DomainError,
        silent: bool,
    },
}

fn fallback_local_profile() -> LocalShellProfile {
    #[cfg(windows)]
    {
        LocalShellProfile {
            kind: LocalShellKind::Cmd,
            display_name: "Command Prompt".into(),
            program: "cmd.exe".into(),
            args: Vec::new(),
        }
    }
    #[cfg(not(windows))]
    {
        LocalShellProfile {
            kind: LocalShellKind::Sh,
            display_name: "sh".into(),
            program: "/bin/sh".into(),
            args: Vec::new(),
        }
    }
}

async fn discover_local_shells_async(override_program: Option<String>) -> ShellDiscovery {
    match tokio::task::spawn_blocking(move || {
        discover_local_shells_detailed(override_program.as_deref())
    })
    .await
    {
        Ok(discovery) => discovery,
        Err(err) => {
            tracing::warn!(error = %err, "local shell discovery task panicked");
            ShellDiscovery {
                profiles: vec![fallback_local_profile()],
                fallback_override: None,
            }
        }
    }
}

fn spawn_local_shell_discovery(
    services: AppServices,
    override_program: Option<String>,
    generation: u64,
    show_fallback_toast: bool,
) {
    drop(services.runtime.spawn(async move {
        let discovery = discover_local_shells_async(override_program).await;
        if services
            .ui_tx
            .send(UiEvent::LocalShellsDiscovered {
                generation,
                discovery,
                show_fallback_toast,
            })
            .is_err()
        {
            tracing::debug!("UI closed before local shell discovery finished");
        }
    }));
}

struct UiHostKeyVerifier {
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl HostKeyVerifier for UiHostKeyVerifier {
    fn verify<'a>(&'a self, prompt: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        let ui_tx = self.ui_tx.clone();
        Box::pin(async move {
            let (responder, receiver) = oneshot::channel();
            ui_tx
                .send(UiEvent::HostKeyPromptRequested { prompt, responder })
                .map_err(|_| DomainError::HostKeyRejected)?;
            receiver.await.map_err(|_| DomainError::HostKeyRejected)
        })
    }
}

/// Shared backend services injected into [`ToriiApp`].
#[derive(Clone)]
pub struct AppServices {
    pub runtime: AsyncRuntime,
    pub storage: StorageHandle,
    pub folders: SqliteFolderRepository,
    pub identities: SqliteIdentityRepository,
    pub servers: SqliteServerRepository,
    pub host_keys: SqliteHostKeyRepository,
    pub settings: SqliteSettingsRepository,
    pub persistent_store: Arc<SwitchablePersistentStore>,
    pub secrets: CompositeSecretStore,
    pub pool: SessionPool,
    pub forwards: SqlitePortForwardRepository,
    pub snippets: SqliteSnippetRepository,
    pub remote_desktops: SqliteRemoteDesktopRepository,
    pub sync_engine: Arc<SyncEngine>,
    pub sync_scheduler: AutoSyncScheduler,
    pub manual_sync_cancel: CancellationToken,
    pub manual_sync_tasks: TaskTracker,
    pub sync_cycle_lock: Arc<tokio::sync::Mutex<()>>,
    pub settings_lock: Arc<tokio::sync::Mutex<()>>,
    pub forward_manager: ForwardManager,
    pub snippet_runner: BatchSnippetRunner,
    pub transfer_queue: TransferQueue,
    pub local_ptys: LocalPtyRegistry,
    pub remote_desktops_registry: RemoteDesktopRegistry,
    pub ui_tx: mpsc::UnboundedSender<UiEvent>,
    pub recovery_notice: Option<DatabaseRecoveryNotice>,
}

impl AppServices {
    /// Construct wired backend services using Torii's platform local data directory.
    pub fn build(
        runtime: AsyncRuntime,
        storage: StorageHandle,
        initial_settings: &AppSettings,
        recovery_notice: Option<DatabaseRecoveryNotice>,
    ) -> (Self, mpsc::UnboundedReceiver<UiEvent>) {
        Self::build_with_data_dir(
            runtime,
            storage,
            &app_data_dir(),
            initial_settings,
            recovery_notice,
        )
    }

    /// Construct wired backend services against an explicit local vault directory.
    pub fn build_with_data_dir(
        runtime: AsyncRuntime,
        storage: StorageHandle,
        data_dir: &Path,
        initial_settings: &AppSettings,
        recovery_notice: Option<DatabaseRecoveryNotice>,
    ) -> (Self, mpsc::UnboundedReceiver<UiEvent>) {
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let folders = SqliteFolderRepository::new(storage.clone());
        let identities = SqliteIdentityRepository::new(storage.clone());
        let servers = SqliteServerRepository::new(storage.clone());
        let host_keys = SqliteHostKeyRepository::new(storage.clone());
        let settings = SqliteSettingsRepository::new(storage.clone());
        let local_vault = LocalVaultSecretStore::in_data_dir(data_dir);
        let persistent_store = {
            let _rt_guard = runtime.handle().enter();
            Arc::new(SwitchablePersistentStore::new(
                OsKeyringSecretStore::new(),
                local_vault,
                initial_settings.use_local_vault,
                initial_settings.local_vault_auto_lock_mins,
            ))
        };
        let secrets =
            CompositeSecretStore::new(persistent_store.clone(), SessionSecretCache::new());
        let verifier = Arc::new(UiHostKeyVerifier {
            ui_tx: ui_tx.clone(),
        });
        let pool_deps = PoolDependencies::new(
            Arc::new(servers.clone()),
            Arc::new(identities.clone()),
            Arc::new(secrets.clone()),
            Arc::new(host_keys.clone()),
            verifier,
        )
        .with_url_launcher(Arc::new(OsUrlLauncher));
        let pool = SessionPool::new(pool_deps);
        let forwards = SqlitePortForwardRepository::new(storage.clone());
        let snippets = SqliteSnippetRepository::new(storage.clone());
        let remote_desktops = SqliteRemoteDesktopRepository::new(storage.clone());
        let sync_engine = Arc::new(SyncEngine::new());
        let sync_scheduler = AutoSyncScheduler::new();
        let sync_cycle_lock = Arc::new(tokio::sync::Mutex::new(()));
        let settings_lock = Arc::new(tokio::sync::Mutex::new(()));
        let forward_manager = ForwardManager::new(pool.clone(), Arc::new(forwards.clone()));
        let snippet_runner = BatchSnippetRunner::new(pool.clone());
        let local_ptys = LocalPtyRegistry::new();
        let remote_desktops_registry = RemoteDesktopRegistry::new();

        (
            Self {
                runtime,
                storage,
                folders,
                identities,
                servers,
                host_keys,
                settings,
                persistent_store,
                secrets,
                pool,
                forwards,
                snippets,
                remote_desktops,
                sync_engine,
                sync_scheduler,
                manual_sync_cancel: CancellationToken::new(),
                manual_sync_tasks: TaskTracker::new(),
                sync_cycle_lock,
                settings_lock,
                forward_manager,
                snippet_runner,
                transfer_queue: TransferQueue::new(),
                local_ptys,
                remote_desktops_registry,
                ui_tx,
                recovery_notice,
            },
            ui_rx,
        )
    }

    pub async fn remote_file_store(
        &self,
        server_id: ServerId,
        cancel: CancellationToken,
    ) -> DomainResult<SftpFileStore> {
        let session = self.pool.acquire(server_id, cancel.clone()).await?;
        SftpFileStore::open(&session, cancel).await
    }
}

/// Root GPUI view orchestrating navigation, persistence, SSH sessions, and modals.
pub struct ToriiApp {
    services: AppServices,
    state: AppState,
    i18n: I18n,
    quick_connect: QuickConnectForm,
    server_form: ServerEditorForm,
    identity_form: IdentityEditorForm,
    remote_desktop_form: RemoteDesktopForm,
    settings_form: SettingsForm,
    search_input: Entity<InputState>,
    servers_search_input: Entity<InputState>,
    palette_input: Entity<InputState>,
    ssh_password_username_input: Entity<InputState>,
    ssh_password_input: Entity<InputState>,
    ssh_password_prompt_synced_id: Option<u64>,
    palette_scroll_handle: ScrollHandle,
    root_focus_handle: FocusHandle,
    _input_subs: Vec<Subscription>,
    terminal_views: HashMap<u64, Entity<TerminalView>>,
    file_views: HashMap<(u64, PaneId), Entity<FileTransferView>>,
    editor_views: HashMap<(u64, PaneId), Entity<RemoteEditorView>>,
    monitor_views: HashMap<(u64, PaneId), Entity<MonitorView>>,
    remote_desktop_views: HashMap<(u64, PaneId), Entity<RemoteDesktopView>>,
    monitor_handles: HashMap<(u64, PaneId), MonitorControllerHandle>,
    monitor_pending: HashSet<(u64, PaneId)>,
    monitor_acquire_cancels: HashMap<(u64, PaneId), CancellationToken>,
    monitor_generations: HashMap<(u64, PaneId), u64>,
    next_monitor_generation: u64,
    monitor_auto_paused: HashSet<(u64, PaneId)>,
    local_shells: Vec<LocalShellProfile>,
    local_shell_discovery_gen: u64,
    transfer_drawer: TransferDrawer,
    pending_editor_open: Vec<(u64, PaneId, RemotePath)>,
    port_forward_view: Entity<PortForwardView>,
    snippets_view: Entity<SnippetsView>,
    quick_snippets_drawer: Entity<QuickSnippetsDrawer>,
    appearance_save_seq: u64,
    vault_autolock_save_seq: u64,
    last_toast_seq: u64,
    last_toast_text: Option<String>,
    installed_fonts: Vec<String>,
}

impl Drop for ToriiApp {
    fn drop(&mut self) {
        for tab in &self.state.tabs {
            tab.cancel.cancel();
        }
        for cancel in self.monitor_acquire_cancels.values() {
            cancel.cancel();
        }
        for handle in self.monitor_handles.values() {
            handle.cancel();
        }
    }
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl ToriiApp {
    /// Initialize the desktop root view, form entities, and background UI event pump.
    pub fn new(
        services: AppServices,
        mut ui_rx: mpsc::UnboundedReceiver<UiEvent>,
        initial_settings: AppSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        apply_ui_theme(initial_settings.ui_theme, window, cx);
        let i18n = I18n::new(initial_settings.ui_locale);

        let quick_connect = QuickConnectForm {
            command: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("home", "command_placeholder").to_string())
            }),
        };
        let ssh_password_username_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n.text("servers", "username").to_string())
        });
        let ssh_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(i18n.text("servers", "password_label").to_string())
        });

        let server_form = ServerEditorForm {
            folder_name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("servers", "folder_name").to_string())
            }),
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("servers", "server_name").to_string())
            }),
            host: cx.new(|cx| {
                InputState::new(window, cx).placeholder(i18n.text("servers", "host").to_string())
            }),
            port: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value("22")
                    .placeholder(i18n.text("servers", "port").to_string())
            }),
            username: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("servers", "username").to_string())
            }),
            secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("servers", "password_label").to_string())
            }),
            private_key: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(4, 8)
                    .placeholder(i18n.text("servers", "private_key_label").to_string())
            }),
            passphrase: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("servers", "passphrase_label").to_string())
            }),
            cf_hostname: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("servers", "cf_hostname").to_string())
            }),
            cf_client_id: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("servers", "cf_client_id").to_string())
            }),
            cf_client_secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("servers", "cf_client_secret").to_string())
            }),
            selected_folder_id: None,
            selected_identity_id: None,
            auth_method: AuthMethod::Password,
            transport_choice: ServerTransportChoice::DirectTcp,
            jump_server_id: None,
            session_only_secret: false,
        };

        let identity_form = IdentityEditorForm {
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("identities", "identity_name").to_string())
            }),
            username: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("identities", "username").to_string())
            }),
            secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("servers", "password_label").to_string())
            }),
            private_key: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(4, 8)
                    .placeholder(i18n.text("servers", "private_key_label").to_string())
            }),
            passphrase: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("servers", "passphrase_label").to_string())
            }),
            auth_method: AuthMethod::Password,
        };

        let remote_desktop_form = RemoteDesktopForm::new(&i18n, window, cx);
        let settings_search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("settings", "search_placeholder").to_string())
        });
        let settings_search_sub = cx.subscribe(&settings_search, |_app, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let installed_fonts = cx.text_system().all_font_names();
        let (font_options, font_selected_row) = build_terminal_font_dropdown_list(
            &installed_fonts,
            &initial_settings.terminal.font_family,
            i18n.text("settings", "font_badge_builtin"),
        );
        let font_selected_ix = font_selected_row.map(|row| IndexPath::default().row(row));
        let settings_form = SettingsForm {
            search: settings_search,
            font_family: cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(font_options),
                    font_selected_ix,
                    window,
                    cx,
                )
                .searchable(true)
            }),
            font_size: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(format!("{:.1}", initial_settings.terminal.font_size))
            }),
            scrollback_lines: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(initial_settings.terminal.scrollback_lines.to_string())
            }),
            local_shell_program: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(
                        initial_settings
                            .terminal
                            .local_shell_program
                            .clone()
                            .unwrap_or_default(),
                    )
                    .placeholder(i18n.text("settings", "local_shell_placeholder").to_string())
            }),
            backup: BackupForm::new(&i18n, window, cx),
            vault: VaultForm::new(
                &i18n,
                initial_settings.local_vault_auto_lock_mins,
                window,
                cx,
            ),
            sync: SyncForm::new(&i18n, &initial_settings.sync, window, cx),
        };

        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("terminal", "search_placeholder").to_string())
        });

        let initial_local_shell = initial_settings.terminal.local_shell_program.clone();
        let discovered_local_shells = vec![fallback_local_profile()];
        let initial_sync_settings = initial_settings.sync.clone();
        let mut state = AppState {
            settings: initial_settings,
            db_recovery_path: services
                .recovery_notice
                .as_ref()
                .map(|notice| notice.quarantine_path.display().to_string()),
            keyring_unavailable_notice: false,
            vault_status: if services.persistent_store.uses_local_vault() {
                VaultUiStatus::Locked
            } else {
                VaultUiStatus::Disabled
            },
            ..AppState::default()
        };
        if let Some(backup_path) = state.db_recovery_path.clone() {
            state.set_toast(
                ToastTone::Warning,
                i18n.format("app", "db_recovered_banner", &[("path", &backup_path)]),
            );
        }

        let vault_store = services.persistent_store.clone();
        let vault_updates = services.ui_tx.clone();
        let vault_cancel = services.manual_sync_cancel.clone();
        services.runtime.spawn(async move {
            let mut previous = None;
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                tokio::select! {
                    _ = vault_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        if !vault_store.uses_local_vault() { previous = None; continue; }
                        match vault_store.local_vault_flags().await {
                            Ok(flags @ (initialized, unlocked)) => {
                                if previous != Some(flags) {
                                    previous = Some(flags);
                                    let status = if !initialized { VaultUiStatus::Uninitialized } else if unlocked { VaultUiStatus::Unlocked } else { VaultUiStatus::Locked };
                                    if vault_updates.send(UiEvent::VaultStatusChanged { status, initialized, unlocked, toast: None }).is_err() { break; }
                                }
                            }
                            Err(err) => tracing::debug!(error = %err, "could not refresh local vault status"),
                        }
                    }
                }
            }
        });

        // Probe OS keyring availability and local shells off the UI thread.
        let probe_tx = services.ui_tx.clone();
        services.runtime.spawn(async move {
            let available = tokio::task::spawn_blocking(OsKeyringSecretStore::is_available)
                .await
                .unwrap_or(false);
            drop(probe_tx.send(UiEvent::KeyringStatus(available)));
        });
        let initial_discovery_gen = 1u64;
        spawn_local_shell_discovery(
            services.clone(),
            initial_local_shell,
            initial_discovery_gen,
            true,
        );

        // Start background UI event consumer on GPUI's foreground executor.
        cx.spawn(async move |this, cx| {
            while let Some(event) = ui_rx.recv().await {
                let outcome = this.update(cx, |app, cx| {
                    app.handle_ui_event(event, cx);
                });
                if outcome.is_err() {
                    break;
                }
            }
        })
        .detach();

        let port_forward_view =
            cx.new(|cx| PortForwardView::new(services.clone(), i18n.clone(), window, cx));
        let snippets_view =
            cx.new(|cx| SnippetsView::new(services.clone(), i18n.clone(), window, cx));
        let app_weak_for_drawer = cx.entity().downgrade();
        let quick_snippets_drawer = cx.new(|cx| {
            let close_weak = app_weak_for_drawer.clone();
            let manager_weak = app_weak_for_drawer;
            QuickSnippetsDrawer::new(
                services.clone(),
                i18n.clone(),
                Rc::new(move |window, app_cx| {
                    drop(close_weak.update(app_cx, |app, inner_cx| {
                        app.state.terminal_snippets_open = false;
                        app.focus_active_terminal_if_workspace(window, inner_cx);
                        inner_cx.notify();
                    }));
                }),
                Rc::new(move |_window, app_cx| {
                    drop(manager_weak.update(app_cx, |app, inner_cx| {
                        app.state.navigate_to(NavSection::Snippets);
                        app.sync_monitor_visibility(inner_cx);
                        inner_cx.notify();
                    }));
                }),
                window,
                cx,
            )
        });
        let port_forward_obs = cx.observe(&port_forward_view, |_app, _view, cx| cx.notify());
        let snippets_obs = cx.observe(&snippets_view, |_app, _view, cx| cx.notify());
        let quick_snippets_obs = cx.observe(&quick_snippets_drawer, |_app, _view, cx| cx.notify());
        let palette_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("palette", "placeholder_command").to_string())
        });
        let servers_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("servers", "search_placeholder").to_string())
        });
        let palette_sub = cx.subscribe(&palette_input, |app, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                app.state.palette_selected = 0;
                app.palette_scroll_handle.scroll_to_item(0);
                cx.notify();
            }
        });
        let qc_cmd_sub = cx.subscribe_in(
            &quick_connect.command,
            window,
            |app, _input, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => app.handle_quick_connect(window, cx),
                _ => {}
            },
        );
        let ssh_pw_user_sub = cx.subscribe_in(
            &ssh_password_username_input,
            window,
            |app, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    app.submit_ssh_password_prompt(window, cx);
                }
            },
        );
        let ssh_pw_sub = cx.subscribe_in(
            &ssh_password_input,
            window,
            |app, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    app.submit_ssh_password_prompt(window, cx);
                }
            },
        );
        let srv_search_sub = cx.subscribe(&servers_search_input, |_app, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let font_family_sub = cx.subscribe_in(
            &settings_form.font_family,
            window,
            |app, _select, event, window, cx| {
                if let SelectEvent::Confirm(Some(family)) = event {
                    app.handle_select_terminal_font(family.clone(), window, cx);
                }
            },
        );
        let font_size_sub = cx.subscribe_in(
            &settings_form.font_size,
            window,
            |app, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    app.handle_save_terminal_settings(window, cx);
                }
            },
        );
        let scrollback_sub = cx.subscribe_in(
            &settings_form.scrollback_lines,
            window,
            |app, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    app.handle_save_terminal_settings(window, cx);
                }
            },
        );
        let window_activation_sub = cx.observe_window_activation(window, |app, window, cx| {
            if window.is_window_active() {
                gpui_kit::base::apply_system_reduce_motion(cx);
            } else {
                app.cancel_ctrl_hint(cx);
            }
        });
        let root_focus_handle = cx.focus_handle();
        let app = Self {
            services,
            state,
            i18n,
            quick_connect,
            server_form,
            identity_form,
            remote_desktop_form,
            settings_form,
            search_input,
            servers_search_input,
            palette_input,
            ssh_password_username_input,
            ssh_password_input,
            ssh_password_prompt_synced_id: None,
            palette_scroll_handle: ScrollHandle::new(),
            root_focus_handle,
            _input_subs: vec![
                palette_sub,
                qc_cmd_sub,
                ssh_pw_user_sub,
                ssh_pw_sub,
                srv_search_sub,
                settings_search_sub,
                font_family_sub,
                font_size_sub,
                scrollback_sub,
                port_forward_obs,
                snippets_obs,
                quick_snippets_obs,
                window_activation_sub,
            ],
            terminal_views: HashMap::new(),
            file_views: HashMap::new(),
            editor_views: HashMap::new(),
            monitor_views: HashMap::new(),
            remote_desktop_views: HashMap::new(),
            monitor_handles: HashMap::new(),
            monitor_pending: HashSet::new(),
            monitor_acquire_cancels: HashMap::new(),
            monitor_generations: HashMap::new(),
            next_monitor_generation: 0,
            monitor_auto_paused: HashSet::new(),
            local_shells: discovered_local_shells,
            local_shell_discovery_gen: initial_discovery_gen,
            transfer_drawer: TransferDrawer::default(),
            pending_editor_open: Vec::new(),
            port_forward_view,
            snippets_view,
            quick_snippets_drawer,
            appearance_save_seq: 0,
            vault_autolock_save_seq: 0,
            last_toast_seq: 0,
            last_toast_text: None,
            installed_fonts,
        };
        app.services.sync_scheduler.reconfigure(
            &app.services.runtime,
            app.services.clone(),
            app.services.persistent_store.clone(),
            initial_sync_settings,
        );
        app.reload_data();
        app.refresh_vault_status_async();
        app
    }

    fn reload_data(&self) {
        Self::spawn_reload_data(self.services.clone());
    }

    async fn load_snapshot(
        services: &AppServices,
    ) -> (
        Vec<Folder>,
        Vec<ServerProfile>,
        Vec<Identity>,
        Option<AppSettings>,
    ) {
        let folders = match services.folders.list().await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load folders");
                Vec::new()
            }
        };
        let servers = match services.servers.list().await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load servers");
                Vec::new()
            }
        };
        let identities = match services.identities.list().await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load identities");
                Vec::new()
            }
        };
        let settings = match services.settings.load().await {
            Ok(cfg) => Some(cfg),
            Err(err) => {
                // Preserve the failure: substituting defaults would silently flip
                // vault routing and sync configuration the user actually saved.
                tracing::warn!(error = %err, "failed to load settings");
                None
            }
        };
        (folders, servers, identities, settings)
    }

    fn spawn_reload_data(services: AppServices) {
        let runtime = services.runtime.clone();
        runtime.spawn(async move {
            // Hold the settings lock from load through send so a concurrent
            // vault-switch or sync-config commit cannot interleave a stale
            // snapshot after its own commit event.
            let _settings_guard = services.settings_lock.lock().await;
            let (folders, servers, identities, settings) = Self::load_snapshot(&services).await;
            let host_keys = match services.host_keys.list().await {
                Ok(list) => list,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load host keys");
                    Vec::new()
                }
            };
            let remote_desktops = match services.remote_desktops.list().await {
                Ok(list) => list,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load remote desktop profiles");
                    Vec::new()
                }
            };
            let snippets = match services.snippets.list().await {
                Ok(list) => list,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load snippets");
                    Vec::new()
                }
            };
            let port_forwards = match services.forwards.list().await {
                Ok(list) => list,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load port forwards");
                    Vec::new()
                }
            };
            let vault_status = services
                .persistent_store
                .status()
                .await
                .unwrap_or(VaultUiStatus::Disabled);
            let (vault_initialized, vault_unlocked) = services
                .persistent_store
                .local_vault_flags()
                .await
                .unwrap_or((false, false));
            drop(services.ui_tx.send(UiEvent::DataLoaded {
                folders,
                servers,
                identities,
                host_keys,
                remote_desktops,
                snippets,
                port_forwards,
                settings,
                vault_status,
                vault_initialized,
                vault_unlocked,
            }));
        });
    }

    fn handle_ui_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        match event {
            UiEvent::DataLoaded {
                folders,
                servers,
                identities,
                host_keys,
                remote_desktops,
                snippets,
                port_forwards,
                settings,
                vault_status,
                vault_initialized,
                vault_unlocked,
            } => {
                self.state.folders = folders;
                self.state.servers = servers;
                self.state.identities = identities;
                self.state.host_keys = host_keys;
                self.state.remote_desktops = remote_desktops;
                self.state.snippets = snippets;
                self.state.port_forwards = port_forwards;
                self.state.vault_status = vault_status;
                self.state.local_vault_initialized = vault_initialized;
                self.state.local_vault_unlocked = vault_unlocked;
                // On settings-load failure keep the current settings, vault routing,
                // auto-lock timeout, and scheduler configuration untouched.
                if let Some(settings) = settings {
                    let shell_changed = self.state.settings.terminal.local_shell_program
                        != settings.terminal.local_shell_program;
                    let local_shell = settings.terminal.local_shell_program.clone();
                    let sync_changed = self.state.settings.sync != settings.sync;
                    let settings_changed = self.state.settings.terminal != settings.terminal
                        || self.state.settings.monitor != settings.monitor
                        || self.state.settings.ui_locale != settings.ui_locale
                        || self.state.settings.ui_theme != settings.ui_theme
                        || self.state.settings.local_vault_auto_lock_mins
                            != settings.local_vault_auto_lock_mins;
                    let monitor_changed = self.state.settings.monitor != settings.monitor;
                    if settings_changed {
                        self.state.settings_refresh_form = true;
                    }
                    {
                        let _rt_guard = self.services.runtime.handle().enter();
                        self.services
                            .persistent_store
                            .set_use_local_vault(settings.use_local_vault);
                        self.services
                            .persistent_store
                            .set_auto_lock_mins(settings.local_vault_auto_lock_mins);
                    }
                    self.state.settings = settings;
                    self.i18n.set_locale(self.state.settings.ui_locale);
                    if monitor_changed {
                        let interval_secs = self.state.settings.monitor.interval_secs;
                        for view in self.monitor_views.values() {
                            view.update(cx, |view, cx| view.set_interval(interval_secs, cx));
                        }
                        for handle in self.monitor_handles.values() {
                            handle.set_interval(interval_secs);
                        }
                    }
                    if sync_changed {
                        self.state.sync_refresh_form = true;
                        self.services.sync_scheduler.reconfigure(
                            &self.services.runtime,
                            self.services.clone(),
                            self.services.persistent_store.clone(),
                            self.state.settings.sync.clone(),
                        );
                    }
                    if shell_changed {
                        self.local_shell_discovery_gen =
                            self.local_shell_discovery_gen.wrapping_add(1);
                        spawn_local_shell_discovery(
                            self.services.clone(),
                            local_shell,
                            self.local_shell_discovery_gen,
                            true,
                        );
                    }
                }
                self.refresh_workflow_context(cx);
            }
            UiEvent::ServerSaved {
                folders,
                servers,
                identities,
                settings,
                connect_after_save,
            } => {
                self.state.folders = folders;
                self.state.servers = servers;
                self.state.identities = identities;
                if let Some(settings) = settings {
                    self.state.settings = settings;
                    self.i18n.set_locale(self.state.settings.ui_locale);
                }
                self.state.clear_server_form = true;
                self.state.server_editor_open = false;
                self.state.editing_server_id = None;
                if let Some(server_id) = connect_after_save {
                    self.state.pending_connect_server_id = Some(server_id);
                }
                self.refresh_workflow_context(cx);
            }
            UiEvent::IdentitySaved {
                folders,
                servers,
                identities,
                settings,
            } => {
                self.state.folders = folders;
                self.state.servers = servers;
                self.state.identities = identities;
                if let Some(settings) = settings {
                    self.state.settings = settings;
                    self.i18n.set_locale(self.state.settings.ui_locale);
                }
                self.state.clear_identity_form = true;
                self.state.identity_editor_open = false;
                self.refresh_workflow_context(cx);
            }
            UiEvent::FolderSaved {
                folders,
                servers,
                identities,
                settings,
            } => {
                self.state.folders = folders;
                self.state.servers = servers;
                self.state.identities = identities;
                if let Some(settings) = settings {
                    self.state.settings = settings;
                    self.i18n.set_locale(self.state.settings.ui_locale);
                }
                self.state.renaming_folder_id = None;
                self.state.folder_modal_open = false;
                self.state.clear_folder_form = true;
                self.refresh_workflow_context(cx);
            }
            UiEvent::HostKeyPromptRequested { prompt, responder } => {
                self.state
                    .pending_host_keys
                    .push_back(PendingHostKeyDialog {
                        prompt,
                        responder: Some(responder),
                    });
            }
            UiEvent::QuickConnectPasswordRequired {
                tab_id,
                profile,
                retry_after_password,
            } => {
                if self.state.tabs.iter().any(|tab| tab.id == tab_id) {
                    let error_message = retry_after_password
                        .then(|| self.i18n.text("ssh_auth", "retry_failed_hint").to_string());
                    self.state
                        .queue_ssh_password_prompt(tab_id, profile, error_message);
                }
            }
            UiEvent::TabStatusChanged { tab_id, status } => {
                self.state.set_tab_status(tab_id, status.clone());
                if status == TabStatus::Connected
                    && let Some(server_id) = self
                        .state
                        .tabs
                        .iter()
                        .find(|tab| tab.id == tab_id)
                        .and_then(|tab| tab.target.remote_server_id())
                {
                    self.on_remote_connected(server_id, cx);
                }
            }
            UiEvent::TabTitleChanged { tab_id, title } => {
                self.state.set_tab_title(tab_id, title);
            }
            UiEvent::TerminalDirty { tab_id } => {
                // Only repaint the dirty terminal pane when it is actually mounted on screen;
                // never trigger a full root `ToriiApp::render` rebuild on PTY output bursts.
                if is_terminal_visible(
                    self.state.active_section,
                    self.state.active_tab_id,
                    &self.state.workspace_layouts,
                    tab_id,
                ) && let Some(view) = self.terminal_views.get(&tab_id)
                {
                    view.update(cx, |_, view_cx| view_cx.notify());
                }
                return;
            }
            UiEvent::WriteClipboard(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            UiEvent::ReadClipboardForTerminal { tab_id } => {
                let clipboard_text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                if clipboard_text.len() > terminal::MAX_OSC52_DECODED_BYTES {
                    tracing::debug!(
                        bytes = clipboard_text.len(),
                        cap = terminal::MAX_OSC52_DECODED_BYTES,
                        "ignored oversized clipboard payload for OSC 52 read"
                    );
                } else if let Some(tab) = self.state.tabs.iter().find(|item| item.id == tab_id)
                    && let Ok(guard) = tab.engine.lock()
                    && let Some(response) = guard.format_osc52_read_response(&clipboard_text)
                {
                    drop(tab.input_tx.send(TerminalInputCommand::Bytes(response)));
                }
            }
            UiEvent::NavigateTo(section) => {
                self.navigate_to_section(section, None, cx);
            }
            UiEvent::KnownHostsImported(summary) => {
                let imported = summary.imported.to_string();
                let revoked = summary.revoked.to_string();
                let existing = summary.skipped_existing.to_string();
                let comments = summary.skipped_comments.to_string();
                let unsupported = summary.skipped_unsupported.to_string();
                let message = self.i18n.format(
                    "identities",
                    "import_summary",
                    &[
                        ("imported", &imported),
                        ("revoked", &revoked),
                        ("existing", &existing),
                        ("comments", &comments),
                        ("unsupported", &unsupported),
                    ],
                );
                self.state.last_import_summary = Some(summary);
                self.state.set_toast(ToastTone::Success, message);
                Self::spawn_reload_data(self.services.clone());
            }
            UiEvent::KeyringStatus(available) => {
                self.state.keyring_unavailable_notice = !available;
                if !available {
                    self.server_form.session_only_secret = true;
                    if self.state.toast_message.is_none() {
                        self.state.set_toast(
                            ToastTone::Warning,
                            self.i18n
                                .text("app", "keyring_unavailable_notice")
                                .to_string(),
                        );
                    }
                }
            }
            UiEvent::KeyringUnavailable(message) => {
                self.state.keyring_unavailable_notice = true;
                self.server_form.session_only_secret = true;
                self.state.set_toast(ToastTone::Warning, message);
            }
            UiEvent::Toast(message) => {
                let tone = infer_toast_tone(&message);
                self.state.set_toast(tone, message);
            }
            UiEvent::StatusToast { tone, message } => {
                self.state.set_toast(tone, message);
            }
            UiEvent::OpenRemoteEditor {
                workspace_id,
                pane_id,
                path,
            } => {
                self.pending_editor_open.push((workspace_id, pane_id, path));
            }
            UiEvent::Transfer { label, event } => self.transfer_drawer.apply(label, event),
            UiEvent::MonitorControllerReady {
                workspace_id,
                pane_id,
                generation,
                handle,
            } => {
                let key = (workspace_id, pane_id);
                if self.monitor_generations.get(&key) != Some(&generation) {
                    handle.cancel();
                    return;
                }
                self.monitor_pending.remove(&key);
                self.monitor_acquire_cancels.remove(&key);
                let pane_exists = self
                    .state
                    .workspace_layouts
                    .get(&workspace_id)
                    .and_then(|layout| layout.root.pane(pane_id))
                    .is_some();
                if pane_exists && self.monitor_views.contains_key(&key) {
                    if let Some(previous) = self.monitor_handles.insert(key, handle.clone()) {
                        previous.cancel();
                    }
                    if let Some(view) = self.monitor_views.get(&key).cloned() {
                        view.update(cx, |view, _cx| view.set_handle(handle));
                    }
                    self.sync_monitor_visibility(cx);
                } else {
                    handle.cancel();
                }
            }
            UiEvent::MonitorEvent {
                workspace_id,
                pane_id,
                generation,
                event,
            } => {
                let key = (workspace_id, pane_id);
                if self.monitor_generations.get(&key) != Some(&generation) {
                    return;
                }
                if matches!(event.phase, domain::model::MonitorPhase::Failed { .. }) {
                    self.monitor_pending.remove(&key);
                    self.monitor_acquire_cancels.remove(&key);
                }
                if let Some(sample) = event.sample.clone()
                    && let Some(server_id) = self
                        .state
                        .workspace_tabs
                        .iter()
                        .find(|tab| tab.id == workspace_id)
                        .and_then(|tab| tab.target.remote_server_id())
                {
                    self.state.latest_monitor_samples.insert(server_id, sample);
                }
                if let Some(view) = self.monitor_views.get(&key).cloned() {
                    let prev_phase = view.read(cx).phase().clone();
                    if prev_phase != event.phase {
                        match &event.phase {
                            domain::model::MonitorPhase::Failed { message } => {
                                self.state.set_toast(
                                    ToastTone::Error,
                                    self.i18n.format(
                                        "monitor",
                                        "failed_message",
                                        &[("message", message)],
                                    ),
                                );
                            }
                            domain::model::MonitorPhase::Unavailable { .. } => {
                                self.state.set_toast(
                                    ToastTone::Warning,
                                    self.i18n.text("monitor", "unavailable_message").to_string(),
                                );
                            }
                            _ => {}
                        }
                    }
                    view.update(cx, |view, cx| view.apply_event(*event, cx));
                }
            }
            UiEvent::LocalShellsDiscovered {
                generation,
                discovery,
                show_fallback_toast,
            } => {
                if generation != self.local_shell_discovery_gen {
                    return;
                }
                self.local_shells = if discovery.profiles.is_empty() {
                    vec![fallback_local_profile()]
                } else {
                    discovery.profiles
                };
                if show_fallback_toast && let Some(program) = discovery.fallback_override {
                    self.state.set_toast(
                        ToastTone::Warning,
                        self.i18n.format(
                            "local",
                            "shell_fallback_notice",
                            &[("program", &program)],
                        ),
                    );
                }
            }
            UiEvent::SendSnippetToTerminal(text) => {
                if let Some(id) = self.state.active_terminal_id()
                    && self
                        .state
                        .tabs
                        .iter()
                        .any(|tab| tab.id == id && tab.status == TabStatus::Connected)
                {
                    self.state.active_section = NavSection::Workspace;
                    self.sync_monitor_visibility(cx);
                    self.handle_snippet_terminal_run(id, text, cx);
                    if self.state.pending_pastes.is_empty() {
                        self.state.pending_focus_terminal = true;
                    }
                } else {
                    self.state.set_toast(
                        ToastTone::Warning,
                        self.i18n.text("snippets", "no_active_terminal").to_string(),
                    );
                }
            }
            UiEvent::SnippetsChanged => {
                self.snippets_view
                    .update(cx, |view, view_cx| view.reload_snippets(view_cx));
                let repo = self.services.snippets.clone();
                let ui_tx = self.services.ui_tx.clone();
                self.services.runtime.spawn(async move {
                    match repo.list().await {
                        Ok(list) => {
                            if ui_tx.send(UiEvent::SnippetsLoaded(list)).is_err() {
                                tracing::debug!("UI closed before reloaded snippets arrived");
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to reload snippets list");
                        }
                    }
                });
            }
            UiEvent::SnippetsLoaded(snippets) => {
                self.state.snippets = snippets.clone();
                self.quick_snippets_drawer
                    .update(cx, |view, view_cx| view.set_snippets(snippets, view_cx));
            }
            UiEvent::RemoteDesktopProfilesUpdated(profiles) => {
                self.state.remote_desktops = profiles;
                self.refresh_workflow_context(cx);
            }
            UiEvent::RemoteDesktopSaveSucceeded {
                profiles,
                saved_id,
                toast,
                connect_after_save,
            } => {
                self.state.remote_desktops = profiles;
                self.state.set_toast(ToastTone::Success, toast);
                if self.state.editing_remote_desktop_id.is_none()
                    || self.state.editing_remote_desktop_id == Some(saved_id)
                {
                    self.state.editing_remote_desktop_id = None;
                    self.state.remote_desktop_editor_open = false;
                    self.state.clear_remote_desktop_form = true;
                }
                if connect_after_save {
                    self.state.pending_connect_remote_desktop_id = Some(saved_id);
                }
                self.refresh_workflow_context(cx);
            }
            UiEvent::RemoteDesktopTlsVerifyRequested { prompt, responder } => {
                let id = self.state.allocate_tls_prompt_id();
                self.state
                    .pending_tls_verify
                    .push_back(PendingTlsVerifyDialog {
                        id,
                        prompt,
                        responder: Some(responder),
                    });
            }
            UiEvent::RemoteDesktopTlsLearned {
                profile_id,
                host,
                port,
                transport,
                fingerprint_sha256,
            } => {
                self.handle_tls_learned(profile_id, host, port, transport, fingerprint_sha256, cx);
            }
            UiEvent::RemoteDesktopTabStatusChanged { profile_id, status } => {
                self.handle_remote_desktop_tab_status(profile_id, status);
            }
            UiEvent::BackupCompleted {
                summary,
                is_restore,
            } => {
                self.state.backup_ui.in_progress = false;
                self.state.backup_ui.last_error = None;
                self.state.backup_ui.last_is_restore = is_restore;
                let s = summary.servers.to_string();
                let i = summary.identities.to_string();
                let rd = summary.remote_desktops.to_string();
                let sec = summary.secrets.to_string();
                let key = if is_restore {
                    "restore_success"
                } else {
                    "export_success"
                };
                self.state.set_toast(
                    ToastTone::Success,
                    self.i18n.format(
                        "backup",
                        key,
                        &[
                            ("servers", &s),
                            ("identities", &i),
                            ("remote_desktops", &rd),
                            ("secrets", &sec),
                        ],
                    ),
                );
                self.state.backup_ui.last_summary = Some(summary);
            }
            UiEvent::BackupFailed(message) => {
                self.state.backup_ui.in_progress = false;
                self.state.backup_ui.last_error = Some(message.clone());
                self.state.set_toast(ToastTone::Error, message);
            }
            UiEvent::VaultStatusChanged {
                status,
                initialized,
                unlocked,
                toast,
            } => {
                self.state.vault_status = status;
                self.state.local_vault_initialized = initialized;
                self.state.local_vault_unlocked = unlocked;
                if let Some(msg) = toast {
                    let tone = infer_toast_tone(&msg);
                    self.state.set_toast(tone, msg);
                }
            }
            UiEvent::VaultSwitchSucceeded {
                settings,
                status,
                initialized,
                unlocked,
                toast,
            } => {
                self.state.settings = settings;
                self.state.vault_status = status;
                self.state.local_vault_initialized = initialized;
                self.state.local_vault_unlocked = unlocked;
                self.state.set_toast(ToastTone::Success, toast);
                self.refresh_workflow_context(cx);
            }
            UiEvent::SyncTestFinished(result) => {
                self.state.sync_ui.in_progress = false;
                self.state.sync_ui.testing = false;
                match result {
                    Ok(()) => {
                        self.state.sync_ui.last_error = None;
                        self.state.set_toast(
                            ToastTone::Success,
                            self.i18n.text("sync", "test_success").to_string(),
                        );
                    }
                    Err(err) => {
                        if matches!(err, DomainError::VaultLocked) {
                            self.state.vault_status = VaultUiStatus::Locked;
                            self.state.local_vault_unlocked = false;
                        }
                        let msg = err.to_string();
                        self.state.sync_ui.last_error = Some(msg.clone());
                        self.state.set_toast(ToastTone::Error, msg);
                    }
                }
            }
            UiEvent::SyncConfigSaved {
                sync,
                refresh_form,
                toast,
            } => {
                self.state.settings.sync = sync;
                if refresh_form {
                    self.state.sync_refresh_form = true;
                }
                self.state.set_toast(ToastTone::Success, toast);
                self.refresh_workflow_context(cx);
            }
            UiEvent::SettingsSaved { kind, settings } => {
                apply_settings_save_ack(
                    &mut self.state.settings,
                    self.appearance_save_seq,
                    self.vault_autolock_save_seq,
                    kind,
                    &settings,
                );
                self.i18n.set_locale(self.state.settings.ui_locale);
                self.refresh_workflow_context(cx);
            }
            UiEvent::SyncCompleted { report, silent } => {
                if !silent {
                    self.state.sync_ui.in_progress = false;
                    self.state.sync_ui.testing = false;
                }
                self.state.sync_ui.last_error = None;
                let up = report.uploaded.to_string();
                let down = report.downloaded.to_string();
                let del = report.deleted.to_string();
                let conf = report.conflicts_resolved.to_string();
                let pr = report.pruned_tombstones.to_string();
                self.state.sync_ui.last_report = Some(report);
                if !silent {
                    self.state.set_toast(
                        ToastTone::Success,
                        self.i18n.format(
                            "sync",
                            "last_report",
                            &[
                                ("uploaded", &up),
                                ("downloaded", &down),
                                ("deleted", &del),
                                ("conflicts", &conf),
                                ("pruned", &pr),
                            ],
                        ),
                    );
                }
                Self::spawn_reload_data(self.services.clone());
            }
            UiEvent::SyncFailed { error, silent } => {
                if !silent {
                    self.state.sync_ui.in_progress = false;
                    self.state.sync_ui.testing = false;
                }
                if matches!(error, DomainError::VaultLocked) {
                    self.state.vault_status = VaultUiStatus::Locked;
                    self.state.local_vault_unlocked = false;
                }
                if !silent
                    && let DomainError::SyncRebootstrapRequired {
                        last_sync_at_ms,
                        tombstone_horizon_ms,
                    } = error
                {
                    self.state.pending_rebootstrap_sync = Some(PendingRebootstrapSyncDialog {
                        stale_history: Some((last_sync_at_ms, tombstone_horizon_ms)),
                    });
                }
                let msg = error.to_string();
                self.state.sync_ui.last_error = Some(msg.clone());
                if !silent {
                    self.state.set_toast(ToastTone::Error, msg);
                }
            }
        }
        cx.notify();
    }

    fn refresh_input_placeholders(&self, window: &mut Window, cx: &mut Context<Self>) {
        let i18n = &self.i18n;
        self.quick_snippets_drawer.update(cx, |drawer, drawer_cx| {
            drawer.set_locale(i18n, window, drawer_cx)
        });
        self.ssh_password_username_input
            .update(cx, |input, input_cx| {
                input.set_placeholder(
                    i18n.text("servers", "username").to_string(),
                    window,
                    input_cx,
                );
            });
        self.ssh_password_input.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "password_label").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.folder_name.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "folder_name").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.name.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "server_name").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.host.update(cx, |input, input_cx| {
            input.set_placeholder(i18n.text("servers", "host").to_string(), window, input_cx);
        });
        self.server_form.port.update(cx, |input, input_cx| {
            input.set_placeholder(i18n.text("servers", "port").to_string(), window, input_cx);
        });
        self.server_form.username.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "username").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.secret.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "password_label").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.private_key.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "private_key_label").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.passphrase.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "passphrase_label").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.cf_hostname.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "cf_hostname").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form.cf_client_id.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "cf_client_id").to_string(),
                window,
                input_cx,
            );
        });
        self.server_form
            .cf_client_secret
            .update(cx, |input, input_cx| {
                input.set_placeholder(
                    i18n.text("servers", "cf_client_secret").to_string(),
                    window,
                    input_cx,
                );
            });
        self.identity_form.name.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("identities", "identity_name").to_string(),
                window,
                input_cx,
            );
        });
        self.identity_form.username.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("identities", "username").to_string(),
                window,
                input_cx,
            );
        });
        self.identity_form.secret.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "password_label").to_string(),
                window,
                input_cx,
            );
        });
        self.identity_form
            .private_key
            .update(cx, |input, input_cx| {
                input.set_placeholder(
                    i18n.text("servers", "private_key_label").to_string(),
                    window,
                    input_cx,
                );
            });
        self.identity_form.passphrase.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "passphrase_label").to_string(),
                window,
                input_cx,
            );
        });
        self.settings_form.search.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("settings", "search_placeholder").to_string(),
                window,
                input_cx,
            );
        });
        self.search_input.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("terminal", "search_placeholder").to_string(),
                window,
                input_cx,
            );
        });
        self.quick_connect.command.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("home", "command_placeholder").to_string(),
                window,
                input_cx,
            );
        });
        self.servers_search_input.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("servers", "search_placeholder").to_string(),
                window,
                input_cx,
            );
        });
        self.settings_form
            .local_shell_program
            .update(cx, |input, input_cx| {
                input.set_placeholder(
                    i18n.text("settings", "local_shell_placeholder").to_string(),
                    window,
                    input_cx,
                );
            });
        self.remote_desktop_form
            .refresh_placeholders(i18n, window, cx);
        self.settings_form
            .backup
            .refresh_placeholders(i18n, window, cx);
        self.settings_form
            .vault
            .refresh_placeholders(i18n, window, cx);
        self.settings_form
            .sync
            .refresh_placeholders(i18n, window, cx);
        let scrolled_up = i18n.text("terminal", "scrolled_up_indicator").to_string();
        for view in self.terminal_views.values() {
            view.update(cx, |term_view, term_cx| {
                term_view.set_scrolled_up_template(scrolled_up.clone(), term_cx);
            });
        }
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        apply_ui_theme(self.state.settings.ui_theme, window, cx);
        let locale_changed = self.i18n.locale() != self.state.settings.ui_locale;
        self.i18n.set_locale(self.state.settings.ui_locale);
        if locale_changed {
            self.refresh_font_dropdown(window, cx);
        }
        self.refresh_input_placeholders(window, cx);
        self.refresh_workflow_context(cx);
        let settings = self.state.settings.clone();
        let services = self.services.clone();
        let saved_msg = self.i18n.text("settings", "saved_toast").to_string();
        self.appearance_save_seq = self.appearance_save_seq.wrapping_add(1);
        let appearance_seq = self.appearance_save_seq;
        self.local_shell_discovery_gen = self.local_shell_discovery_gen.wrapping_add(1);
        let discovery_generation = self.local_shell_discovery_gen;
        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let mut merged = match services.settings.load().await {
                Ok(latest) => latest,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            merged.ui_locale = settings.ui_locale;
            merged.ui_theme = settings.ui_theme;
            merged.terminal = settings.terminal;
            merged.monitor = settings.monitor;
            if let Err(err) = merged.validate() {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            match services.settings.save(&merged).await {
                Ok(()) => {
                    drop(_settings_guard);
                    let shell_program = merged.terminal.local_shell_program.clone();
                    drop(services.ui_tx.send(UiEvent::SettingsSaved {
                        kind: SettingsAckKind::Appearance(appearance_seq),
                        settings: merged,
                    }));
                    let discovery = discover_local_shells_async(shell_program).await;
                    let has_fallback = discovery.fallback_override.is_some();
                    if services
                        .ui_tx
                        .send(UiEvent::LocalShellsDiscovered {
                            generation: discovery_generation,
                            discovery,
                            show_fallback_toast: true,
                        })
                        .is_err()
                    {
                        tracing::debug!("UI closed before local shell discovery completed");
                        return;
                    }
                    if !has_fallback && services.ui_tx.send(UiEvent::Toast(saved_msg)).is_err() {
                        tracing::debug!("UI closed before settings saved toast");
                    }
                }
                Err(err) => {
                    if services
                        .ui_tx
                        .send(UiEvent::Toast(err.to_string()))
                        .is_err()
                    {
                        tracing::debug!("UI closed before settings error toast");
                    }
                }
            }
        });
        self.apply_live_terminal_settings(cx);
        cx.notify();
    }

    fn resolve_terminal_font(&self) -> ResolvedTerminalFont {
        resolve_terminal_font_spec(
            &self.state.settings.terminal.font_family,
            &self.installed_fonts,
        )
    }

    fn refresh_font_dropdown(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (options, selected_row) = build_terminal_font_dropdown_list(
            &self.installed_fonts,
            &self.state.settings.terminal.font_family,
            self.i18n.text("settings", "font_badge_builtin"),
        );
        let selected_ix = selected_row.map(|row| IndexPath::default().row(row));
        self.settings_form.font_family.update(cx, |select, cx| {
            select.set_items(SearchableVec::new(options), window, cx);
            select.set_selected_index(selected_ix, window, cx);
        });
    }

    fn handle_select_terminal_font(
        &mut self,
        family: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = family.trim();
        if trimmed.is_empty() {
            return;
        }
        let canonical = resolve_installed_font_family(trimmed, &self.installed_fonts)
            .unwrap_or_else(|| trimmed.to_string());
        if self.state.settings.terminal.font_family == canonical {
            return;
        }
        self.state.settings.terminal.font_family = canonical;
        self.save_settings(window, cx);
    }

    fn handle_rescan_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.installed_fonts = cx.text_system().all_font_names();
        self.refresh_font_dropdown(window, cx);
        self.apply_live_terminal_settings(cx);
        cx.notify();
    }

    fn handle_save_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let local_shell = self
            .settings_form
            .local_shell_program
            .read(cx)
            .value()
            .trim()
            .to_string();
        let size_raw = self
            .settings_form
            .font_size
            .read(cx)
            .value()
            .trim()
            .to_string();
        let scrollback_raw = self
            .settings_form
            .scrollback_lines
            .read(cx)
            .value()
            .trim()
            .to_string();
        let Ok(size_val) = size_raw.parse::<f32>() else {
            self.state.set_toast(
                ToastTone::Error,
                self.i18n.text("settings", "invalid_font_size").to_string(),
            );
            cx.notify();
            return;
        };
        let Ok(scrollback) = scrollback_raw.parse::<usize>() else {
            self.state.set_toast(
                ToastTone::Error,
                self.i18n.text("settings", "invalid_scrollback").to_string(),
            );
            cx.notify();
            return;
        };
        let mut candidate = self.state.settings.clone();
        candidate.terminal.local_shell_program = if local_shell.is_empty() {
            None
        } else {
            Some(local_shell)
        };
        if let Some(selected_family) = self
            .settings_form
            .font_family
            .read(cx)
            .selected_value()
            .cloned()
        {
            let trimmed = selected_family.trim();
            if !trimmed.is_empty() {
                candidate.terminal.font_family =
                    resolve_installed_font_family(trimmed, &self.installed_fonts)
                        .unwrap_or(selected_family);
            }
        }
        candidate.terminal.font_size = size_val;
        candidate.terminal.scrollback_lines = scrollback;
        if let Err(error) = candidate.validate() {
            self.state.set_toast(ToastTone::Error, error.to_string());
            cx.notify();
            return;
        }
        self.state.settings = candidate;
        self.save_settings(window, cx);
    }

    fn apply_live_terminal_settings(&self, cx: &mut Context<Self>) {
        // Update live terminal engines with new theme, OSC 52 policy, and resolved font stack.
        let scheme = resolve_bundled_theme(&self.state.settings.terminal.theme_name);
        let osc52 = self.state.settings.terminal.osc52_policy;
        let resolved_font = self.resolve_terminal_font();
        for tab in &self.state.tabs {
            if let Ok(mut guard) = tab.engine.lock() {
                guard.set_theme(scheme.clone());
                guard.set_osc52_policy(osc52);
            }
            if let Some(view) = self.terminal_views.get(&tab.id) {
                view.update(cx, |term_view, term_cx| {
                    term_view.update_font(
                        resolved_font.primary_family.clone(),
                        resolved_font.fallbacks.clone(),
                        self.state.settings.terminal.font_size,
                        term_cx,
                    );
                });
            }
        }
    }

    fn open_saved_server(
        &mut self,
        server_id: ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_saved_server_with_tool(server_id, PaneTool::Terminal, window, cx);
    }

    fn open_saved_server_with_tool(
        &mut self,
        server_id: ServerId,
        tool: PaneTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self
            .state
            .servers
            .iter()
            .find(|item| item.id == server_id)
            .cloned()
        else {
            return;
        };
        if tool == PaneTool::Terminal {
            let title = server.name.clone();
            self.spawn_terminal_tab(server_id, title, Some((server, None)), None, window, cx);
            return;
        }
        // Reuse an open workspace for this server when available; otherwise create one.
        let workspace_id = if let Some(existing) = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.target.remote_server_id() == Some(server_id))
            .map(|tab| tab.id)
        {
            existing
        } else {
            let title = server.name.clone();
            self.spawn_terminal_tab(server_id, title, Some((server, None)), None, window, cx);
            match self.state.active_tab_id {
                Some(id) => id,
                None => return,
            }
        };
        self.switch_workspace_to_tool(workspace_id, tool, window, cx);
    }

    fn switch_workspace_to_tool(
        &mut self,
        workspace_id: u64,
        tool: PaneTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .state
            .workspace_tabs
            .iter()
            .any(|tab| tab.id == workspace_id)
        {
            return;
        }
        self.state.active_tab_id = Some(workspace_id);
        self.state.active_section = NavSection::Workspace;
        if let Some(layout) = self.state.workspace_layouts.get_mut(&workspace_id) {
            let target_pane = layout.root.first_tool(tool).unwrap_or(layout.active);
            layout.select(target_pane);
            layout.switch(target_pane, tool);
            self.ensure_pane(workspace_id, target_pane, tool, window, cx);
        }
        self.sync_monitor_visibility(cx);
        self.focus_active_terminal_if_workspace(window, cx);
        cx.notify();
    }

    fn is_active_terminal_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        if self.state.active_section != NavSection::Workspace {
            return false;
        }
        self.state
            .active_terminal_id()
            .and_then(|term_id| self.terminal_views.get(&term_id))
            .is_some_and(|view| view.read(cx).focus_handle(cx).is_focused(window))
    }

    fn focus_active_terminal_if_workspace(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Never move keyboard focus into an active terminal while any blocking security modal or
        // SSH password prompt is open, preventing typed credentials from reaching a remote shell.
        match post_blocking_modal_focus_target(
            self.state.has_blocking_modal(),
            !self.state.pending_ssh_passwords.is_empty(),
        ) {
            PostDismissFocusTarget::KeepCurrentModal => return,
            PostDismissFocusTarget::SshPasswordInput => {
                self.ssh_password_input
                    .update(cx, |input, input_cx| input.focus(window, input_cx));
                return;
            }
            PostDismissFocusTarget::ActiveTerminal => {}
        }
        if self.state.active_section != NavSection::Workspace {
            return;
        }
        if let Some(term_id) = self.state.active_terminal_id()
            && let Some(view) = self.terminal_views.get(&term_id).cloned()
        {
            view.update(cx, |term_view, term_cx| {
                term_view.focus(window, term_cx);
            });
        }
    }

    fn close_workspace_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if self.workspace_has_dirty(tab_id, cx) {
            self.state.set_toast(
                ToastTone::Warning,
                self.i18n.text("editor", "close_dirty_pane").to_string(),
            );
            cx.notify();
            return;
        }
        if let Some(removed) = self.state.close_tab(tab_id)
            && removed.target.is_ephemeral()
            && let Some(server_id) = removed.target.remote_server_id()
            && !self
                .state
                .workspace_tabs
                .iter()
                .any(|item| item.target.remote_server_id() == Some(server_id))
        {
            let pool = self.services.pool.clone();
            self.services.runtime.spawn(async move {
                pool.disconnect(server_id).await;
            });
        }
        self.remove_workspace_views(tab_id, cx);
        self.sync_monitor_visibility(cx);
        cx.notify();
    }

    pub(super) fn reconnect_workspace_tab(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.target.clone());
        match target {
            Some(WorkspaceTabTarget::Remote {
                server_id,
                is_ephemeral: false,
            }) => {
                if self.workspace_has_dirty(tab_id, cx) {
                    self.state.set_toast(
                        ToastTone::Warning,
                        self.i18n.text("editor", "close_dirty_pane").to_string(),
                    );
                    cx.notify();
                    return;
                }
                self.state.close_tab(tab_id);
                self.remove_workspace_views(tab_id, cx);
                self.sync_monitor_visibility(cx);
                self.open_saved_server(server_id, window, cx);
            }
            Some(WorkspaceTabTarget::Local { profile }) => {
                self.state.close_tab(tab_id);
                self.remove_workspace_views(tab_id, cx);
                self.sync_monitor_visibility(cx);
                self.spawn_local_terminal_tab(profile, None, window, cx);
            }
            Some(WorkspaceTabTarget::RemoteDesktop { profile_id }) => {
                self.state.close_tab(tab_id);
                self.remove_workspace_views(tab_id, cx);
                self.sync_monitor_visibility(cx);
                self.open_remote_desktop_tab(profile_id, true, window, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.state.pop_closed_tab_undo() else {
            return;
        };
        match entry.target {
            WorkspaceTabTarget::Remote { server_id, .. } => {
                self.open_saved_server(server_id, window, cx);
            }
            WorkspaceTabTarget::RemoteDesktop { profile_id } => {
                self.open_remote_desktop_tab(profile_id, true, window, cx);
            }
            WorkspaceTabTarget::Local { profile } => {
                self.spawn_local_terminal_tab(profile, None, window, cx);
            }
        }
        cx.notify();
    }

    fn spawn_quick_connect_parsed(
        &mut self,
        parsed: ParsedQuickConnect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let env_user = std::env::var("USER")
            .ok()
            .filter(|u| !u.is_empty())
            .or_else(|| std::env::var("USERNAME").ok().filter(|u| !u.is_empty()));
        let username =
            resolve_effective_username(parsed.username.as_deref(), None, env_user.as_deref());

        self.state.record_quick_connect(parsed.raw);
        let server_id = ServerId::generate();
        let profile = ServerProfile {
            id: server_id,
            folder_id: None,
            name: format!("{username}@{}", parsed.host),
            host: parsed.host,
            port: parsed.port,
            username: Some(username.clone()),
            identity_id: None,
            auth_method: Some(AuthMethod::SshAgent),
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: current_epoch_ms(),
            updated_at_ms: current_epoch_ms(),
        };
        let creds = ResolvedCredentials {
            username,
            auth: ResolvedAuth::SshAgent,
        };
        let title = profile.name.clone();
        self.spawn_terminal_tab(
            server_id,
            title,
            Some((profile, Some(creds))),
            None,
            window,
            cx,
        );
        true
    }

    fn set_privacy_redaction(&mut self, level: PrivacyRedactionLevel, cx: &mut Context<Self>) {
        if self.state.privacy_redaction == level {
            return;
        }
        self.state.privacy_redaction = level;
        self.port_forward_view
            .update(cx, |view, cx| view.set_privacy_redaction(level, cx));
        for view in self.monitor_views.values() {
            view.update(cx, |view, cx| view.set_privacy_redaction(level, cx));
        }
        for view in self.file_views.values() {
            view.update(cx, |view, cx| view.set_privacy_redaction(level, cx));
        }
        let level_label = self.i18n.text("privacy", level.label_key());
        let message = self
            .i18n
            .format("privacy", "toast_changed", &[("level", level_label)]);
        self.state.set_toast(ToastTone::Info, message);
    }

    fn open_palette(&mut self, mode: PaletteMode, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match mode {
            PaletteMode::CommandPalette => self.i18n.text("palette", "placeholder_command"),
            PaletteMode::NewSession => self.i18n.text("palette", "placeholder_new_session"),
        }
        .to_string();
        self.state.palette_mode = Some(mode);
        self.state.palette_selected = 0;
        self.palette_scroll_handle.scroll_to_item(0);
        self.palette_input.update(cx, |input, input_cx| {
            input.set_value("", window, input_cx);
            input.set_placeholder(placeholder, window, input_cx);
            input.focus(window, input_cx);
        });
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.palette_mode.take().is_some() {
            self.state.palette_selected = 0;
            self.focus_active_terminal_if_workspace(window, cx);
            cx.notify();
        }
    }

    fn current_palette_entries(
        &self,
        mode: PaletteMode,
        cx: &gpui_kit::App,
    ) -> Vec<crate::components::command_palette::PaletteEntry> {
        let query = self.palette_input.read(cx).value();
        build_palette_entries(
            mode,
            &query,
            &self.state.servers,
            &self.state.remote_desktops,
            &self.local_shells,
            &self.state.workspace_tabs,
            &self.state.snippets,
            self.state.settings.use_local_vault,
            self.state.local_vault_unlocked,
            &self.i18n,
        )
    }

    fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.palette_mode = None;
        self.state.palette_selected = 0;
        match action {
            PaletteAction::FocusWorkspace(ws_id) => {
                self.state.active_tab_id = Some(ws_id);
                self.state.active_section = NavSection::Workspace;
                self.sync_monitor_visibility(cx);
                self.focus_active_terminal_if_workspace(window, cx);
            }
            PaletteAction::SwitchWorkspaceTool { workspace_id, tool } => {
                self.switch_workspace_to_tool(workspace_id, tool, window, cx);
            }
            PaletteAction::ConnectServer { server_id, tool } => {
                self.open_saved_server_with_tool(server_id, tool, window, cx);
            }
            PaletteAction::ConnectRemoteDesktop(profile_id) => {
                self.open_remote_desktop_tab(profile_id, true, window, cx);
            }
            PaletteAction::OpenLocalShell(idx) => {
                self.open_local_shell(Some(idx), window, cx);
            }
            PaletteAction::QuickConnect(parsed) => {
                self.spawn_quick_connect_parsed(parsed, window, cx);
            }
            PaletteAction::Navigate(section) => {
                self.navigate_to_section(section, Some(window), cx);
            }
            PaletteAction::OpenSnippet(_snippet_id) => {
                self.navigate_to_section(NavSection::Snippets, None, cx);
            }
            PaletteAction::ToggleTheme => {
                let next_mode = if cx.theme().is_dark() {
                    UiThemeMode::Light
                } else {
                    UiThemeMode::Dark
                };
                self.state.settings.ui_theme = next_mode;
                self.save_settings(window, cx);
            }
            PaletteAction::CyclePrivacyRedaction => {
                let next = self.state.privacy_redaction.next();
                self.set_privacy_redaction(next, cx);
            }
            PaletteAction::ToggleSidebar => {
                self.state.sidebar_collapsed = !self.state.sidebar_collapsed;
            }
            PaletteAction::TriggerSyncNow => {
                self.handle_sync_now(false, cx);
            }
            PaletteAction::ToggleVaultLock => {
                self.handle_sidebar_vault_action(window, cx);
            }
        }
        cx.notify();
    }

    fn navigate_to_section(
        &mut self,
        section: NavSection,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.state.navigate_to(section);
        if section == NavSection::Identities {
            Self::spawn_reload_data(self.services.clone());
        }
        self.sync_monitor_visibility(cx);
        if let Some(window) = window {
            self.focus_active_terminal_if_workspace(window, cx);
        }
    }

    fn handle_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.sidebar_resizing {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.state.sidebar_resizing = false;
            cx.notify();
            return;
        }
        let target = f32::from(event.position.x) - self.state.sidebar_resize_grab_offset_px;
        let previous = self.state.sidebar_width_px();
        self.state.set_sidebar_width_px(target);
        if (self.state.sidebar_width_px() - previous).abs() >= 0.5 {
            cx.notify();
        }
    }

    fn handle_root_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.sidebar_resizing {
            self.state.sidebar_resizing = false;
            cx.notify();
        }
    }

    fn cancel_ctrl_hint(&mut self, cx: &mut Context<Self>) {
        self.state.ctrl_hint_generation = self.state.ctrl_hint_generation.wrapping_add(1);
        if self.state.ctrl_held {
            self.state.ctrl_held = false;
            cx.notify();
        }
    }

    fn handle_root_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_overlay = self.state.has_blocking_modal()
            || !self.state.pending_ssh_passwords.is_empty()
            || self.state.palette_mode.is_some()
            || self.state.server_editor_open
            || self.state.folder_modal_open
            || self.state.identity_editor_open
            || self.state.remote_desktop_editor_open;
        let arm = window.is_window_active()
            && should_arm_ctrl_hint(
                event.modifiers.control,
                event.modifiers.platform,
                event.modifiers.shift,
                event.modifiers.alt,
                has_overlay,
            );
        if arm {
            if !self.state.ctrl_held {
                self.state.ctrl_hint_generation = self.state.ctrl_hint_generation.wrapping_add(1);
                let expected_gen = self.state.ctrl_hint_generation;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(CTRL_HINT_DELAY_MS))
                        .await;
                    drop(this.update(cx, |app, app_cx| {
                        let blocked = app.state.has_blocking_modal()
                            || !app.state.pending_ssh_passwords.is_empty()
                            || app.state.palette_mode.is_some()
                            || app.state.server_editor_open
                            || app.state.folder_modal_open
                            || app.state.identity_editor_open
                            || app.state.remote_desktop_editor_open;
                        if app.state.ctrl_hint_generation == expected_gen
                            && !blocked
                            && !app.state.ctrl_held
                        {
                            app.state.ctrl_held = true;
                            app_cx.notify();
                        }
                    }));
                })
                .detach();
            }
        } else {
            self.cancel_ctrl_hint(cx);
        }
    }

    fn handle_root_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let primary = mods.control || mods.platform;

        // Any actual keystroke cancels the delayed `Ctrl+1..9` hint timer so quick Ctrl chords
        // (`Ctrl+C`, `Ctrl+V`, `Ctrl+1`) never flash shortcut chrome afterward.
        if !matches!(key, "control" | "meta" | "super") {
            self.cancel_ctrl_hint(cx);
        }

        // Blocking security/destructive modals own keyboard focus: `Esc` always rejects/cancels
        // the front prompt, key-repeat is ignored, and global launchers are blocked behind them.
        if self.state.has_blocking_modal() {
            if event.is_held {
                cx.stop_propagation();
                return;
            }
            if key == "escape" {
                if self.state.pending_pastes.pop_front().is_some() {
                    // Cancelled multi-line paste confirmation.
                } else if !self.state.pending_host_keys.is_empty() {
                    self.state.resolve_host_key(HostKeyDecision::Reject);
                } else if let Some(dialog) = self.state.pending_tls_verify.front() {
                    let id = dialog.id;
                    self.state.resolve_tls_verify(id, TlsTrustDecision::Reject);
                } else if !self.state.pending_root_shares.is_empty() {
                    self.confirm_root_share_connect(false, cx);
                } else if self.state.pending_replace_backup.is_some() {
                    self.confirm_replace_backup(false, cx);
                } else if self.state.pending_rebootstrap_sync.is_some() {
                    self.confirm_rebootstrap_sync(false, cx);
                } else if self.state.pending_delete_identity.take().is_some() {
                    // Dismissed referenced-identity delete confirmation without deleting.
                }
                self.restore_focus_after_blocking_modal_dismiss(window, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        // Interactive SSH password prompt owns text inputs: allow normal typing and input
        // bindings to reach `EntityInputHandler`, only handling `Escape` and suppressing global
        // workspace shortcuts while the prompt is open.
        if !self.state.pending_ssh_passwords.is_empty() {
            if key == "escape" && !event.is_held {
                self.cancel_ssh_password_prompt(window, cx);
                cx.stop_propagation();
            }
            return;
        }

        if key == "escape" && self.state.palette_mode.is_none() {
            if self.state.open_terminals_menu_open {
                self.state.open_terminals_menu_open = false;
                self.focus_active_terminal_if_workspace(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.server_editor_open || self.state.editing_server_id.is_some() {
                self.cancel_edit_server(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.state.folder_modal_open {
                self.state.folder_modal_open = false;
                self.state.renaming_folder_id = None;
                self.focus_active_terminal_if_workspace(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.identity_editor_open {
                self.state.identity_editor_open = false;
                self.focus_active_terminal_if_workspace(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.remote_desktop_editor_open
                || self.remote_desktop_form.editing_id.is_some()
            {
                self.cancel_edit_remote_desktop(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.state.active_section == NavSection::Snippets
                && self
                    .snippets_view
                    .update(cx, |view, view_cx| view.dismiss_modals(view_cx))
            {
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.active_section == NavSection::PortForwards
                && self
                    .port_forward_view
                    .update(cx, |view, view_cx| view.dismiss_modals(view_cx))
            {
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.active_section == NavSection::Workspace
                && self
                    .state
                    .active_tab_mut()
                    .is_some_and(|tab| tab.search_open)
            {
                let active_id = self.state.active_terminal_id();
                if let Some(tab) = self.state.active_tab_mut() {
                    tab.search_open = false;
                }
                if let Some(id) = active_id
                    && let Some(view) = self.terminal_views.get(&id).cloned()
                {
                    view.update(cx, |term_view, term_cx| {
                        term_view.focus_search_match(None, term_cx);
                    });
                }
                self.focus_active_terminal_if_workspace(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.split_overlay_pane.is_some() {
                self.state.split_overlay_pane = None;
                self.focus_active_terminal_if_workspace(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            // If Escape bubbled all the way to the root while viewing a Workspace (meaning the
            // terminal did not already consume Esc for Vim/shell), return keyboard focus to the
            // active terminal pane.
            if self.state.active_section == NavSection::Workspace {
                self.focus_active_terminal_if_workspace(window, cx);
                cx.stop_propagation();
                return;
            }
        }

        if let Some(mode) = self.state.palette_mode {
            let entries = self.current_palette_entries(mode, cx);
            match key {
                "escape" => {
                    self.close_palette(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    self.state.palette_selected =
                        wrap_selection(self.state.palette_selected, 1, entries.len());
                    let scroll_idx =
                        palette_scroll_child_index(&entries, self.state.palette_selected);
                    self.palette_scroll_handle.scroll_to_item(scroll_idx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "up" => {
                    self.state.palette_selected =
                        wrap_selection(self.state.palette_selected, -1, entries.len());
                    let scroll_idx =
                        palette_scroll_child_index(&entries, self.state.palette_selected);
                    self.palette_scroll_handle.scroll_to_item(scroll_idx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    if !event.is_held
                        && let Some(entry) = entries.get(self.state.palette_selected)
                        && let Some(action) = resolve_palette_enter_action(entry, primary, mods.alt)
                    {
                        self.execute_palette_action(action, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if primary && mods.shift {
            match key {
                "p" | "P" | "k" | "K" => {
                    self.open_palette(PaletteMode::CommandPalette, window, cx);
                    cx.stop_propagation();
                    return;
                }
                "n" | "N" => {
                    self.open_palette(PaletteMode::NewSession, window, cx);
                    cx.stop_propagation();
                    return;
                }
                "b" | "B" => {
                    self.state.sidebar_collapsed = !self.state.sidebar_collapsed;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        let terminal_focused = self.is_active_terminal_focused(window, cx);
        if primary && !mods.shift && !mods.alt {
            match key {
                "k" | "K"
                    if should_intercept_plain_ctrl_shortcut(
                        key,
                        mods.control,
                        mods.platform,
                        terminal_focused,
                    ) =>
                {
                    self.open_palette(PaletteMode::CommandPalette, window, cx);
                    cx.stop_propagation();
                }
                "n" | "N"
                    if should_intercept_plain_ctrl_shortcut(
                        key,
                        mods.control,
                        mods.platform,
                        terminal_focused,
                    ) =>
                {
                    self.open_palette(PaletteMode::NewSession, window, cx);
                    cx.stop_propagation();
                }
                "b" | "B"
                    if should_intercept_plain_ctrl_shortcut(
                        key,
                        mods.control,
                        mods.platform,
                        terminal_focused,
                    ) =>
                {
                    self.state.sidebar_collapsed = !self.state.sidebar_collapsed;
                    cx.notify();
                    cx.stop_propagation();
                }
                digit
                    if digit.len() == 1
                        && digit
                            .as_bytes()
                            .first()
                            .is_some_and(|b| (b'1'..=b'9').contains(b)) =>
                {
                    let slot = (digit.as_bytes()[0] - b'1') as usize;
                    if let Some(ws_id) = ordered_sidebar_workspace_ids(&self.state.workspace_tabs)
                        .get(slot)
                        .copied()
                    {
                        self.state.active_tab_id = Some(ws_id);
                        self.state.active_section = NavSection::Workspace;
                        self.sync_monitor_visibility(cx);
                        self.focus_active_terminal_if_workspace(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_cmd = self
            .quick_connect
            .command
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw_cmd.is_empty() {
            self.state.set_toast(
                ToastTone::Warning,
                self.i18n.text("home", "invalid_command").into(),
            );
            cx.notify();
            return;
        }
        if let Some(parsed) = parse_quick_connect_input(&raw_cmd) {
            if self.spawn_quick_connect_parsed(parsed, window, cx) {
                self.quick_connect
                    .command
                    .update(cx, |input, input_cx| input.set_value("", window, input_cx));
            }
        } else {
            self.state.set_toast(
                ToastTone::Warning,
                self.i18n.text("home", "invalid_command").into(),
            );
            cx.notify();
        }
    }

    fn restore_focus_after_blocking_modal_dismiss(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match post_blocking_modal_focus_target(
            self.state.has_blocking_modal(),
            !self.state.pending_ssh_passwords.is_empty(),
        ) {
            PostDismissFocusTarget::KeepCurrentModal => {}
            PostDismissFocusTarget::SshPasswordInput => {
                self.ssh_password_input
                    .update(cx, |input, input_cx| input.focus(window, input_cx));
            }
            PostDismissFocusTarget::ActiveTerminal => {
                self.focus_active_terminal_if_workspace(window, cx);
            }
        }
    }

    fn cancel_ssh_password_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ssh_password_input
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.ssh_password_prompt_synced_id = None;
        if let Some(pending) = self.state.pending_ssh_passwords.pop_front() {
            self.state.set_tab_status(
                pending.tab_id,
                TabStatus::Error(self.i18n.text("common", "status_disconnected").to_string()),
            );
        }
        self.restore_focus_after_blocking_modal_dismiss(window, cx);
        cx.notify();
    }

    fn submit_ssh_password_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut pending) = self.state.pending_ssh_passwords.pop_front() else {
            return;
        };
        let username = self
            .ssh_password_username_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let password = self.ssh_password_input.read(cx).value().to_string();
        self.ssh_password_input
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));

        if username.is_empty() {
            pending.error_message = Some(self.i18n.text("home", "validation_required").to_string());
            self.ssh_password_prompt_synced_id = Some(pending.prompt_id);
            self.state.pending_ssh_passwords.push_front(pending);
            cx.notify();
            return;
        }
        self.ssh_password_prompt_synced_id = None;

        pending.profile.username = Some(username.clone());
        pending.profile.name = format!("{username}@{}", pending.profile.host);
        pending.profile.auth_method = Some(AuthMethod::Password);
        let creds = ResolvedCredentials {
            username,
            auth: ResolvedAuth::Password(SecretString::new(password)),
        };
        self.retry_ephemeral_ssh_tab(pending.tab_id, pending.profile, creds, window, cx);
    }

    fn retry_ephemeral_ssh_tab(
        &mut self,
        tab_id: u64,
        profile: ServerProfile,
        creds: ResolvedCredentials,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.state.tabs.iter_mut().find(|item| item.id == tab_id) else {
            return;
        };
        tab.cancel.cancel();
        let new_cancel = CancellationToken::new();
        let (output_tx, output_rx) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let (input_tx, input_rx) = mpsc::unbounded_channel::<TerminalInputCommand>();
        tab.cancel = new_cancel.clone();
        tab.input_tx = input_tx.clone();
        tab.status = TabStatus::Connecting;
        let engine = tab.engine.clone();
        let server_id = profile.id;
        let updated_title = profile.name.clone();

        self.state.set_tab_title(tab_id, updated_title);
        self.state.set_tab_status(tab_id, TabStatus::Connecting);

        if let Some(view) = self.terminal_views.get(&tab_id).cloned() {
            view.update(cx, |term_view, term_cx| {
                term_view.set_input_tx(input_tx.clone(), term_cx);
                term_view.focus(window, term_cx);
            });
        }

        let services = self.services.clone();
        Self::spawn_terminal_output_tasks(
            &services,
            tab_id,
            engine,
            input_tx,
            output_rx,
            new_cancel.clone(),
        );
        self.spawn_ssh_tab_io(
            tab_id,
            server_id,
            Some((profile, Some(creds))),
            true,
            true,
            output_tx,
            input_rx,
            new_cancel,
        );
        cx.notify();
    }

    fn spawn_terminal_tab(
        &mut self,
        server_id: ServerId,
        title: String,
        target: Option<(ServerProfile, Option<ResolvedCredentials>)>,
        workspace: Option<(u64, PaneId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self.state.allocate_tab_id();
        let workspace_id = workspace.map_or(tab_id, |(id, _)| id);
        let theme = resolve_bundled_theme(&self.state.settings.terminal.theme_name);
        let engine = Arc::new(Mutex::new(TerminalEngine::new(
            100,
            30,
            self.state.settings.terminal.scrollback_lines,
            theme,
            self.state.settings.terminal.osc52_policy,
        )));
        let is_ephemeral = matches!(target, Some((_, Some(_))))
            || self
                .state
                .workspace_tabs
                .iter()
                .any(|tab| tab.id == workspace_id && tab.target.is_ephemeral());
        let (output_tx, output_rx) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let (input_tx, input_rx) = mpsc::unbounded_channel::<TerminalInputCommand>();
        let cancel = CancellationToken::new();

        let app_weak_for_paste = cx.entity().downgrade();
        let on_paste: crate::views::terminal::PasteHandler = Arc::new(move |text, _window, cx| {
            drop(app_weak_for_paste.update(cx, |app, app_cx| {
                app.handle_paste_request(tab_id, text, app_cx);
            }));
        });
        let app_weak_for_search = cx.entity().downgrade();
        let on_toggle_search: crate::views::terminal::ToggleSearchHandler =
            Arc::new(move |_window, cx| {
                drop(app_weak_for_search.update(cx, |app, app_cx| {
                    let mut closed = false;
                    if let Some(tab) = app.state.tabs.iter_mut().find(|item| item.id == tab_id) {
                        tab.search_open = !tab.search_open;
                        closed = !tab.search_open;
                    }
                    if closed && let Some(view) = app.terminal_views.get(&tab_id).cloned() {
                        view.update(app_cx, |term_view, term_cx| {
                            term_view.focus_search_match(None, term_cx);
                        });
                    }
                    app_cx.notify();
                }));
            });

        let resolved_font = self.resolve_terminal_font();
        let font_family = resolved_font.primary_family;
        let font_fallbacks = resolved_font.fallbacks;
        let font_size = self.state.settings.terminal.font_size;
        let scrolled_up_template = self
            .i18n
            .text("terminal", "scrolled_up_indicator")
            .to_string();
        let term_engine = engine.clone();
        let term_input_tx = input_tx.clone();
        let term_view = cx.new(|term_cx| {
            TerminalView::new(
                tab_id,
                term_engine,
                term_input_tx,
                font_family,
                font_fallbacks,
                font_size,
                scrolled_up_template,
                on_paste,
                on_toggle_search,
                term_cx,
            )
        });
        term_view.update(cx, |view, view_cx| view.focus(window, view_cx));
        self.terminal_views.insert(tab_id, term_view);

        self.state.open_tab(TerminalTab {
            id: tab_id,
            workspace_id,
            target: WorkspaceTabTarget::Remote {
                server_id,
                is_ephemeral,
            },
            title,
            status: TabStatus::Connecting,
            engine: engine.clone(),
            input_tx: input_tx.clone(),
            cancel: cancel.clone(),
            search_open: false,
            search_matches: Vec::new(),
            search_index: 0,
        });
        if let Some((id, pane)) = workspace {
            self.state.attach_terminal(id, pane, tab_id);
        }
        self.sync_monitor_visibility(cx);

        let services = self.services.clone();
        Self::spawn_terminal_output_tasks(
            &services,
            tab_id,
            engine.clone(),
            input_tx.clone(),
            output_rx,
            cancel.clone(),
        );
        self.spawn_ssh_tab_io(
            tab_id,
            server_id,
            target,
            is_ephemeral,
            workspace.is_some(),
            output_tx,
            input_rx,
            cancel,
        );
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_ssh_tab_io(
        &self,
        tab_id: u64,
        server_id: ServerId,
        target: Option<(ServerProfile, Option<ResolvedCredentials>)>,
        is_ephemeral: bool,
        is_split_pane: bool,
        output_tx: terminal::OutputSender,
        mut input_rx: mpsc::UnboundedReceiver<TerminalInputCommand>,
        io_cancel: CancellationToken,
    ) {
        let io_services = self.services.clone();
        self.services.runtime.spawn(async move {
            let ephemeral_context = target.as_ref().and_then(|(profile, creds)| {
                creds.as_ref().map(|resolved| {
                    (
                        profile.clone(),
                        matches!(resolved.auth, ResolvedAuth::Password(_)),
                    )
                })
            });
            let session_result = match target {
                Some((profile, Some(creds))) => {
                    io_services
                        .pool
                        .connect_ephemeral(&profile, &creds, io_cancel.clone())
                        .await
                }
                _ => io_services.pool.acquire(server_id, io_cancel.clone()).await,
            };

            let session = match session_result {
                Ok(session) => session,
                Err(err) => {
                    if let (DomainError::AuthFailed(_), Some((profile, retry_after_password))) =
                        (&err, ephemeral_context)
                    {
                        drop(
                            io_services
                                .ui_tx
                                .send(UiEvent::QuickConnectPasswordRequired {
                                    tab_id,
                                    profile,
                                    retry_after_password,
                                }),
                        );
                        return;
                    }
                    let message = err.to_string();
                    drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                        tab_id,
                        status: TabStatus::Error(message.clone()),
                    }));
                    drop(io_services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Error,
                        message,
                    }));
                    return;
                }
            };

            let shell = match session
                .open_shell_with_cancel(
                    100,
                    30,
                    "xterm-256color",
                    std::time::Duration::from_secs(15),
                    io_cancel.clone(),
                )
                .await
            {
                Ok(shell) => shell,
                Err(err) => {
                    let message = err.to_string();
                    drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                        tab_id,
                        status: TabStatus::Error(message.clone()),
                    }));
                    drop(io_services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Error,
                        message,
                    }));
                    return;
                }
            };

            drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                tab_id,
                status: TabStatus::Connected,
            }));
            if !is_split_pane && !is_ephemeral {
                let manager = io_services.forward_manager.clone();
                let tx = io_services.ui_tx.clone();
                // Use an independent token so closing this terminal tab does not stop
                // auto-started port forwards while the pooled SSH session remains live.
                let forward_cancel = CancellationToken::new();
                io_services.runtime.spawn(async move {
                    match manager
                        .start_auto_forwards_for_server(server_id, forward_cancel)
                        .await
                    {
                        Ok(results) => {
                            for (_, result) in results {
                                if let Err(error) = result
                                    && tx.send(UiEvent::Toast(error.to_string())).is_err()
                                {
                                    break;
                                }
                            }
                        }
                        Err(error) => {
                            if tx.send(UiEvent::Toast(error.to_string())).is_err() {
                                tracing::debug!("workspace closed before forwarding status");
                            }
                        }
                    }
                });
            }

            // Split reader and writer into independent tasks so full output backpressure
            // never blocks `Ctrl+C`, PTY resize, or channel close.
            let (mut reader, writer) = shell.split();
            let session_cancel = io_cancel.child_token();
            let writer_cancel = session_cancel.clone();
            let writer_ui_tx = io_services.ui_tx.clone();
            let writer_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = writer_cancel.cancelled() => {
                            drop(writer.close().await);
                            break;
                        }
                        cmd = input_rx.recv() => match cmd {
                            Some(TerminalInputCommand::Bytes(bytes)) => {
                                if let Err(err) = writer.write_input(&bytes).await {
                                    drop(writer_ui_tx.send(UiEvent::Toast(err.to_string())));
                                    drop(writer.close().await);
                                    break;
                                }
                            }
                            Some(TerminalInputCommand::Resize { cols, rows }) => {
                                if let Err(err) = writer.resize_pty(cols, rows).await {
                                    tracing::debug!(error = %err, "PTY resize failed");
                                }
                            }
                            Some(TerminalInputCommand::Close) | None => {
                                drop(writer.close().await);
                                break;
                            }
                        }
                    }
                }
            });

            loop {
                tokio::select! {
                    _ = session_cancel.cancelled() => break,
                    event = reader.read_event() => match event {
                        Some(ShellEvent::Data(data)) => {
                            tokio::select! {
                                _ = session_cancel.cancelled() => break,
                                res = output_tx.send_chunk(Bytes::from(data)) => {
                                    if res.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        Some(ShellEvent::ExitStatus(_)) => {}
                        Some(ShellEvent::Eof) | None => break,
                    },
                }
            }

            // Cancel only this child session token so queued output chunks finish
            // draining into `TerminalEngine` on normal EOF (`tab.cancel` closes immediately).
            session_cancel.cancel();
            drop(output_tx);
            drop(writer_task.await);
            drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                tab_id,
                status: TabStatus::Disconnected,
            }));
        });
    }

    /// Open a local shell tab (optionally attached to a split pane) reusing the
    /// exact terminal engine, view, and bounded output pipeline as SSH tabs.
    pub(super) fn spawn_local_terminal_tab(
        &mut self,
        profile: LocalShellProfile,
        workspace: Option<(u64, PaneId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self.state.allocate_tab_id();
        let workspace_id = workspace.map_or(tab_id, |(id, _)| id);
        let theme = resolve_bundled_theme(&self.state.settings.terminal.theme_name);
        let engine = Arc::new(Mutex::new(TerminalEngine::new(
            100,
            30,
            self.state.settings.terminal.scrollback_lines,
            theme,
            self.state.settings.terminal.osc52_policy,
        )));
        let (output_tx, output_rx) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let (input_tx, mut input_rx) = mpsc::unbounded_channel::<TerminalInputCommand>();
        let cancel = CancellationToken::new();

        let app_weak_for_paste = cx.entity().downgrade();
        let on_paste: crate::views::terminal::PasteHandler = Arc::new(move |text, _window, cx| {
            drop(app_weak_for_paste.update(cx, |app, app_cx| {
                app.handle_paste_request(tab_id, text, app_cx);
            }));
        });
        let app_weak_for_search = cx.entity().downgrade();
        let on_toggle_search: crate::views::terminal::ToggleSearchHandler =
            Arc::new(move |_window, cx| {
                drop(app_weak_for_search.update(cx, |app, app_cx| {
                    let mut closed = false;
                    if let Some(tab) = app.state.tabs.iter_mut().find(|item| item.id == tab_id) {
                        tab.search_open = !tab.search_open;
                        closed = !tab.search_open;
                    }
                    if closed && let Some(view) = app.terminal_views.get(&tab_id).cloned() {
                        view.update(app_cx, |term_view, term_cx| {
                            term_view.focus_search_match(None, term_cx);
                        });
                    }
                    app_cx.notify();
                }));
            });

        let resolved_font = self.resolve_terminal_font();
        let font_family = resolved_font.primary_family;
        let font_fallbacks = resolved_font.fallbacks;
        let font_size = self.state.settings.terminal.font_size;
        let scrolled_up_template = self
            .i18n
            .text("terminal", "scrolled_up_indicator")
            .to_string();
        let term_engine = engine.clone();
        let term_input_tx = input_tx.clone();
        let term_view = cx.new(|term_cx| {
            TerminalView::new(
                tab_id,
                term_engine,
                term_input_tx,
                font_family,
                font_fallbacks,
                font_size,
                scrolled_up_template,
                on_paste,
                on_toggle_search,
                term_cx,
            )
        });
        term_view.update(cx, |view, view_cx| view.focus(window, view_cx));
        self.terminal_views.insert(tab_id, term_view);

        let title = profile.display_name.clone();
        self.state.open_tab(TerminalTab {
            id: tab_id,
            workspace_id,
            target: WorkspaceTabTarget::Local {
                profile: profile.clone(),
            },
            title,
            status: TabStatus::Connecting,
            engine: engine.clone(),
            input_tx: input_tx.clone(),
            cancel: cancel.clone(),
            search_open: false,
            search_matches: Vec::new(),
            search_index: 0,
        });
        if let Some((id, pane)) = workspace {
            self.state.attach_terminal(id, pane, tab_id);
        }
        self.sync_monitor_visibility(cx);

        let services = self.services.clone();
        Self::spawn_terminal_output_tasks(
            &services,
            tab_id,
            engine.clone(),
            input_tx.clone(),
            output_rx,
            cancel.clone(),
        );

        // Local PTY spawning and I/O run entirely on the Tokio runtime and
        // dedicated PTY threads; the GPUI thread never blocks on OS PTY calls.
        let io_services = self.services.clone();
        let io_cancel = cancel.clone();
        self.services.runtime.spawn(async move {
            let config = local_pty_config_from_profile(&profile, 100, 30);
            let pty_registry = io_services.local_ptys.clone();
            let spawn_outcome =
                tokio::task::spawn_blocking(move || pty_registry.spawn(&config, output_tx)).await;
            let session = match spawn_outcome {
                Ok(Ok(session)) => session,
                Ok(Err(error)) => {
                    let message = error.to_string();
                    drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                        tab_id,
                        status: TabStatus::Error(message.clone()),
                    }));
                    drop(io_services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Error,
                        message,
                    }));
                    return;
                }
                Err(join_error) => {
                    let message = join_error.to_string();
                    drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                        tab_id,
                        status: TabStatus::Error(message.clone()),
                    }));
                    drop(io_services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Error,
                        message,
                    }));
                    return;
                }
            };
            if io_cancel.is_cancelled() {
                let (_reader, writer) = session.split();
                drop(writer.close());
                return;
            }
            drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                tab_id,
                status: TabStatus::Connected,
            }));
            let (reader, writer) = session.split();
            let mut exited_naturally = false;
            loop {
                tokio::select! {
                    biased;
                    _ = io_cancel.cancelled() => {
                        drop(writer.close());
                        break;
                    }
                    cmd = input_rx.recv() => match cmd {
                        Some(TerminalInputCommand::Bytes(bytes)) => {
                            if let Err(err) = writer.write_input(&bytes) {
                                tracing::debug!(error = %err, "local PTY write failed");
                            }
                        }
                        Some(TerminalInputCommand::Resize { cols, rows }) => {
                            if let Err(err) = writer.resize(cols, rows) {
                                tracing::debug!(error = %err, "local PTY resize failed");
                            }
                        }
                        Some(TerminalInputCommand::Close) | None => {
                            drop(writer.close());
                            break;
                        }
                    },
                    _ = reader.wait_exit() => {
                        exited_naturally = true;
                        break;
                    }
                }
            }
            if exited_naturally {
                // Allow a short drain so trailing output before normal exit reaches the queue
                // without stalling if a background descendant retains the slave PTY.
                tokio::select! {
                    _ = io_cancel.cancelled() => {}
                    _ = reader.wait_reader_done(std::time::Duration::from_millis(150)) => {}
                }
            }
            drop(writer.close());
            let reader_error = reader.take_error();
            drop(reader);
            let final_status = match reader_error {
                Some(message) => {
                    drop(io_services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Error,
                        message: message.clone(),
                    }));
                    TabStatus::Error(message)
                }
                None => TabStatus::Disconnected,
            };
            drop(io_services.ui_tx.send(UiEvent::TabStatusChanged {
                tab_id,
                status: final_status,
            }));
        });

        cx.notify();
    }

    fn spawn_terminal_output_tasks(
        services: &AppServices,
        tab_id: u64,
        engine: Arc<Mutex<TerminalEngine>>,
        input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
        mut output_rx: OutputReceiver,
        cancel: CancellationToken,
    ) {
        let ui_dirty_notify = Arc::new(tokio::sync::Notify::new());
        let dirty_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let dirty_for_ingest = dirty_flag.clone();
        let ingest_notify = ui_dirty_notify.clone();
        let ingest_ui_tx = services.ui_tx.clone();
        let ingest_cancel = cancel.clone();
        services.runtime.spawn(async move {
            loop {
                let batch = tokio::select! {
                    biased;
                    _ = ingest_cancel.cancelled() => break,
                    batch = output_rx.recv_batch(64) => match batch {
                        Some(batch) => batch,
                        None => break,
                    },
                };
                let mut actions_title = None;
                let mut clipboard_writes = Vec::new();
                let mut pty_writes = Vec::new();
                let mut clipboard_read_requested = false;
                if let Ok(mut guard) = engine.lock() {
                    for chunk in batch {
                        let actions = guard.feed_bytes(&chunk);
                        if let Some(new_title) = actions.title_changed {
                            actions_title = Some(new_title);
                        }
                        clipboard_writes.extend(actions.clipboard_writes);
                        pty_writes.extend(actions.pty_writes);
                        clipboard_read_requested |= actions.clipboard_read_requested;
                    }
                }
                for reply in pty_writes {
                    drop(input_tx.send(TerminalInputCommand::Bytes(reply)));
                }
                if clipboard_read_requested {
                    drop(ingest_ui_tx.send(UiEvent::ReadClipboardForTerminal { tab_id }));
                }
                if let Some(new_title) = actions_title {
                    drop(ingest_ui_tx.send(UiEvent::TabTitleChanged {
                        tab_id,
                        title: new_title,
                    }));
                }
                for text in clipboard_writes {
                    drop(ingest_ui_tx.send(UiEvent::WriteClipboard(text)));
                }
                dirty_for_ingest.store(true, std::sync::atomic::Ordering::Release);
                ingest_notify.notify_one();
            }
        });

        // Notify immediately on the first dirty frame for zero echo latency, then
        // coalesce bursts within a ~16 ms (~60 Hz) window.
        let redraw_ui_tx = services.ui_tx.clone();
        services.runtime.spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = ui_dirty_notify.notified() => {
                        if dirty_flag.swap(false, std::sync::atomic::Ordering::AcqRel) {
                            drop(redraw_ui_tx.send(UiEvent::TerminalDirty { tab_id }));
                            tokio::time::sleep(std::time::Duration::from_millis(16)).await;
                            if dirty_flag.swap(false, std::sync::atomic::Ordering::AcqRel) {
                                drop(redraw_ui_tx.send(UiEvent::TerminalDirty { tab_id }));
                            }
                        }
                    }
                }
            }
        });
    }

    /// Open the default local shell, or the discovered profile at `index`.
    pub(super) fn open_local_shell(
        &mut self,
        profile_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let profile = profile_index
            .and_then(|index| self.local_shells.get(index).cloned())
            .or_else(|| self.local_shells.first().cloned())
            .unwrap_or_else(fallback_local_profile);
        self.spawn_local_terminal_tab(profile, None, window, cx);
    }

    fn handle_paste_request(&mut self, tab_id: u64, text: String, cx: &mut Context<Self>) {
        self.dispatch_terminal_paste(tab_id, text, false, cx);
    }

    fn handle_snippet_terminal_run(&mut self, tab_id: u64, text: String, cx: &mut Context<Self>) {
        self.dispatch_terminal_paste(tab_id, text, true, cx);
    }

    fn dispatch_terminal_paste(
        &mut self,
        tab_id: u64,
        text: String,
        execute_after: bool,
        cx: &mut Context<Self>,
    ) {
        match evaluate_paste(&text, self.state.settings.terminal.paste_protection) {
            PasteDecision::Allow => {
                let payload = if execute_after {
                    text.trim_end_matches(['\r', '\n'])
                } else {
                    text.as_str()
                };
                self.send_encoded_paste(tab_id, payload, execute_after);
            }
            PasteDecision::PromptRequired {
                line_count,
                preview,
                contains_control_chars,
            } => {
                let (target_title, is_local_target) = self
                    .state
                    .tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .map(|tab| (tab.title.clone(), tab.target.is_local()))
                    .unwrap_or_else(|| (self.i18n.text("nav", "workspace").to_string(), false));
                let has_trailing_newline = text.ends_with('\n') || text.ends_with('\r');
                self.state.pending_pastes.push_back(PendingPasteDialog {
                    tab_id,
                    target_title,
                    is_local_target,
                    text,
                    line_count,
                    preview,
                    contains_control_chars,
                    has_trailing_newline,
                    execute_on_confirm: execute_after,
                });
                cx.notify();
            }
        }
    }

    fn send_encoded_paste(&mut self, tab_id: u64, text: &str, execute_after: bool) {
        if let Some(tab) = self
            .state
            .tabs
            .iter()
            .find(|item| item.id == tab_id && item.status == TabStatus::Connected)
            && let Ok(guard) = tab.engine.lock()
        {
            let encoded = guard.encode_paste(text);
            drop(tab.input_tx.send(TerminalInputCommand::Bytes(encoded)));
            if execute_after {
                drop(
                    tab.input_tx
                        .send(TerminalInputCommand::Bytes(b"\r".to_vec())),
                );
            }
        } else {
            self.state.set_toast(
                ToastTone::Warning,
                self.i18n
                    .text("terminal", "paste_target_closed")
                    .to_string(),
            );
        }
    }

    fn handle_save_folder(&mut self, cx: &mut Context<Self>) {
        let name = self
            .server_form
            .folder_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() {
            return;
        }
        let now_ms = current_epoch_ms();
        let renaming = self.state.renaming_folder_id.and_then(|id| {
            self.state
                .folders
                .iter()
                .find(|item| item.id == id)
                .cloned()
        });
        let folder = match renaming {
            Some(mut existing) => {
                existing.name = name;
                existing.updated_at_ms = now_ms;
                existing
            }
            None => {
                let parent_id = match self.state.folder_filter {
                    FolderFilter::Folder(id) => Some(id),
                    FolderFilter::All | FolderFilter::Ungrouped => None,
                };
                Folder {
                    id: FolderId::generate(),
                    name,
                    parent_id,
                    sort_order: self.state.folders.len() as i64,
                    created_at_ms: now_ms,
                    updated_at_ms: now_ms,
                }
            }
        };
        let services = self.services.clone();
        self.services.runtime.spawn(async move {
            match services.folders.save(&folder).await {
                Ok(()) => {
                    let (folders, servers, identities, settings) =
                        Self::load_snapshot(&services).await;
                    drop(services.ui_tx.send(UiEvent::FolderSaved {
                        folders,
                        servers,
                        identities,
                        settings,
                    }));
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
    }

    fn delete_identity_now(&self, identity_id: IdentityId) {
        let removed = self
            .state
            .identities
            .iter()
            .find(|item| item.id == identity_id)
            .cloned();
        let services = self.services.clone();
        let runtime = services.runtime.clone();
        runtime.spawn(async move {
            if let Err(err) = services.identities.delete(identity_id).await {
                drop(services.ui_tx.send(UiEvent::StatusToast {
                    tone: ToastTone::Error,
                    message: err.to_string(),
                }));
                return;
            }
            if let Some(identity) = removed {
                for secret_ref in [identity.secret_ref, identity.passphrase_ref]
                    .into_iter()
                    .flatten()
                {
                    if let Err(err) = services.secrets.delete(&secret_ref).await {
                        tracing::debug!(error = %err, "failed to delete orphaned identity secret");
                    }
                }
            }
            Self::spawn_reload_data(services);
        });
    }

    fn clear_identity_form_fields(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.identity_form
            .name
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.identity_form
            .username
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.identity_form
            .secret
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.identity_form
            .private_key
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.identity_form
            .passphrase
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
    }

    fn begin_edit_server(
        &mut self,
        server_id: ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self
            .state
            .servers
            .iter()
            .find(|item| item.id == server_id)
            .cloned()
        else {
            return;
        };
        self.state.editing_server_id = Some(server_id);
        self.state.server_editor_open = true;
        self.server_form.selected_folder_id = server.folder_id;
        self.server_form
            .name
            .update(cx, |i, cx| i.set_value(server.name, window, cx));
        self.server_form
            .host
            .update(cx, |i, cx| i.set_value(server.host, window, cx));
        self.server_form
            .port
            .update(cx, |i, cx| i.set_value(server.port.to_string(), window, cx));
        self.server_form.username.update(cx, |i, cx| {
            i.set_value(server.username.unwrap_or_default(), window, cx)
        });
        self.server_form
            .secret
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .private_key
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .passphrase
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .cf_client_secret
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form.selected_identity_id = server.identity_id;
        let synced_auth = server.auth_method.or_else(|| {
            server.identity_id.and_then(|id| {
                self.state
                    .identities
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.auth_method)
            })
        });
        self.server_form.auth_method = synced_auth.unwrap_or(AuthMethod::Password);
        match server.transport {
            TransportKind::DirectTcp => {
                self.server_form.transport_choice = ServerTransportChoice::DirectTcp;
                self.server_form.jump_server_id = None;
                self.server_form
                    .cf_hostname
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.server_form
                    .cf_client_id
                    .update(cx, |i, cx| i.set_value("", window, cx));
            }
            TransportKind::ProxyJump { jump_server_id } => {
                self.server_form.transport_choice = ServerTransportChoice::ProxyJump;
                self.server_form.jump_server_id = Some(jump_server_id);
                self.server_form
                    .cf_hostname
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.server_form
                    .cf_client_id
                    .update(cx, |i, cx| i.set_value("", window, cx));
            }
            TransportKind::CloudflareAccessWs { hostname, auth } => {
                self.server_form.jump_server_id = None;
                self.server_form
                    .cf_hostname
                    .update(cx, |i, cx| i.set_value(hostname, window, cx));
                match auth {
                    CloudflareAuthMode::ServiceToken { client_id, .. } => {
                        self.server_form.transport_choice =
                            ServerTransportChoice::CloudflareServiceToken;
                        self.server_form
                            .cf_client_id
                            .update(cx, |i, cx| i.set_value(client_id, window, cx));
                    }
                    CloudflareAuthMode::InteractiveSso { .. } => {
                        self.server_form.transport_choice =
                            ServerTransportChoice::CloudflareInteractiveSso;
                        self.server_form
                            .cf_client_id
                            .update(cx, |i, cx| i.set_value("", window, cx));
                    }
                }
            }
        }
        self.refresh_input_placeholders(window, cx);
        cx.notify();
    }

    fn cancel_edit_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.server_editor_open = false;
        self.state.editing_server_id = None;
        self.server_form.selected_folder_id = None;
        self.server_form
            .name
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .host
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .port
            .update(cx, |i, cx| i.set_value("22", window, cx));
        self.server_form
            .username
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .secret
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .private_key
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .passphrase
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .cf_hostname
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .cf_client_id
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form
            .cf_client_secret
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.server_form.selected_identity_id = None;
        self.server_form.jump_server_id = None;
        self.server_form.transport_choice = ServerTransportChoice::DirectTcp;
        self.focus_active_terminal_if_workspace(window, cx);
        cx.notify();
    }

    fn handle_save_server(
        &mut self,
        connect_after_save: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.server_form.name.read(cx).value().trim().to_string();
        let host = self.server_form.host.read(cx).value().trim().to_string();
        let port: u16 = self
            .server_form
            .port
            .read(cx)
            .value()
            .trim()
            .parse()
            .unwrap_or(22);
        let username = self
            .server_form
            .username
            .read(cx)
            .value()
            .trim()
            .to_string();
        let auth_method = self.server_form.auth_method;
        let raw_secret = match auth_method {
            AuthMethod::Password => self.server_form.secret.read(cx).value().to_string(),
            AuthMethod::PrivateKey => self.server_form.private_key.read(cx).value().to_string(),
            AuthMethod::SshAgent => String::new(),
        };
        let raw_passphrase = if auth_method == AuthMethod::PrivateKey {
            self.server_form.passphrase.read(cx).value().to_string()
        } else {
            String::new()
        };
        let cf_hostname = self
            .server_form
            .cf_hostname
            .read(cx)
            .value()
            .trim()
            .to_string();
        let cf_client_id = self
            .server_form
            .cf_client_id
            .read(cx)
            .value()
            .trim()
            .to_string();
        let cf_client_secret = self
            .server_form
            .cf_client_secret
            .read(cx)
            .value()
            .to_string();

        if name.is_empty() || host.is_empty() {
            self.state.toast_message =
                Some(self.i18n.text("servers", "validation_required").into());
            cx.notify();
            return;
        }

        let existing = self.state.editing_server_id.and_then(|edit_id| {
            self.state
                .servers
                .iter()
                .find(|item| item.id == edit_id)
                .cloned()
        });
        let session_only = self.server_form.session_only_secret;
        let selected_identity_id = self.server_form.selected_identity_id;
        let same_existing_identity = existing
            .as_ref()
            .is_some_and(|item| item.identity_id == selected_identity_id);
        let keeps_existing_inline_override = existing.as_ref().is_some_and(|item| {
            same_existing_identity
                && item.auth_method == Some(auth_method)
                && item.secret_ref.is_some()
                && auth_method != AuthMethod::SshAgent
        });
        let use_identity_auth = selected_identity_id.is_some()
            && raw_secret.is_empty()
            && !keeps_existing_inline_override;

        let (effective_auth_method, new_secret_ref, secret_ref, new_passphrase_ref, passphrase_ref) =
            if use_identity_auth {
                (None, None, None, None, None)
            } else {
                let new_secret = match (auth_method, raw_secret.is_empty()) {
                    (AuthMethod::Password, false) => {
                        Some(SecretKeyRef::generate(SecretKind::Password))
                    }
                    (AuthMethod::PrivateKey, false) => {
                        Some(SecretKeyRef::generate(SecretKind::PrivateKeyPem))
                    }
                    _ => None,
                };
                let inherited_secret = existing.as_ref().and_then(|item| {
                    if item.auth_method == Some(auth_method) && auth_method != AuthMethod::SshAgent
                    {
                        item.secret_ref.clone()
                    } else {
                        None
                    }
                });
                let new_passphrase = (auth_method == AuthMethod::PrivateKey
                    && !raw_passphrase.is_empty())
                .then(|| SecretKeyRef::generate(SecretKind::KeyPassphrase));
                let inherited_passphrase = existing.as_ref().and_then(|item| {
                    if auth_method == AuthMethod::PrivateKey
                        && item.auth_method == Some(AuthMethod::PrivateKey)
                        && new_secret.is_none()
                    {
                        item.passphrase_ref.clone()
                    } else {
                        None
                    }
                });
                (
                    Some(auth_method),
                    new_secret.clone(),
                    new_secret.or(inherited_secret),
                    new_passphrase.clone(),
                    new_passphrase.or(inherited_passphrase),
                )
            };

        let new_cf_secret_ref = (self.server_form.transport_choice
            == ServerTransportChoice::CloudflareServiceToken
            && !cf_client_secret.is_empty())
        .then(|| SecretKeyRef::generate(SecretKind::CloudflareServiceTokenSecret));
        let existing_cf_secret_ref = existing.as_ref().and_then(|item| match &item.transport {
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::ServiceToken { secret_ref, .. },
                ..
            } => Some(secret_ref.clone()),
            _ => None,
        });
        let cf_secret_ref = new_cf_secret_ref.clone().or(existing_cf_secret_ref);

        let transport = match self.server_form.transport_choice {
            ServerTransportChoice::DirectTcp => TransportKind::DirectTcp,
            ServerTransportChoice::ProxyJump => match self.server_form.jump_server_id {
                Some(id) => TransportKind::ProxyJump { jump_server_id: id },
                None => {
                    self.state.toast_message =
                        Some(self.i18n.text("servers", "validation_bastion").into());
                    cx.notify();
                    return;
                }
            },
            ServerTransportChoice::CloudflareServiceToken => match cf_secret_ref {
                Some(reference) if !cf_client_id.is_empty() => TransportKind::CloudflareAccessWs {
                    hostname: if cf_hostname.is_empty() {
                        host.clone()
                    } else {
                        cf_hostname
                    },
                    auth: CloudflareAuthMode::ServiceToken {
                        client_id: cf_client_id,
                        secret_ref: reference,
                    },
                },
                _ => {
                    self.state.toast_message =
                        Some(self.i18n.text("servers", "validation_cf_token").into());
                    cx.notify();
                    return;
                }
            },
            ServerTransportChoice::CloudflareInteractiveSso => {
                let effective_hostname = if cf_hostname.is_empty() {
                    host.clone()
                } else {
                    cf_hostname
                };
                // Preserve cached SSO JWT only when keeping Interactive SSO for the same hostname.
                let (jwt_ref, jwt_expires_at_ms) = existing
                    .as_ref()
                    .and_then(|item| match &item.transport {
                        TransportKind::CloudflareAccessWs {
                            hostname: prev_hostname,
                            auth:
                                CloudflareAuthMode::InteractiveSso {
                                    jwt_ref,
                                    jwt_expires_at_ms,
                                },
                        } if prev_hostname.eq_ignore_ascii_case(&effective_hostname) => {
                            Some((jwt_ref.clone(), *jwt_expires_at_ms))
                        }
                        _ => None,
                    })
                    .unwrap_or((None, None));
                TransportKind::CloudflareAccessWs {
                    hostname: effective_hostname,
                    auth: CloudflareAuthMode::InteractiveSso {
                        jwt_ref,
                        jwt_expires_at_ms,
                    },
                }
            }
        };

        let retained_refs: Vec<String> = [
            secret_ref.as_ref(),
            passphrase_ref.as_ref(),
            match &transport {
                TransportKind::CloudflareAccessWs {
                    auth: CloudflareAuthMode::ServiceToken { secret_ref, .. },
                    ..
                } => Some(secret_ref),
                TransportKind::CloudflareAccessWs {
                    auth: CloudflareAuthMode::InteractiveSso { jwt_ref, .. },
                    ..
                } => jwt_ref.as_ref(),
                _ => None,
            },
        ]
        .into_iter()
        .flatten()
        .map(SecretKeyRef::as_key_string)
        .collect();
        let superseded_refs: Vec<SecretKeyRef> = existing
            .as_ref()
            .into_iter()
            .flat_map(|item| {
                [
                    item.secret_ref.clone(),
                    item.passphrase_ref.clone(),
                    match &item.transport {
                        TransportKind::CloudflareAccessWs {
                            auth: CloudflareAuthMode::ServiceToken { secret_ref, .. },
                            ..
                        } => Some(secret_ref.clone()),
                        TransportKind::CloudflareAccessWs {
                            auth: CloudflareAuthMode::InteractiveSso { jwt_ref, .. },
                            ..
                        } => jwt_ref.clone(),
                        _ => None,
                    },
                ]
            })
            .flatten()
            .filter(|old_ref| !retained_refs.contains(&old_ref.as_key_string()))
            .collect();

        let now_ms = current_epoch_ms();
        let folder_id = self.server_form.selected_folder_id;
        let profile = ServerProfile {
            id: existing
                .as_ref()
                .map(|item| item.id)
                .unwrap_or_else(ServerId::generate),
            folder_id,
            name,
            host,
            port,
            username: (!username.is_empty()).then_some(username),
            identity_id: selected_identity_id,
            auth_method: effective_auth_method,
            secret_ref,
            passphrase_ref,
            transport,
            keepalive: existing
                .as_ref()
                .map(|item| item.keepalive)
                .unwrap_or_default(),
            created_at_ms: existing
                .as_ref()
                .map(|item| item.created_at_ms)
                .unwrap_or(now_ms),
            updated_at_ms: now_ms,
        };

        let services = self.services.clone();
        let keyring_notice = self
            .i18n
            .text("app", "keyring_unavailable_notice")
            .to_string();
        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let secrets_to_save = [
                (new_secret_ref, raw_secret),
                (new_passphrase_ref, raw_passphrase),
                (new_cf_secret_ref, cf_client_secret),
            ];
            let mut saved_refs = Vec::new();
            for (reference_opt, raw_value) in secrets_to_save {
                if let Some(reference) = reference_opt {
                    let value = SecretString::new(raw_value);
                    let result = if session_only {
                        services.secrets.set_session_only(&reference, value)
                    } else {
                        services.secrets.set_persistent(&reference, value).await
                    };
                    if let Err(err) = result {
                        for rollback_ref in saved_refs {
                            if let Err(del_err) = services.secrets.delete(&rollback_ref).await {
                                tracing::debug!(error = %del_err, "failed to roll back unsaved server secret");
                            }
                        }
                        if err == DomainError::KeyringUnavailable {
                            drop(
                                services
                                    .ui_tx
                                    .send(UiEvent::KeyringUnavailable(keyring_notice)),
                            );
                        } else {
                            drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                        }
                        return;
                    }
                    saved_refs.push(reference);
                }
            }
            match services.servers.save(&profile).await {
                Ok(()) => {
                    for old_ref in superseded_refs {
                        if let Err(err) = services.secrets.delete(&old_ref).await {
                            tracing::debug!(error = %err, "failed to delete superseded server secret");
                        }
                    }
                    drop(_settings_guard);
                    let (folders, servers, identities, settings) =
                        Self::load_snapshot(&services).await;
                    drop(services.ui_tx.send(UiEvent::ServerSaved {
                        folders,
                        servers,
                        identities,
                        settings,
                        connect_after_save: connect_after_save.then_some(profile.id),
                    }));
                }
                Err(err) => {
                    for rollback_ref in saved_refs {
                        if let Err(del_err) = services.secrets.delete(&rollback_ref).await {
                            tracing::debug!(error = %del_err, "failed to roll back server secret after save error");
                        }
                    }
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                }
            }
        });
    }

    fn handle_save_identity(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let name = self.identity_form.name.read(cx).value().trim().to_string();
        let username = self
            .identity_form
            .username
            .read(cx)
            .value()
            .trim()
            .to_string();
        let auth_method = self.identity_form.auth_method;
        let raw_secret = match auth_method {
            AuthMethod::Password => self.identity_form.secret.read(cx).value().to_string(),
            AuthMethod::PrivateKey => self.identity_form.private_key.read(cx).value().to_string(),
            AuthMethod::SshAgent => String::new(),
        };
        let raw_passphrase = if auth_method == AuthMethod::PrivateKey {
            self.identity_form.passphrase.read(cx).value().to_string()
        } else {
            String::new()
        };
        if name.is_empty() || username.is_empty() {
            return;
        }
        let secret_ref = match (auth_method, raw_secret.is_empty()) {
            (AuthMethod::Password, false) => Some(SecretKeyRef::generate(SecretKind::Password)),
            (AuthMethod::PrivateKey, false) => {
                Some(SecretKeyRef::generate(SecretKind::PrivateKeyPem))
            }
            _ => None,
        };
        let passphrase_ref = (auth_method == AuthMethod::PrivateKey && !raw_passphrase.is_empty())
            .then(|| SecretKeyRef::generate(SecretKind::KeyPassphrase));
        let now_ms = current_epoch_ms();
        let identity = Identity {
            id: IdentityId::generate(),
            name,
            username,
            auth_method,
            secret_ref: secret_ref.clone(),
            passphrase_ref: passphrase_ref.clone(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let services = self.services.clone();
        let session_only = self.server_form.session_only_secret;
        let keyring_notice = self
            .i18n
            .text("app", "keyring_unavailable_notice")
            .to_string();
        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let mut saved_refs = Vec::new();
            for (reference_opt, raw_value) in [
                (secret_ref, raw_secret),
                (passphrase_ref, raw_passphrase),
            ] {
                if let Some(reference) = reference_opt {
                    let value = SecretString::new(raw_value);
                    let result = if session_only {
                        services.secrets.set_session_only(&reference, value)
                    } else {
                        services.secrets.set_persistent(&reference, value).await
                    };
                    if let Err(err) = result {
                        for rollback_ref in saved_refs {
                            if let Err(del_err) = services.secrets.delete(&rollback_ref).await {
                                tracing::debug!(error = %del_err, "failed to roll back unsaved identity secret");
                            }
                        }
                        if err == DomainError::KeyringUnavailable {
                            drop(
                                services
                                    .ui_tx
                                    .send(UiEvent::KeyringUnavailable(keyring_notice)),
                            );
                        } else {
                            drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                        }
                        return;
                    }
                    saved_refs.push(reference);
                }
            }
            match services.identities.save(&identity).await {
                Ok(()) => {
                    drop(_settings_guard);
                    let (folders, servers, identities, settings) =
                        Self::load_snapshot(&services).await;
                    drop(services.ui_tx.send(UiEvent::IdentitySaved {
                        folders,
                        servers,
                        identities,
                        settings,
                    }));
                }
                Err(err) => {
                    for rollback_ref in saved_refs {
                        if let Err(del_err) = services.secrets.delete(&rollback_ref).await {
                            tracing::debug!(error = %del_err, "failed to roll back identity secret after save error");
                        }
                    }
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                }
            }
        });
    }

    fn handle_import_known_hosts(&self) {
        let Some(path) = default_known_hosts_path() else {
            drop(self.services.ui_tx.send(UiEvent::Toast(
                self.i18n.text("identities", "known_hosts_missing").into(),
            )));
            return;
        };
        let services = self.services.clone();
        let now_ms = current_epoch_ms();
        self.services.runtime.spawn(async move {
            match import_known_hosts_file(&services.storage, &path, now_ms).await {
                Ok(summary) => drop(services.ui_tx.send(UiEvent::KnownHostsImported(summary))),
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
    }

    fn handle_revoke_host_key(&self, mut record: HostKeyRecord) {
        record.trust_state = TrustState::Revoked;
        record.last_seen_ms = current_epoch_ms();
        let services = self.services.clone();
        let toast_msg = self
            .i18n
            .text("identities", "host_key_revoked_toast")
            .to_string();
        self.services.runtime.spawn(async move {
            match services.host_keys.save_revoked(&record).await {
                Ok(()) => {
                    drop(services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Warning,
                        message: toast_msg,
                    }));
                    Self::spawn_reload_data(services);
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::StatusToast {
                    tone: ToastTone::Error,
                    message: err.to_string(),
                })),
            }
        });
    }

    fn handle_delete_host_key(&self, id: HostKeyId) {
        let services = self.services.clone();
        let toast_msg = self
            .i18n
            .text("identities", "host_key_deleted_toast")
            .to_string();
        self.services.runtime.spawn(async move {
            match services.host_keys.delete(id).await {
                Ok(()) => {
                    drop(services.ui_tx.send(UiEvent::StatusToast {
                        tone: ToastTone::Success,
                        message: toast_msg,
                    }));
                    Self::spawn_reload_data(services);
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::StatusToast {
                    tone: ToastTone::Error,
                    message: err.to_string(),
                })),
            }
        });
    }

    fn build_remote_desktop_callbacks(app_weak: &WeakEntity<Self>) -> RemoteDesktopEditorCallbacks {
        RemoteDesktopEditorCallbacks {
            on_open_new: {
                let weak = app_weak.clone();
                Rc::new(move |window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.cancel_edit_remote_desktop(window, app_cx);
                        app.state.remote_desktop_editor_open = true;
                        app_cx.notify();
                    }));
                })
            },
            on_set_protocol: {
                let weak = app_weak.clone();
                Rc::new(move |protocol, window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.set_remote_desktop_protocol(protocol, window, app_cx);
                    }));
                })
            },
            on_set_ssh_tunnel: {
                let weak = app_weak.clone();
                Rc::new(move |tunnel, _window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.use_ssh_tunnel = tunnel;
                        app_cx.notify();
                    }));
                })
            },
            on_select_server: {
                let weak = app_weak.clone();
                Rc::new(move |server_id, _window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.selected_server_id = server_id;
                        app_cx.notify();
                    }));
                })
            },
            on_toggle_clipboard: {
                let weak = app_weak.clone();
                Rc::new(move |_window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.enable_clipboard =
                            !app.remote_desktop_form.enable_clipboard;
                        app_cx.notify();
                    }));
                })
            },
            on_toggle_audio: {
                let weak = app_weak.clone();
                Rc::new(move |_window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.enable_audio =
                            !app.remote_desktop_form.enable_audio;
                        app_cx.notify();
                    }));
                })
            },
            on_toggle_dynamic_resize: {
                let weak = app_weak.clone();
                Rc::new(move |_window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.enable_dynamic_resize =
                            !app.remote_desktop_form.enable_dynamic_resize;
                        app_cx.notify();
                    }));
                })
            },
            on_clear_certificate: {
                let weak = app_weak.clone();
                Rc::new(move |_window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.preserved_tls_fingerprint = None;
                        app.remote_desktop_form.shared_folders.clear();
                        app_cx.notify();
                    }));
                })
            },
            on_toggle_share_read_only: {
                let weak = app_weak.clone();
                Rc::new(move |_window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.share_read_only =
                            !app.remote_desktop_form.share_read_only;
                        app_cx.notify();
                    }));
                })
            },
            on_add_share: {
                let weak = app_weak.clone();
                Rc::new(move |window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.add_remote_desktop_share(window, app_cx);
                    }));
                })
            },
            on_remove_share: {
                let weak = app_weak.clone();
                Rc::new(move |index, _window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        if index < app.remote_desktop_form.shared_folders.len() {
                            app.remote_desktop_form.shared_folders.remove(index);
                            app_cx.notify();
                        }
                    }));
                })
            },
            on_toggle_session_only: {
                let weak = app_weak.clone();
                Rc::new(move |_window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.remote_desktop_form.session_only_password =
                            !app.remote_desktop_form.session_only_password;
                        app_cx.notify();
                    }));
                })
            },
            on_save_profile: {
                let weak = app_weak.clone();
                Rc::new(move |window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.handle_save_remote_desktop(false, window, app_cx);
                    }));
                })
            },
            on_save_and_connect: {
                let weak = app_weak.clone();
                Rc::new(move |window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.handle_save_remote_desktop(true, window, app_cx);
                    }));
                })
            },
            on_cancel_edit: {
                let weak = app_weak.clone();
                Rc::new(move |window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.cancel_edit_remote_desktop(window, app_cx);
                    }));
                })
            },
            on_edit_profile: {
                let weak = app_weak.clone();
                Rc::new(move |profile_id, window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.begin_edit_remote_desktop(profile_id, window, app_cx);
                    }));
                })
            },
            on_connect_profile: {
                let weak = app_weak.clone();
                Rc::new(move |profile_id, window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.open_remote_desktop_tab(profile_id, true, window, app_cx);
                    }));
                })
            },
            on_delete_profile: {
                let weak = app_weak.clone();
                Rc::new(move |profile_id, _window, cx| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.handle_delete_remote_desktop(profile_id, app_cx);
                    }));
                })
            },
        }
    }
}

impl Render for ToriiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state.clear_server_form {
            self.state.clear_server_form = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.cancel_edit_server(window, app_cx);
                }));
            });
        }
        if self.state.clear_identity_form {
            self.state.clear_identity_form = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.clear_identity_form_fields(window, app_cx);
                }));
            });
        }
        if self.state.clear_folder_form {
            self.state.clear_folder_form = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.server_form.folder_name.update(app_cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                }));
            });
        }
        if self.state.clear_remote_desktop_form {
            self.state.clear_remote_desktop_form = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.cancel_edit_remote_desktop(window, app_cx);
                }));
            });
        }
        if let Some(server_id) = self.state.pending_connect_server_id.take() {
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.open_saved_server(server_id, window, app_cx);
                }));
            });
        }
        if let Some(profile_id) = self.state.pending_connect_remote_desktop_id.take() {
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.open_remote_desktop_tab(profile_id, true, window, app_cx);
                }));
            });
        }
        if self.state.settings_refresh_form {
            self.state.settings_refresh_form = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    let settings = app.state.settings.clone();
                    let terminal = settings.terminal;
                    app.refresh_font_dropdown(window, app_cx);
                    for (input, value) in [
                        (
                            &app.settings_form.font_size,
                            format!("{:.1}", terminal.font_size),
                        ),
                        (
                            &app.settings_form.scrollback_lines,
                            terminal.scrollback_lines.to_string(),
                        ),
                        (
                            &app.settings_form.local_shell_program,
                            terminal.local_shell_program.unwrap_or_default(),
                        ),
                        (
                            &app.settings_form.vault.auto_lock_mins,
                            settings.local_vault_auto_lock_mins.to_string(),
                        ),
                    ] {
                        input.update(app_cx, |input, cx| input.set_value(value, window, cx));
                    }
                    apply_ui_theme(settings.ui_theme, window, app_cx);
                    app.refresh_input_placeholders(window, app_cx);
                    app.apply_live_terminal_settings(app_cx);
                    app_cx.notify();
                }));
            });
        }
        if self.state.sync_refresh_form {
            self.state.sync_refresh_form = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    let sync = app.state.settings.sync.clone();
                    app.settings_form
                        .sync
                        .reload_from_settings(&sync, window, app_cx);
                    app_cx.notify();
                }));
            });
        }
        if self.state.pending_focus_terminal {
            self.state.pending_focus_terminal = false;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.focus_active_terminal_if_workspace(window, app_cx);
                }));
            });
        }
        if !self.pending_editor_open.is_empty() {
            let pending = std::mem::take(&mut self.pending_editor_open);
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    for (workspace_id, pane_id, path) in pending {
                        app.open_remote_editor(workspace_id, pane_id, path, window, app_cx);
                    }
                }));
            });
        }
        let app_weak = cx.entity().downgrade();

        let on_select_section = {
            let weak = app_weak.clone();
            Rc::new(
                move |section: NavSection, window: &mut Window, cx: &mut App| {
                    drop(weak.update(cx, |app, app_cx| {
                        app.navigate_to_section(section, Some(window), app_cx);
                        app_cx.notify();
                    }));
                },
            )
        };
        let on_toggle_collapse = {
            let weak = app_weak.clone();
            Rc::new(move |_window: &mut Window, cx: &mut App| {
                drop(weak.update(cx, |app, app_cx| {
                    app.state.sidebar_collapsed = !app.state.sidebar_collapsed;
                    app_cx.notify();
                }));
            })
        };

        let closed_tab_undo = if self.state.undo_banner_visible {
            self.state.closed_tabs_undo.back()
        } else {
            None
        };
        let on_reopen_closed_tab: crate::components::ActionCallback = {
            let weak = app_weak.clone();
            Rc::new(move |window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.reopen_closed_tab(window, app_cx);
                }));
            })
        };
        let on_dismiss_closed_tab: crate::components::ActionCallback = {
            let weak = app_weak.clone();
            Rc::new(move |_window, cx| {
                drop(weak.update(cx, |app, app_cx| {
                    app.state.dismiss_closed_tab_undo();
                    app_cx.notify();
                }));
            })
        };

        let sidebar = render_sidebar(
            SidebarProps {
                active: self.state.active_section,
                collapsed: self.state.sidebar_collapsed,
                width_px: self.state.sidebar_width_px(),
                resizing: self.state.sidebar_resizing,
                ctrl_held: self.state.ctrl_held,
                redaction: self.state.privacy_redaction,
                workspace_tabs: &self.state.workspace_tabs,
                workspace_layouts: &self.state.workspace_layouts,
                active_tab_id: self.state.active_tab_id,
                servers: &self.state.servers,
                remote_desktops: &self.state.remote_desktops,
                library_counts: LibraryCounts {
                    servers: self.state.servers.len(),
                    identities: self.state.identities.len(),
                    snippets: self.state.snippets.len(),
                    port_forwards: self.state.port_forwards.len(),
                    remote_desktops: self.state.remote_desktops.len(),
                },
                closed_tab_undo,
                sync_enabled: self.state.settings.sync.enabled,
                sync_ui: &self.state.sync_ui,
                i18n: &self.i18n,
                vault_status: self.state.vault_status,
                has_local_shells: !self.local_shells.is_empty(),
                on_select: on_select_section,
                on_open_local: {
                    let weak = app_weak.clone();
                    Rc::new(move |window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.open_local_shell(Some(0), window, app_cx);
                        }));
                    })
                },
                on_cycle_privacy: {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            let next = app.state.privacy_redaction.next();
                            app.set_privacy_redaction(next, app_cx);
                            app_cx.notify();
                        }));
                    })
                },
                on_disable_privacy: {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.set_privacy_redaction(PrivacyRedactionLevel::Off, app_cx);
                            app_cx.notify();
                        }));
                    })
                },
                on_select_workspace: {
                    let weak = app_weak.clone();
                    Rc::new(move |ws_id: u64, window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.active_tab_id = Some(ws_id);
                            app.state.active_section = NavSection::Workspace;
                            app.sync_monitor_visibility(app_cx);
                            app.focus_active_terminal_if_workspace(window, app_cx);
                            app_cx.notify();
                        }));
                    })
                },
                on_select_pane: {
                    let weak = app_weak.clone();
                    Rc::new(move |(ws_id, pane_id): (u64, PaneId), window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.active_tab_id = Some(ws_id);
                            app.state.active_section = NavSection::Workspace;
                            if let Some(layout) = app.state.workspace_layouts.get_mut(&ws_id) {
                                layout.select(pane_id);
                            }
                            app.state.sync_workspace_status(ws_id);
                            app.sync_monitor_visibility(app_cx);
                            app.focus_active_terminal_if_workspace(window, app_cx);
                            app_cx.notify();
                        }));
                    })
                },
                on_close_workspace: {
                    let weak = app_weak.clone();
                    Rc::new(move |ws_id: u64, _window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.close_workspace_tab(ws_id, app_cx);
                        }));
                    })
                },
                on_reopen_closed_tab: on_reopen_closed_tab.clone(),
                on_dismiss_closed_tab: on_dismiss_closed_tab.clone(),
                on_toggle_collapse,
                on_start_resize: {
                    let weak = app_weak.clone();
                    Rc::new(move |mouse_x: f32, _window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            let current = app.state.sidebar_width_px();
                            app.state.sidebar_resizing = true;
                            app.state.sidebar_resize_grab_offset_px = mouse_x - current;
                            app_cx.notify();
                        }));
                    })
                },
                on_reset_width: {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.sidebar_resizing = false;
                            app.state.reset_sidebar_width();
                            app_cx.notify();
                        }));
                    })
                },
                on_vault_action: {
                    let weak = app_weak.clone();
                    Rc::new(move |window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.handle_sidebar_vault_action(window, app_cx);
                        }));
                    })
                },
                on_sync_action: {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            if app.state.settings.sync.enabled {
                                app.handle_sync_now(false, app_cx);
                            } else {
                                app.state.active_section = NavSection::Settings;
                                app.sync_monitor_visibility(app_cx);
                                app_cx.notify();
                            }
                        }));
                    })
                },
            },
            cx,
        );

        let connected_servers: HashSet<ServerId> = self
            .state
            .workspace_tabs
            .iter()
            .filter(|tab| matches!(tab.status, TabStatus::Connected))
            .filter_map(|tab| tab.target.remote_server_id())
            .collect();
        let sidebar_width = if self.state.sidebar_collapsed {
            SIDEBAR_COLLAPSED_PX
        } else {
            self.state.sidebar_width_px()
        };
        let detail_width_px = (f32::from(window.viewport_size().width) - sidebar_width).max(320.0);

        let content = match self.state.active_section {
            NavSection::Home => {
                let on_quick_connect = {
                    let weak = app_weak.clone();
                    Rc::new(move |window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.handle_quick_connect(window, app_cx);
                        }));
                    })
                };
                let on_run_recent_command = {
                    let weak = app_weak.clone();
                    Rc::new(move |cmd: String, window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            if let Some(parsed) = parse_quick_connect_input(&cmd) {
                                app.spawn_quick_connect_parsed(parsed, window, app_cx);
                            }
                        }));
                    })
                };
                let on_connect_server_tool = {
                    let weak = app_weak.clone();
                    Rc::new(
                        move |(server_id, tool): (ServerId, PaneTool),
                              window: &mut Window,
                              cx: &mut App| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.open_saved_server_with_tool(server_id, tool, window, app_cx);
                            }));
                        },
                    )
                };
                let on_apply_suggestion = {
                    let weak = app_weak.clone();
                    Rc::new(
                        move |suggested: String, window: &mut Window, cx: &mut App| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.quick_connect.command.update(app_cx, |input, cx| {
                                    input.set_value(suggested, window, cx);
                                });
                                app_cx.notify();
                            }));
                        },
                    )
                };
                let on_edit_server = {
                    let weak = app_weak.clone();
                    Rc::new(
                        move |server_id: ServerId, window: &mut Window, cx: &mut App| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.begin_edit_server(server_id, window, app_cx);
                            }));
                        },
                    )
                };
                let on_new_server = {
                    let weak = app_weak.clone();
                    Rc::new(move |window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.cancel_edit_server(window, app_cx);
                            app.state.server_editor_open = true;
                            app_cx.notify();
                        }));
                    })
                };
                let on_show_all_servers = {
                    let weak = app_weak.clone();
                    Rc::new(move |_window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.navigate_to(NavSection::Servers);
                            app.sync_monitor_visibility(app_cx);
                            app_cx.notify();
                        }));
                    })
                };
                let on_hover_server = {
                    let weak = app_weak.clone();
                    Rc::new(
                        move |(server_id, is_hovered), _window: &mut Window, cx: &mut App| {
                            drop(weak.update(cx, |app, app_cx| {
                                if is_hovered {
                                    if app.state.hovered_server_id != Some(server_id) {
                                        app.state.hovered_server_id = Some(server_id);
                                        app_cx.notify();
                                    }
                                } else if app.state.hovered_server_id == Some(server_id) {
                                    app.state.hovered_server_id = None;
                                    app_cx.notify();
                                }
                            }));
                        },
                    )
                };
                let on_toggle_servers_collapsed: crate::components::ActionCallback = {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.home_servers_collapsed = !app.state.home_servers_collapsed;
                            app_cx.notify();
                        }));
                    })
                };
                let on_open_local = {
                    let weak = app_weak.clone();
                    Rc::new(move |window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.open_local_shell(Some(0), window, app_cx);
                        }));
                    })
                };
                render_home_view(
                    HomeViewProps {
                        form: &self.quick_connect,
                        servers: &self.state.servers,
                        folders: &self.state.folders,
                        identities: &self.state.identities,
                        connected_servers: &connected_servers,
                        latest_samples: &self.state.latest_monitor_samples,
                        recent_commands: &self.state.recent_quick_connects,
                        hovered_server_id: self.state.hovered_server_id,
                        redaction: self.state.privacy_redaction,
                        container_width_px: detail_width_px,
                        servers_collapsed: self.state.home_servers_collapsed,
                        has_local_shells: !self.local_shells.is_empty(),
                        i18n: &self.i18n,
                        on_quick_connect,
                        on_apply_suggestion,
                        on_run_recent_command,
                        on_connect_server_tool,
                        on_edit_server,
                        on_hover_server,
                        on_new_server,
                        on_open_local,
                        on_show_all_servers,
                        on_toggle_servers_collapsed,
                    },
                    window,
                    cx,
                )
                .into_any_element()
            }
            NavSection::Servers => {
                let callbacks = ServersViewCallbacks {
                    on_select_protocol: {
                        let weak = app_weak.clone();
                        Rc::new(move |proto, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.servers_protocol_filter = proto;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_select_view_mode: {
                        let weak = app_weak.clone();
                        Rc::new(move |mode, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.servers_view_mode = mode;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_clear_filters: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.folder_filter = FolderFilter::All;
                                app.state.servers_protocol_filter = ServersProtocolFilter::All;
                                app.servers_search_input.update(app_cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                                app_cx.notify();
                            }));
                        })
                    },
                    on_toggle_open_terminals_menu: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.open_terminals_menu_open =
                                    !app.state.open_terminals_menu_open;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_close_open_terminals_menu: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.open_terminals_menu_open = false;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_focus_workspace: {
                        let weak = app_weak.clone();
                        Rc::new(move |ws_id: u64, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.active_tab_id = Some(ws_id);
                                app.state.active_section = NavSection::Workspace;
                                app.sync_monitor_visibility(app_cx);
                                app.focus_active_terminal_if_workspace(window, app_cx);
                                app_cx.notify();
                            }));
                        })
                    },
                    on_open_new_server: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.cancel_edit_server(window, app_cx);
                                app.state.server_editor_open = true;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_open_new_folder: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.renaming_folder_id = None;
                                app.server_form.folder_name.update(app_cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                                app.state.folder_modal_open = true;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_rename_folder: {
                        let weak = app_weak.clone();
                        Rc::new(move |folder_id, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                if let Some(folder) =
                                    app.state.folders.iter().find(|item| item.id == folder_id)
                                {
                                    let existing_name = folder.name.clone();
                                    app.state.renaming_folder_id = Some(folder_id);
                                    app.server_form.folder_name.update(app_cx, |input, cx| {
                                        input.set_value(existing_name, window, cx);
                                    });
                                    app.state.folder_modal_open = true;
                                    app_cx.notify();
                                }
                            }));
                        })
                    },
                    on_delete_folder: {
                        let weak = app_weak.clone();
                        Rc::new(move |folder_id, _window, cx| {
                            drop(weak.update(cx, |app, _app_cx| {
                                if app.state.renaming_folder_id == Some(folder_id) {
                                    app.state.renaming_folder_id = None;
                                    app.state.folder_modal_open = false;
                                    app.state.clear_folder_form = true;
                                }
                                if app.state.folder_filter == FolderFilter::Folder(folder_id) {
                                    app.state.folder_filter = FolderFilter::All;
                                }
                                let services = app.services.clone();
                                let runtime = services.runtime.clone();
                                runtime.spawn(async move {
                                    if let Err(err) = services.folders.delete(folder_id).await {
                                        drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                                    }
                                    Self::spawn_reload_data(services);
                                });
                            }));
                        })
                    },
                    on_edit_server: {
                        let weak = app_weak.clone();
                        Rc::new(move |server_id, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.begin_edit_server(server_id, window, app_cx);
                            }));
                        })
                    },
                    on_hover_server: {
                        let weak = app_weak.clone();
                        Rc::new(
                            move |(server_id, is_hovered), _window: &mut Window, cx: &mut App| {
                                drop(weak.update(cx, |app, app_cx| {
                                    if is_hovered {
                                        if app.state.hovered_server_id != Some(server_id) {
                                            app.state.hovered_server_id = Some(server_id);
                                            app_cx.notify();
                                        }
                                    } else if app.state.hovered_server_id == Some(server_id) {
                                        app.state.hovered_server_id = None;
                                        app_cx.notify();
                                    }
                                }));
                            },
                        )
                    },
                    on_connect_server: {
                        let weak = app_weak.clone();
                        Rc::new(move |server_id, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.open_saved_server(server_id, window, app_cx);
                            }));
                        })
                    },
                    on_connect_server_tool: {
                        let weak = app_weak.clone();
                        Rc::new(move |(server_id, tool), window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.open_saved_server_with_tool(server_id, tool, window, app_cx);
                            }));
                        })
                    },
                    on_connect_remote_desktop: {
                        let weak = app_weak.clone();
                        Rc::new(move |profile_id, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.open_remote_desktop_tab(profile_id, true, window, app_cx);
                            }));
                        })
                    },
                    on_delete_server: {
                        let weak = app_weak.clone();
                        Rc::new(move |server_id, _window, cx| {
                            drop(weak.update(cx, |app, _app_cx| {
                                let removed_profile = app
                                    .state
                                    .servers
                                    .iter()
                                    .find(|item| item.id == server_id)
                                    .cloned();
                                let services = app.services.clone();
                                let runtime = services.runtime.clone();
                                runtime.spawn(async move {
                                    let latest_profile = match services.servers.get(server_id).await
                                    {
                                        Ok(found) => found.or(removed_profile),
                                        Err(err) => {
                                            tracing::debug!(error = %err, "failed to load latest server before delete");
                                            removed_profile
                                        }
                                    };
                                    if let Err(err) = services.servers.delete(server_id).await {
                                        drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                                        return;
                                    }
                                    if let Err(err) = services
                                        .forward_manager
                                        .stop_for_server(server_id)
                                        .await
                                    {
                                        tracing::warn!(error = %err, %server_id, "failed stopping forwards for deleted server");
                                    }
                                    services.pool.disconnect(server_id).await;
                                    if let Some(profile) = latest_profile {
                                        for secret_ref in [
                                            profile.secret_ref,
                                            profile.passphrase_ref,
                                            match profile.transport {
                                                TransportKind::CloudflareAccessWs {
                                                    auth:
                                                        CloudflareAuthMode::ServiceToken {
                                                            secret_ref,
                                                            ..
                                                        },
                                                    ..
                                                } => Some(secret_ref),
                                                TransportKind::CloudflareAccessWs {
                                                    auth:
                                                        CloudflareAuthMode::InteractiveSso {
                                                            jwt_ref,
                                                            ..
                                                        },
                                                    ..
                                                } => jwt_ref,
                                                _ => None,
                                            },
                                        ]
                                        .into_iter()
                                        .flatten()
                                        {
                                            if let Err(err) =
                                                services.secrets.delete(&secret_ref).await
                                            {
                                                tracing::debug!(error = %err, "failed to delete orphaned server secret");
                                            }
                                        }
                                    }
                                    Self::spawn_reload_data(services);
                                });
                            }));
                        })
                    },
                    on_open_local_shell: {
                        let weak = app_weak.clone();
                        Rc::new(move |index: usize, window: &mut Window, cx: &mut App| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.open_local_shell(Some(index), window, app_cx);
                            }));
                        })
                    },
                };
                render_servers_view(
                    &self.state.folders,
                    &self.state.servers,
                    &self.state.remote_desktops,
                    &self.state.identities,
                    &connected_servers,
                    &self.state.latest_monitor_samples,
                    &self.state.workspace_tabs,
                    self.state.folder_filter,
                    self.state.servers_protocol_filter,
                    self.state.servers_view_mode,
                    self.state.hovered_server_id,
                    self.state.privacy_redaction,
                    &self.servers_search_input,
                    self.state.open_terminals_menu_open,
                    &self.local_shells,
                    detail_width_px,
                    &self.i18n,
                    &callbacks,
                    window,
                    cx,
                )
                .into_any_element()
            }
            NavSection::Identities => render_identities_view(
                &self.state.identities,
                &self.state.servers,
                &self.state.host_keys,
                self.state.privacy_redaction,
                &self.i18n,
                {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.identity_editor_open = true;
                            app_cx.notify();
                        }));
                    })
                },
                {
                    let weak = app_weak.clone();
                    Rc::new(move |identity_id, _window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            let affected: Vec<String> = app
                                .state
                                .servers
                                .iter()
                                .filter(|server| server.identity_id == Some(identity_id))
                                .map(|server| server.name.clone())
                                .collect();
                            if affected.is_empty() {
                                app.delete_identity_now(identity_id);
                            } else {
                                let identity_name = app
                                    .state
                                    .identities
                                    .iter()
                                    .find(|item| item.id == identity_id)
                                    .map(|item| item.name.clone())
                                    .unwrap_or_default();
                                app.state.pending_delete_identity =
                                    Some(PendingDeleteIdentityDialog {
                                        identity_id,
                                        identity_name,
                                        affected_servers: affected,
                                    });
                                app_cx.notify();
                            }
                        }));
                    })
                },
                {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, _app_cx| {
                            app.handle_import_known_hosts();
                        }));
                    })
                },
                {
                    let weak = app_weak.clone();
                    Rc::new(move |record, _window, cx| {
                        drop(weak.update(cx, |app, _app_cx| {
                            app.handle_revoke_host_key(record);
                        }));
                    })
                },
                {
                    let weak = app_weak.clone();
                    Rc::new(move |key_id, _window, cx| {
                        drop(weak.update(cx, |app, _app_cx| {
                            app.handle_delete_host_key(key_id);
                        }));
                    })
                },
                {
                    let weak = app_weak.clone();
                    Rc::new(move |fingerprint: String, _window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(fingerprint));
                        drop(weak.update(cx, |app, app_cx| {
                            let message = app
                                .i18n
                                .text("identities", "host_key_copied_toast")
                                .to_string();
                            app.state.set_toast(ToastTone::Success, message);
                            app_cx.notify();
                        }));
                    })
                },
                cx,
            )
            .into_any_element(),
            NavSection::Workspace => {
                let callbacks = WorkspaceCallbacks {
                    on_select_tab: {
                        let weak = app_weak.clone();
                        Rc::new(move |tab_id, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.active_tab_id = Some(tab_id);
                                app.sync_monitor_visibility(app_cx);
                                app.focus_active_terminal_if_workspace(window, app_cx);
                                app_cx.notify();
                            }));
                        })
                    },
                    on_select_pane: {
                        let weak = app_weak.clone();
                        Rc::new(move |(ws_id, pane_id), window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.active_tab_id = Some(ws_id);
                                if let Some(layout) = app.state.workspace_layouts.get_mut(&ws_id) {
                                    layout.select(pane_id);
                                }
                                app.state.sync_workspace_status(ws_id);
                                app.sync_monitor_visibility(app_cx);
                                app.focus_active_terminal_if_workspace(window, app_cx);
                                app_cx.notify();
                            }));
                        })
                    },
                    on_toggle_split_axis: {
                        let weak = app_weak.clone();
                        Rc::new(move |ws_id, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                if let Some(layout) = app.state.workspace_layouts.get_mut(&ws_id) {
                                    layout.toggle_root_axis();
                                }
                                app_cx.notify();
                            }));
                        })
                    },
                    on_close_tab: {
                        let weak = app_weak.clone();
                        Rc::new(move |tab_id, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.close_workspace_tab(tab_id, app_cx);
                            }));
                        })
                    },
                    on_run_search: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                let query = app.search_input.read(app_cx).value().to_string();
                                if let Some(active_id) = app.state.active_terminal_id()
                                    && let Some(view) = app.terminal_views.get(&active_id).cloned()
                                {
                                    let matches = view.read(app_cx).search(&query);
                                    let first = matches.first().cloned();
                                    if let Some(tab) = app.state.active_tab_mut() {
                                        tab.search_matches = matches;
                                        tab.search_index = 0;
                                    }
                                    view.update(app_cx, |term_view, term_cx| {
                                        term_view.focus_search_match(first, term_cx);
                                    });
                                }
                                app_cx.notify();
                            }));
                        })
                    },
                    on_prev_match: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                let active_id = app.state.active_terminal_id();
                                let selected = app.state.active_tab_mut().and_then(|tab| {
                                    if tab.search_matches.is_empty() {
                                        return None;
                                    }
                                    tab.search_index = if tab.search_index == 0 {
                                        tab.search_matches.len() - 1
                                    } else {
                                        tab.search_index - 1
                                    };
                                    tab.search_matches.get(tab.search_index).cloned()
                                });
                                if let Some(id) = active_id
                                    && let Some(view) = app.terminal_views.get(&id).cloned()
                                {
                                    view.update(app_cx, |term_view, term_cx| {
                                        term_view.focus_search_match(selected, term_cx);
                                    });
                                }
                                app_cx.notify();
                            }));
                        })
                    },
                    on_next_match: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                let active_id = app.state.active_terminal_id();
                                let selected = app.state.active_tab_mut().and_then(|tab| {
                                    if tab.search_matches.is_empty() {
                                        return None;
                                    }
                                    tab.search_index =
                                        (tab.search_index + 1) % tab.search_matches.len();
                                    tab.search_matches.get(tab.search_index).cloned()
                                });
                                if let Some(id) = active_id
                                    && let Some(view) = app.terminal_views.get(&id).cloned()
                                {
                                    view.update(app_cx, |term_view, term_cx| {
                                        term_view.focus_search_match(selected, term_cx);
                                    });
                                }
                                app_cx.notify();
                            }));
                        })
                    },
                    on_close_search: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                let active_id = app.state.active_terminal_id();
                                if let Some(tab) = app.state.active_tab_mut() {
                                    tab.search_open = false;
                                }
                                if let Some(id) = active_id
                                    && let Some(view) = app.terminal_views.get(&id).cloned()
                                {
                                    view.update(app_cx, |term_view, term_cx| {
                                        term_view.focus_search_match(None, term_cx);
                                    });
                                }
                                app.focus_active_terminal_if_workspace(window, app_cx);
                                app_cx.notify();
                            }));
                        })
                    },
                };
                let pane_content = self.render_workspace_panes(cx);
                let active_pane_is_terminal = self
                    .state
                    .active_tab_id
                    .and_then(|ws_id| self.state.workspace_layouts.get(&ws_id))
                    .and_then(|layout| layout.root.pane(layout.active))
                    .is_some_and(|pane| pane.tool == PaneTool::Terminal);
                let snippets_drawer_visible =
                    self.state.terminal_snippets_open && active_pane_is_terminal;
                let snippets_drawer = Some(self.quick_snippets_drawer.clone().into_any_element());
                let transfer_drawer = self.render_transfer_drawer(cx);
                let show_session_tabs =
                    self.state.sidebar_collapsed || self.state.always_show_session_tabs;
                render_workspace_view(
                    &self.state.workspace_tabs,
                    &self.state.workspace_layouts,
                    &self.state.tabs,
                    self.state.active_tab_id,
                    self.state.active_terminal_id(),
                    show_session_tabs,
                    self.state.privacy_redaction,
                    &self.state.servers,
                    &self.state.remote_desktops,
                    pane_content,
                    snippets_drawer,
                    snippets_drawer_visible,
                    transfer_drawer,
                    &self.search_input,
                    &self.i18n,
                    &callbacks,
                    window,
                    cx,
                )
                .into_any_element()
            }
            NavSection::PortForwards => self.port_forward_view.clone().into_any_element(),
            NavSection::Snippets => self.snippets_view.clone().into_any_element(),
            NavSection::RemoteDesktop => {
                let callbacks = Self::build_remote_desktop_callbacks(&app_weak);
                render_remote_desktop_manager(
                    &self.state.remote_desktops,
                    self.state.privacy_redaction,
                    &self.i18n,
                    &callbacks,
                    cx,
                )
                .into_any_element()
            }
            NavSection::Settings => {
                let callbacks = SettingsCallbacks {
                    on_select_category: {
                        let weak = app_weak.clone();
                        Rc::new(move |category: SettingsCategory, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.select_settings_category(category);
                                app_cx.notify();
                            }));
                        })
                    },
                    on_back: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings_back();
                                app_cx.notify();
                            }));
                        })
                    },
                    on_forward: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings_forward();
                                app_cx.notify();
                            }));
                        })
                    },
                    on_toggle_preview: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings_preview_visible =
                                    !app.state.settings_preview_visible;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_reset_terminal: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.terminal =
                                    domain::model::TerminalSettings::default();
                                app.state.settings_refresh_form = true;
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_set_locale: {
                        let weak = app_weak.clone();
                        Rc::new(move |locale: UiLocale, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.ui_locale = locale;
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_set_theme_mode: {
                        let weak = app_weak.clone();
                        Rc::new(move |mode: UiThemeMode, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.ui_theme = mode;
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_set_privacy_redaction: {
                        let weak = app_weak.clone();
                        Rc::new(move |level: PrivacyRedactionLevel, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.set_privacy_redaction(level, app_cx);
                                app_cx.notify();
                            }));
                        })
                    },
                    on_toggle_always_show_session_tabs: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.always_show_session_tabs =
                                    !app.state.always_show_session_tabs;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_set_terminal_theme: {
                        let weak = app_weak.clone();
                        Rc::new(move |slug: String, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.terminal.theme_name = slug;
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_toggle_paste_guard: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.terminal.paste_protection =
                                    !app.state.settings.terminal.paste_protection;
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_set_osc52_policy: {
                        let weak = app_weak.clone();
                        Rc::new(move |policy: Osc52Policy, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.terminal.osc52_policy = policy;
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_set_monitor_interval: {
                        let weak = app_weak.clone();
                        Rc::new(move |interval_secs: u16, window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.settings.monitor.interval_secs =
                                    interval_secs.clamp(1, 60);
                                app.save_settings(window, app_cx);
                            }));
                        })
                    },
                    on_rescan_fonts: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_rescan_fonts(window, app_cx);
                            }));
                        })
                    },
                    on_save_terminal: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_save_terminal_settings(window, app_cx);
                            }));
                        })
                    },
                };
                let security_callbacks = SecuritySyncCallbacks {
                    on_toggle_backup_include_secrets: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.backup_ui.include_secrets =
                                    !app.state.backup_ui.include_secrets;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_set_backup_mode: {
                        let weak = app_weak.clone();
                        Rc::new(move |mode: BackupRestoreMode, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.state.backup_ui.mode = mode;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_export_backup: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_export_backup(window, app_cx);
                            }));
                        })
                    },
                    on_import_backup: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_import_backup(window, app_cx);
                            }));
                        })
                    },
                    on_toggle_use_local_vault: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_toggle_local_vault(window, app_cx);
                            }));
                        })
                    },
                    on_save_vault_auto_lock: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_save_vault_auto_lock(window, app_cx);
                            }));
                        })
                    },
                    on_vault_create: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_vault_create(window, app_cx);
                            }));
                        })
                    },
                    on_vault_unlock: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_vault_unlock(window, app_cx);
                            }));
                        })
                    },
                    on_vault_lock: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_vault_lock(window, app_cx);
                            }));
                        })
                    },
                    on_vault_rotate_password: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_vault_rotate(window, app_cx);
                            }));
                        })
                    },
                    on_toggle_sync_enabled: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_toggle_sync_enabled(window, app_cx);
                            }));
                        })
                    },
                    on_set_sync_backend_kind: {
                        let weak = app_weak.clone();
                        Rc::new(move |kind: SyncBackendKind, _window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.settings_form.sync.backend_kind = kind;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_toggle_sync_path_style: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.settings_form.sync.path_style =
                                    !app.settings_form.sync.path_style;
                                app_cx.notify();
                            }));
                        })
                    },
                    on_save_sync_config: {
                        let weak = app_weak.clone();
                        Rc::new(move |window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_save_sync_config(window, app_cx);
                            }));
                        })
                    },
                    on_test_sync_connection: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_test_sync_connection(app_cx);
                            }));
                        })
                    },
                    on_sync_now: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_sync_now(false, app_cx);
                            }));
                        })
                    },
                    on_rebootstrap_sync: {
                        let weak = app_weak.clone();
                        Rc::new(move |_window, cx| {
                            drop(weak.update(cx, |app, app_cx| {
                                app.handle_prompt_rebootstrap(app_cx);
                            }));
                        })
                    },
                };
                let effective_sidebar_w = if self.state.sidebar_collapsed {
                    SIDEBAR_COLLAPSED_PX
                } else {
                    self.state.sidebar_width_px()
                };
                let settings_available_w =
                    (f32::from(window.viewport_size().width) - effective_sidebar_w).max(320.0);
                let resolved_font = self.resolve_terminal_font();
                render_settings_view(
                    self.state.settings_category,
                    self.state.can_settings_back(),
                    self.state.can_settings_forward(),
                    self.state.settings_animate_detail,
                    self.state.settings_preview_visible,
                    self.state.always_show_session_tabs,
                    self.state.privacy_redaction,
                    settings_available_w,
                    &resolved_font,
                    &self.state.settings,
                    &self.settings_form,
                    &self.state.backup_ui,
                    self.state.vault_status,
                    self.state.local_vault_initialized,
                    self.state.local_vault_unlocked,
                    &self.state.sync_ui,
                    &self.i18n,
                    &callbacks,
                    &security_callbacks,
                    cx,
                )
                .into_any_element()
            }
        };

        let mut main_area = v_flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .h_full()
            .overflow_hidden();

        // Sync any newly arrived toast (explicit or direct field write) and schedule
        // severity-matched auto-dismiss without shifting page layout.
        let active_toast = if let Some(msg) = self.state.toast_message.clone() {
            let changed_by_seq = self.state.toast_seq != self.last_toast_seq;
            let changed_by_text = self.last_toast_text.as_deref() != Some(msg.as_str());
            if changed_by_seq || changed_by_text {
                if !changed_by_seq {
                    self.state.toast_seq = self.state.toast_seq.wrapping_add(1);
                }
                let seq = self.state.toast_seq;
                let tone = self
                    .state
                    .toast_tone
                    .unwrap_or_else(|| infer_toast_tone(&msg));
                self.state.toast_tone = Some(tone);
                self.last_toast_seq = seq;
                self.last_toast_text = Some(msg.clone());
                let delay = std::time::Duration::from_millis(tone.auto_dismiss_ms());
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    drop(this.update(cx, |app, app_cx| {
                        if app.state.toast_seq == seq {
                            app.state.clear_toast();
                            app.last_toast_text = None;
                            app_cx.notify();
                        }
                    }));
                })
                .detach();
            }
            let tone = self
                .state
                .toast_tone
                .unwrap_or_else(|| infer_toast_tone(&msg));
            Some(StatusToast {
                id: self.state.toast_seq,
                tone,
                message: msg,
            })
        } else {
            if self.last_toast_text.is_some() {
                self.last_toast_text = None;
                self.state.toast_tone = None;
            }
            None
        };

        let section_key = match self.state.active_section {
            NavSection::Home => "home",
            NavSection::Servers => "servers",
            NavSection::Identities => "identities",
            NavSection::Snippets => "snippets",
            NavSection::PortForwards => "port-forwards",
            NavSection::RemoteDesktop => "remote-desktop",
            NavSection::Settings => "settings",
            NavSection::Workspace => "workspace",
        };
        let animated_content = if self.state.active_section == NavSection::Workspace {
            // Keep Terminal/RDP workspace bounds completely stationary (0px margin, no fade
            // over live terminal glyphs) so switching to Workspace never triggers extra PTY resizes.
            div().size_full().child(content).into_any_element()
        } else {
            div()
                .size_full()
                .child(content)
                .with_animation(
                    ElementId::Name(format!("page-arrival-{section_key}").into()),
                    page_arrival_animation(),
                    |el, delta| el.opacity(delta),
                )
                .into_any_element()
        };

        main_area = main_area.child(
            div()
                .relative()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .size_full()
                .child(animated_content)
                .children((self.state.sidebar_collapsed).then_some(()).and_then(|_| {
                    closed_tab_undo.map(|entry| {
                        div()
                            .absolute()
                            .bottom(px(12.0))
                            .left(px(12.0))
                            .w(px(280.0))
                            .child(render_closed_tab_undo(
                                entry,
                                self.state.privacy_redaction,
                                &self.i18n,
                                on_reopen_closed_tab.clone(),
                                on_dismiss_closed_tab.clone(),
                                cx,
                            ))
                    })
                })),
        );

        let shell_palette = UiPalette::of(cx);
        let mut shell = div()
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .track_focus(&self.root_focus_handle)
            .on_key_down(cx.listener(Self::handle_root_key_down))
            .on_modifiers_changed(cx.listener(Self::handle_root_modifiers_changed))
            .on_mouse_move(cx.listener(Self::handle_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_root_mouse_up))
            .bg(shell_palette.window)
            .text_color(shell_palette.ink_primary)
            .child(sidebar)
            .child(main_area);

        if let Some(dialog) = self.state.pending_ssh_passwords.front().cloned() {
            if self.ssh_password_prompt_synced_id != Some(dialog.prompt_id) {
                let default_user = dialog.profile.username.clone().unwrap_or_default();
                self.ssh_password_username_input
                    .update(cx, |input, input_cx| {
                        input.set_value(default_user, window, input_cx);
                    });
                self.ssh_password_input.update(cx, |input, input_cx| {
                    input.set_value("", window, input_cx);
                    input.focus(window, input_cx);
                });
                self.ssh_password_prompt_synced_id = Some(dialog.prompt_id);
            }
            let submit_weak = app_weak.clone();
            let cancel_weak = app_weak.clone();
            shell = shell.child(render_ssh_password_dialog(
                &dialog,
                &self.ssh_password_username_input,
                &self.ssh_password_input,
                self.state.privacy_redaction,
                &self.i18n,
                Rc::new(move |window, cx| {
                    drop(submit_weak.update(cx, |app, app_cx| {
                        app.submit_ssh_password_prompt(window, app_cx);
                    }));
                }),
                Rc::new(move |window, cx| {
                    drop(cancel_weak.update(cx, |app, app_cx| {
                        app.cancel_ssh_password_prompt(window, app_cx);
                    }));
                }),
                cx,
            ));
        } else {
            self.ssh_password_prompt_synced_id = None;
        }

        if let Some(dialog) = self.state.pending_host_keys.front() {
            let on_decision = {
                let weak = app_weak.clone();
                Rc::new(
                    move |decision: HostKeyDecision, _window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.resolve_host_key(decision);
                            app_cx.notify();
                        }));
                    },
                )
            };
            shell = shell.child(render_host_key_dialog(
                &dialog.prompt,
                &self.i18n,
                on_decision,
                cx,
            ));
        }

        self.state.prune_closed_tls_verifies();
        if let Some(dialog) = self.state.pending_tls_verify.front() {
            let prompt_id = dialog.id;
            let on_decision = {
                let weak = app_weak.clone();
                Rc::new(
                    move |decision: TlsTrustDecision, _window: &mut Window, cx: &mut App| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.state.resolve_tls_verify(prompt_id, decision);
                            app_cx.notify();
                        }));
                    },
                )
            };
            shell = shell.child(render_tls_verify_dialog(
                dialog,
                &self.i18n,
                on_decision,
                cx,
            ));
        }

        if let Some(root_dialog) = self.state.pending_root_shares.front() {
            let paths = root_dialog.paths.join(", ");
            let message = self.i18n.format(
                "remote_desktop",
                "root_share_warning_message",
                &[("paths", &paths)],
            );
            let confirm_weak = app_weak.clone();
            let cancel_weak = app_weak.clone();
            shell = shell.child(render_confirm_dialog(
                ConfirmDialogProps {
                    id_prefix: "rdp-root-share",
                    title: self
                        .i18n
                        .text("remote_desktop", "root_share_warning_title")
                        .to_string(),
                    message,
                    confirm_label: self
                        .i18n
                        .text("remote_desktop", "root_share_confirm")
                        .to_string(),
                    cancel_label: self.i18n.text("common", "cancel").to_string(),
                    danger: true,
                },
                Rc::new(move |_w, cx| {
                    drop(confirm_weak.update(cx, |app, app_cx| {
                        app.confirm_root_share_connect(true, app_cx);
                    }));
                }),
                Rc::new(move |_w, cx| {
                    drop(cancel_weak.update(cx, |app, app_cx| {
                        app.confirm_root_share_connect(false, app_cx);
                    }));
                }),
                cx,
            ));
        }

        if self.state.pending_replace_backup.is_some() {
            let confirm_weak = app_weak.clone();
            let cancel_weak = app_weak.clone();
            shell = shell.child(render_confirm_dialog(
                ConfirmDialogProps {
                    id_prefix: "backup-replace",
                    title: self
                        .i18n
                        .text("backup", "replace_warning_title")
                        .to_string(),
                    message: self
                        .i18n
                        .text("backup", "replace_warning_message")
                        .to_string(),
                    confirm_label: self
                        .i18n
                        .text("backup", "replace_confirm_button")
                        .to_string(),
                    cancel_label: self.i18n.text("common", "cancel").to_string(),
                    danger: true,
                },
                Rc::new(move |_w, cx| {
                    drop(confirm_weak.update(cx, |app, app_cx| {
                        app.confirm_replace_backup(true, app_cx);
                    }));
                }),
                Rc::new(move |_w, cx| {
                    drop(cancel_weak.update(cx, |app, app_cx| {
                        app.confirm_replace_backup(false, app_cx);
                    }));
                }),
                cx,
            ));
        }

        if let Some(rebootstrap_dialog) = self.state.pending_rebootstrap_sync {
            let message = if let Some((local, horizon)) = rebootstrap_dialog.stale_history {
                self.i18n.format(
                    "sync",
                    "rebootstrap_message",
                    &[
                        ("horizon", &horizon.to_string()),
                        ("local", &local.to_string()),
                    ],
                )
            } else {
                self.i18n
                    .text("sync", "rebootstrap_manual_message")
                    .to_string()
            };
            let confirm_weak = app_weak.clone();
            let cancel_weak = app_weak.clone();
            shell = shell.child(render_confirm_dialog(
                ConfirmDialogProps {
                    id_prefix: "sync-rebootstrap",
                    title: self
                        .i18n
                        .text(
                            "sync",
                            if rebootstrap_dialog.stale_history.is_some() {
                                "rebootstrap_title"
                            } else {
                                "rebootstrap_manual_title"
                            },
                        )
                        .to_string(),
                    message,
                    confirm_label: self.i18n.text("sync", "rebootstrap_confirm").to_string(),
                    cancel_label: self.i18n.text("common", "cancel").to_string(),
                    danger: true,
                },
                Rc::new(move |_w, cx| {
                    drop(confirm_weak.update(cx, |app, app_cx| {
                        app.confirm_rebootstrap_sync(true, app_cx);
                    }));
                }),
                Rc::new(move |_w, cx| {
                    drop(cancel_weak.update(cx, |app, app_cx| {
                        app.confirm_rebootstrap_sync(false, app_cx);
                    }));
                }),
                cx,
            ));
        }

        if let Some(delete_dialog) = &self.state.pending_delete_identity {
            let server_list = if self.state.privacy_redaction.hides_names() {
                "••••••".to_string()
            } else {
                delete_dialog.affected_servers.join(", ")
            };
            let count_text = delete_dialog.affected_servers.len().to_string();
            let message = self.i18n.format(
                "identities",
                "delete_confirm_message",
                &[
                    ("name", &delete_dialog.identity_name),
                    ("count", &count_text),
                    ("servers", &server_list),
                ],
            );
            let confirm_weak = app_weak.clone();
            let cancel_weak = app_weak.clone();
            shell = shell.child(render_confirm_dialog(
                ConfirmDialogProps {
                    id_prefix: "identity-delete",
                    title: self
                        .i18n
                        .text("identities", "delete_confirm_title")
                        .to_string(),
                    message,
                    confirm_label: self
                        .i18n
                        .text("identities", "delete_confirm_button")
                        .to_string(),
                    cancel_label: self.i18n.text("common", "cancel").to_string(),
                    danger: true,
                },
                Rc::new(move |_w, cx| {
                    drop(confirm_weak.update(cx, |app, app_cx| {
                        if let Some(pending) = app.state.pending_delete_identity.take() {
                            app.delete_identity_now(pending.identity_id);
                        }
                        app_cx.notify();
                    }));
                }),
                Rc::new(move |_w, cx| {
                    drop(cancel_weak.update(cx, |app, app_cx| {
                        app.state.pending_delete_identity = None;
                        app_cx.notify();
                    }));
                }),
                cx,
            ));
        }

        if self.state.server_editor_open || self.state.editing_server_id.is_some() {
            let modal_callbacks = ServerEditorModalCallbacks {
                on_set_folder: {
                    let weak = app_weak.clone();
                    Rc::new(move |folder_id, _window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.server_form.selected_folder_id = folder_id;
                            app_cx.notify();
                        }));
                    })
                },
                on_set_identity: {
                    let weak = app_weak.clone();
                    Rc::new(move |identity_id, window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.server_form.selected_identity_id = identity_id;
                            if let Some(id) = identity_id
                                && let Some(identity) =
                                    app.state.identities.iter().find(|item| item.id == id)
                            {
                                app.server_form.auth_method = identity.auth_method;
                            }
                            app.refresh_input_placeholders(window, app_cx);
                            app_cx.notify();
                        }));
                    })
                },
                on_set_auth: {
                    let weak = app_weak.clone();
                    Rc::new(move |method, window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.server_form.auth_method = method;
                            app.refresh_input_placeholders(window, app_cx);
                            app_cx.notify();
                        }));
                    })
                },
                on_set_transport: {
                    let weak = app_weak.clone();
                    Rc::new(move |choice, _window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.server_form.transport_choice = choice;
                            app_cx.notify();
                        }));
                    })
                },
                on_set_jump_server: {
                    let weak = app_weak.clone();
                    Rc::new(move |jump_id, _window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.server_form.jump_server_id = jump_id;
                            app_cx.notify();
                        }));
                    })
                },
                on_toggle_session_only: {
                    let weak = app_weak.clone();
                    Rc::new(move |_window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.server_form.session_only_secret =
                                !app.server_form.session_only_secret;
                            app_cx.notify();
                        }));
                    })
                },
                on_save_server: {
                    let weak = app_weak.clone();
                    Rc::new(move |window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.handle_save_server(false, window, app_cx);
                        }));
                    })
                },
                on_save_and_connect: {
                    let weak = app_weak.clone();
                    Rc::new(move |window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.handle_save_server(true, window, app_cx);
                        }));
                    })
                },
                on_cancel_edit: {
                    let weak = app_weak.clone();
                    Rc::new(move |window, cx| {
                        drop(weak.update(cx, |app, app_cx| {
                            app.cancel_edit_server(window, app_cx);
                        }));
                    })
                },
            };
            shell = shell.child(render_server_editor_modal(
                &self.state.folders,
                &self.state.servers,
                &self.state.identities,
                self.state.editing_server_id,
                &self.server_form,
                self.state.keyring_unavailable_notice,
                &self.i18n,
                &modal_callbacks,
                cx,
            ));
        }

        if self.state.folder_modal_open {
            let save_weak = app_weak.clone();
            let close_weak = app_weak.clone();
            shell = shell.child(render_folder_modal(
                &self.server_form.folder_name,
                self.state.renaming_folder_id.is_some(),
                &self.i18n,
                Rc::new(move |_window, cx| {
                    drop(save_weak.update(cx, |app, app_cx| {
                        app.handle_save_folder(app_cx);
                    }));
                }),
                Rc::new(move |window, cx| {
                    drop(close_weak.update(cx, |app, app_cx| {
                        app.state.folder_modal_open = false;
                        app.state.renaming_folder_id = None;
                        app.server_form.folder_name.update(app_cx, |input, cx| {
                            input.set_value("", window, cx);
                        });
                        app.focus_active_terminal_if_workspace(window, app_cx);
                        app_cx.notify();
                    }));
                }),
                cx,
            ));
        }

        if self.state.identity_editor_open {
            let auth_weak = app_weak.clone();
            let save_weak = app_weak.clone();
            let close_weak = app_weak.clone();
            shell = shell.child(render_identity_editor_modal(
                &self.identity_form,
                &self.i18n,
                Rc::new(move |method, window, cx| {
                    drop(auth_weak.update(cx, |app, app_cx| {
                        app.identity_form.auth_method = method;
                        app.refresh_input_placeholders(window, app_cx);
                        app_cx.notify();
                    }));
                }),
                Rc::new(move |window, cx| {
                    drop(save_weak.update(cx, |app, app_cx| {
                        app.handle_save_identity(window, app_cx);
                    }));
                }),
                Rc::new(move |window, cx| {
                    drop(close_weak.update(cx, |app, app_cx| {
                        app.state.identity_editor_open = false;
                        app.focus_active_terminal_if_workspace(window, app_cx);
                        app_cx.notify();
                    }));
                }),
                cx,
            ));
        }

        if self.state.remote_desktop_editor_open || self.remote_desktop_form.editing_id.is_some() {
            let rd_callbacks = Self::build_remote_desktop_callbacks(&app_weak);
            shell = shell.child(render_remote_desktop_editor_modal(
                &self.state.servers,
                &self.remote_desktop_form,
                self.state.keyring_unavailable_notice,
                &self.i18n,
                &rd_callbacks,
                cx,
            ));
        }

        if self.state.active_section == NavSection::Snippets
            && let Some(modal) = self
                .snippets_view
                .update(cx, |view, view_cx| view.render_modals(view_cx))
        {
            shell = shell.child(modal);
        }

        if self.state.active_section == NavSection::PortForwards
            && let Some(modal) = self
                .port_forward_view
                .update(cx, |view, view_cx| view.render_modals(view_cx))
        {
            shell = shell.child(modal);
        }

        if let Some(mode) = self.state.palette_mode {
            let entries = self.current_palette_entries(mode, cx);
            let clamped = self
                .state
                .palette_selected
                .min(entries.len().saturating_sub(1));
            let activate_weak = app_weak.clone();
            let close_weak = app_weak.clone();
            shell = shell.child(render_command_palette(
                CommandPaletteProps {
                    mode,
                    input: &self.palette_input,
                    scroll_handle: &self.palette_scroll_handle,
                    entries: &entries,
                    selected_index: clamped,
                    redaction: self.state.privacy_redaction,
                    i18n: &self.i18n,
                    on_activate: Rc::new(move |action, window, cx| {
                        drop(activate_weak.update(cx, |app, app_cx| {
                            app.execute_palette_action(action, window, app_cx);
                        }));
                    }),
                    on_close: Rc::new(move |window, cx| {
                        drop(close_weak.update(cx, |app, app_cx| {
                            app.close_palette(window, app_cx);
                        }));
                    }),
                },
                cx,
            ));
        }

        if let Some(dialog) = self.state.pending_pastes.front() {
            let confirm_weak = app_weak.clone();
            let cancel_weak = app_weak.clone();
            shell = shell.child(render_paste_confirm_dialog(
                dialog,
                self.state.privacy_redaction,
                &self.i18n,
                Rc::new(move |window, cx| {
                    drop(confirm_weak.update(cx, |app, app_cx| {
                        if let Some(pending) = app.state.pending_pastes.pop_front() {
                            let payload = if pending.execute_on_confirm {
                                pending.text.trim_end_matches(['\r', '\n'])
                            } else {
                                pending.text.as_str()
                            };
                            app.send_encoded_paste(
                                pending.tab_id,
                                payload,
                                pending.execute_on_confirm,
                            );
                        }
                        app.restore_focus_after_blocking_modal_dismiss(window, app_cx);
                        app_cx.notify();
                    }));
                }),
                Rc::new(move |window, cx| {
                    drop(cancel_weak.update(cx, |app, app_cx| {
                        app.state.pending_pastes.pop_front();
                        app.restore_focus_after_blocking_modal_dismiss(window, app_cx);
                        app_cx.notify();
                    }));
                }),
                cx,
            ));
        }

        // Mount floating bottom-right chrome (privacy redaction pill + status toast) last so
        // validation/action toasts triggered inside open modals appear crisply above modal scrims.
        let rendered_toast = active_toast.map(|toast| {
            let dismiss_weak = app_weak;
            render_status_toast(
                &toast,
                shell_palette,
                Rc::new(move |_window, cx| {
                    drop(dismiss_weak.update(cx, |app, app_cx| {
                        app.state.clear_toast();
                        app.last_toast_text = None;
                        app_cx.notify();
                    }));
                }),
            )
        });
        if let Some(overlay_stack) = render_floating_overlay_stack(None, rendered_toast) {
            shell = shell.child(overlay_stack);
        }

        let is_client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        if is_client_decorated {
            let is_maximized = window.is_maximized();
            let csd_bar = h_flex()
                .id("csd-titlebar")
                .w_full()
                .h(px(32.0))
                .flex_none()
                .items_center()
                .bg(shell_palette.sidebar)
                .border_b(px(1.0))
                .border_color(shell_palette.hairline)
                .child(
                    h_flex()
                        .id("csd-titlebar-drag")
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .h_full()
                        .px(px(12.0))
                        .items_center()
                        .window_control_area(WindowControlArea::Drag)
                        .on_mouse_down(MouseButton::Left, |event, window, _cx| {
                            if event.click_count >= 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .h_full()
                        .items_center()
                        .child(
                            div()
                                .id("csd-window-min")
                                .w(px(36.0))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .window_control_area(WindowControlArea::Min)
                                .hover(move |s| s.bg(shell_palette.row_hover))
                                .on_click(|_ev, window, _cx| window.minimize_window())
                                .child(ui_icon(
                                    IconName::WindowMinimize,
                                    13.0,
                                    shell_palette.ink_secondary,
                                )),
                        )
                        .child(
                            div()
                                .id("csd-window-max")
                                .w(px(36.0))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .window_control_area(WindowControlArea::Max)
                                .hover(move |s| s.bg(shell_palette.row_hover))
                                .on_click(|_ev, window, _cx| window.zoom_window())
                                .child(ui_icon(
                                    if is_maximized {
                                        IconName::WindowRestore
                                    } else {
                                        IconName::WindowMaximize
                                    },
                                    13.0,
                                    shell_palette.ink_secondary,
                                )),
                        )
                        .child(
                            div()
                                .id("csd-window-close")
                                .w(px(38.0))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .window_control_area(WindowControlArea::Close)
                                .hover(move |s| {
                                    s.bg(shell_palette.danger)
                                        .text_color(shell_palette.on_accent)
                                })
                                .on_click(|_ev, window, _cx| window.remove_window())
                                .child(ui_icon(
                                    IconName::WindowClose,
                                    13.0,
                                    shell_palette.ink_secondary,
                                )),
                        ),
                );
            v_flex()
                .size_full()
                .bg(shell_palette.window)
                .overflow_hidden()
                .child(csd_bar)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .w_full()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(shell),
                )
                .into_any_element()
        } else {
            shell.into_any_element()
        }
    }
}

/// Return whether terminal `tab_id` is currently mounted in a visible pane of the active workspace.
///
/// Off-screen terminals continue ingesting PTY output in background tasks without scheduling
/// redundant GPUI repaints; switching back paints the latest `TerminalEngine` state immediately.
fn is_terminal_visible(
    active_section: NavSection,
    active_tab_id: Option<u64>,
    layouts: &HashMap<u64, workspace::WorkspaceLayout>,
    tab_id: u64,
) -> bool {
    if active_section != NavSection::Workspace {
        return false;
    }
    let Some(ws_id) = active_tab_id else {
        return false;
    };
    let Some(layout) = layouts.get(&ws_id) else {
        return false;
    };
    layout
        .leaf_panes()
        .into_iter()
        .any(|pane| pane.tool == PaneTool::Terminal && pane.terminal_id == Some(tab_id))
}

/// Decide whether a lone primary modifier hold should arm the `350ms` `Ctrl+1..9` hint timer.
///
/// Requires `Ctrl` (or macOS `Cmd`) without `Shift`/`Alt` (so `AltGr` and `Ctrl+Shift+...`
/// never arm hints) and no modal/palette overlay open above the sidebar.
pub(crate) fn should_arm_ctrl_hint(
    ctrl: bool,
    platform: bool,
    shift: bool,
    alt: bool,
    has_overlay: bool,
) -> bool {
    (ctrl || platform) && !shift && !alt && !has_overlay
}

/// Decide whether a plain (non-Shift) primary shortcut (`Ctrl+B`, `Ctrl+K`, `Ctrl+N`) may be
/// handled globally by `ToriiApp`.
///
/// Inside a focused terminal pane, plain `Ctrl+B` (tmux prefix / Bash backward-char), `Ctrl+K`
/// (Bash kill-line), and `Ctrl+N` (Bash next-history) must always flow to the remote shell or
/// local PTY untouched; users trigger Torii's global launchers with `Ctrl+Shift+P/N/B` instead.
/// On macOS, `Cmd+B/K/N` (`platform && !ctrl`) never collides with Bash/tmux control bytes.
pub(crate) fn should_intercept_plain_ctrl_shortcut(
    key: &str,
    ctrl: bool,
    platform: bool,
    terminal_focused: bool,
) -> bool {
    let collides_with_shell = matches!(key, "b" | "B" | "k" | "K" | "n" | "N");
    !(terminal_focused && ctrl && !platform && collides_with_shell)
}

/// Identifies which independent save family produced an asynchronous `SettingsSaved` acknowledgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsAckKind {
    Appearance(u64),
    VaultAutoLock(u64),
}

fn apply_settings_save_ack(
    current: &mut AppSettings,
    latest_appearance_seq: u64,
    latest_autolock_seq: u64,
    kind: SettingsAckKind,
    saved: &AppSettings,
) {
    match kind {
        SettingsAckKind::Appearance(seq) => {
            if seq != latest_appearance_seq {
                return;
            }
            current.ui_locale = saved.ui_locale;
            current.ui_theme = saved.ui_theme;
            current.terminal = saved.terminal.clone();
            current.monitor = saved.monitor.clone();
        }
        SettingsAckKind::VaultAutoLock(seq) => {
            if seq != latest_autolock_seq {
                return;
            }
            current.local_vault_auto_lock_mins = saved.local_vault_auto_lock_mins;
        }
    }
}

/// Target that should receive keyboard focus after dismissing a blocking security/confirmation modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostDismissFocusTarget {
    KeepCurrentModal,
    SshPasswordInput,
    ActiveTerminal,
}

fn post_blocking_modal_focus_target(
    has_blocking_modal: bool,
    has_pending_ssh_passwords: bool,
) -> PostDismissFocusTarget {
    if has_blocking_modal {
        PostDismissFocusTarget::KeepCurrentModal
    } else if has_pending_ssh_passwords {
        PostDismissFocusTarget::SshPasswordInput
    } else {
        PostDismissFocusTarget::ActiveTerminal
    }
}

#[cfg(test)]
mod settings_ack_tests {
    use super::*;

    #[test]
    fn stale_settings_ack_never_reverts_newer_edits_or_unrelated_fields() {
        let mut current = AppSettings {
            ui_locale: UiLocale::Vi,
            local_vault_auto_lock_mins: 45,
            ..AppSettings::default()
        };
        current.sync.enabled = true;

        // Stale appearance ack (seq=1 when seq=2 is latest) must be ignored.
        let stale_en = AppSettings {
            ui_locale: UiLocale::En,
            local_vault_auto_lock_mins: 5,
            ..AppSettings::default()
        };
        apply_settings_save_ack(
            &mut current,
            2,
            1,
            SettingsAckKind::Appearance(1),
            &stale_en,
        );
        assert_eq!(current.ui_locale, UiLocale::Vi);
        assert_eq!(current.local_vault_auto_lock_mins, 45);
        assert!(current.sync.enabled);

        // Fresh appearance ack (seq=2) must only update appearance/terminal/monitor fields.
        let fresh_en = AppSettings {
            ui_locale: UiLocale::En,
            local_vault_auto_lock_mins: 0,
            ..AppSettings::default()
        };
        apply_settings_save_ack(
            &mut current,
            2,
            1,
            SettingsAckKind::Appearance(2),
            &fresh_en,
        );
        assert_eq!(current.ui_locale, UiLocale::En);
        assert_eq!(current.local_vault_auto_lock_mins, 45);
        assert!(current.sync.enabled);

        // Stale VaultAutoLock ack must be ignored; fresh ack only updates local_vault_auto_lock_mins.
        let stale_vault = AppSettings {
            local_vault_auto_lock_mins: 10,
            ..AppSettings::default()
        };
        apply_settings_save_ack(
            &mut current,
            2,
            3,
            SettingsAckKind::VaultAutoLock(2),
            &stale_vault,
        );
        assert_eq!(current.local_vault_auto_lock_mins, 45);

        let fresh_vault = AppSettings {
            ui_locale: UiLocale::Vi,
            local_vault_auto_lock_mins: 15,
            ..AppSettings::default()
        };
        apply_settings_save_ack(
            &mut current,
            2,
            3,
            SettingsAckKind::VaultAutoLock(3),
            &fresh_vault,
        );
        assert_eq!(current.local_vault_auto_lock_mins, 15);
        assert_eq!(current.ui_locale, UiLocale::En);
    }

    #[test]
    fn terminal_visibility_isolates_redraws_to_mounted_workspace_panes() {
        let mut layouts = HashMap::new();
        let mut ws_one = workspace::WorkspaceLayout::new_with_kind(101, false);
        let split_pane = ws_one
            .split(1, workspace::SplitAxis::Horizontal, PaneTool::Terminal)
            .expect("split terminal pane");
        assert!(ws_one.attach_terminal(split_pane, 102));
        layouts.insert(1, ws_one);
        layouts.insert(2, workspace::WorkspaceLayout::new_with_kind(201, false));

        // Both split terminal panes in active workspace 1 are visible.
        assert!(is_terminal_visible(
            NavSection::Workspace,
            Some(1),
            &layouts,
            101
        ));
        assert!(is_terminal_visible(
            NavSection::Workspace,
            Some(1),
            &layouts,
            102
        ));
        // Background workspace 2 terminal is hidden.
        assert!(!is_terminal_visible(
            NavSection::Workspace,
            Some(1),
            &layouts,
            201
        ));
        // Leaving Workspace hides all terminal panes from UI redraws.
        assert!(!is_terminal_visible(
            NavSection::Home,
            Some(1),
            &layouts,
            101
        ));
        assert!(!is_terminal_visible(
            NavSection::Settings,
            Some(1),
            &layouts,
            102
        ));

        // Switching pane 1 to SFTP hides terminal 101 while keeping split terminal 102 visible.
        layouts
            .get_mut(&1)
            .expect("workspace 1")
            .switch(1, PaneTool::Sftp);
        assert!(!is_terminal_visible(
            NavSection::Workspace,
            Some(1),
            &layouts,
            101
        ));
        assert!(is_terminal_visible(
            NavSection::Workspace,
            Some(1),
            &layouts,
            102
        ));
    }

    #[test]
    fn plain_ctrl_shell_shortcuts_never_hijack_focused_terminal() {
        for key in ["b", "B", "k", "K", "n", "N"] {
            // Focused terminal + Ctrl on Windows/Linux/macOS must pass through to Bash/tmux.
            assert!(!should_intercept_plain_ctrl_shortcut(
                key, true, false, true
            ));
            // Outside a focused terminal (Home/Servers/Settings), plain Ctrl shortcuts remain usable.
            assert!(should_intercept_plain_ctrl_shortcut(
                key, true, false, false
            ));
            // macOS Cmd (without Ctrl) never collides with Bash/tmux Ctrl bytes.
            assert!(should_intercept_plain_ctrl_shortcut(key, false, true, true));
        }
    }

    #[test]
    fn ctrl_hint_arms_only_for_clean_lone_modifier_without_overlays() {
        assert!(should_arm_ctrl_hint(true, false, false, false, false));
        assert!(should_arm_ctrl_hint(false, true, false, false, false));
        // AltGr (Ctrl+Alt), Ctrl+Shift, or an open modal/palette must never arm sidebar hints.
        assert!(!should_arm_ctrl_hint(true, false, false, true, false));
        assert!(!should_arm_ctrl_hint(true, false, true, false, false));
        assert!(!should_arm_ctrl_hint(true, false, false, false, true));
        assert!(!should_arm_ctrl_hint(false, false, false, false, false));
    }

    #[test]
    fn dismissing_host_key_modal_while_ssh_password_prompt_is_open_keeps_focus_on_password_input() {
        // Blocking modal still remains (e.g. second host-key prompt) -> do not steal focus.
        assert_eq!(
            post_blocking_modal_focus_target(true, true),
            PostDismissFocusTarget::KeepCurrentModal
        );
        // Host-key prompt dismissed via Escape while SSH password prompt stays open (CWE-200 guard):
        // focus must stay on the SSH password input and NEVER return to an active terminal.
        assert_eq!(
            post_blocking_modal_focus_target(false, true),
            PostDismissFocusTarget::SshPasswordInput
        );
        // Only when neither blocking modals nor SSH password prompts remain may terminal regain focus.
        assert_eq!(
            post_blocking_modal_focus_target(false, false),
            PostDismissFocusTarget::ActiveTerminal
        );
    }
}

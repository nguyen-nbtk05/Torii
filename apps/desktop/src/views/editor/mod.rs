//! Built-in remote code editor view backed by `crates/editor` and `gpui-kit`'s native Editor widget.

use domain::model::{RemotePath, ServerId};
use domain::{DomainError, DomainResult};
use editor::buffer::DEFAULT_MAX_OPEN_BYTES;
use editor::search::{SearchDirection, SearchQuery, find_next, replace_all};
use editor::sync_back::{ConflictPolicy, RemoteDocumentSession, WriteMode};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Context, ElementId, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px, relative, rems,
};
use ssh::sftp::{SftpCancellation, TransferRequest};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::app::i18n::I18n;
use crate::app::state::{ToastTone, WorkspaceTabTarget};
use crate::app::{AppServices, UiEvent};
use crate::components::ActionCallback;
use crate::components::ui::{ui_button, ui_button_enabled};
use crate::platform::downloads_dir;
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_BODY_PX, FONT_HELP_PX, RADIUS_LG, RADIUS_MD, RADIUS_PILL, SPACE_SM,
    SPACE_XS, UiPalette,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum SftpWarmupState {
    Connecting,
    Ready,
    Failed(String),
}

/// Pure helper determining whether switching directly to `PaneTool::Editor` should auto-initialize
/// the pooled SFTP context for a remote server without requiring a prior `PaneTool::Sftp` tab.
pub fn should_auto_init_sftp_context(
    has_existing_editor: bool,
    target: &WorkspaceTabTarget,
) -> Option<ServerId> {
    if has_existing_editor {
        return None;
    }
    target.remote_server_id()
}

/// Parse a user-entered remote file path for direct Editor open.
pub fn parse_editor_open_path(raw: &str) -> DomainResult<RemotePath> {
    RemotePath::new(raw.trim())
}

struct OpenDocument {
    id: u64,
    session: RemoteDocumentSession,
    editor: Entity<EditorState>,
    saved_text: String,
    dirty: bool,
    _change_sub: Subscription,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SaveOrigin {
    Save,
    SaveAs { destination: RemotePath },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EditorModal {
    Conflict {
        doc_id: u64,
        path: RemotePath,
        expected: String,
        actual: String,
    },
    InPlace {
        doc_id: u64,
        path: RemotePath,
        reason: String,
        conflict_policy: ConflictPolicy,
    },
    LargeFile {
        path: RemotePath,
        size: u64,
        limit: u64,
    },
    BinaryFile {
        path: RemotePath,
    },
    CloseDirty {
        doc_id: u64,
        path: RemotePath,
    },
}

enum ViewEvent {
    Opened {
        path: RemotePath,
        sftp_acquired: bool,
        result: DomainResult<RemoteDocumentSession>,
    },
    Saved {
        doc_id: u64,
        path: RemotePath,
        origin: SaveOrigin,
        conflict_policy: ConflictPolicy,
        result: DomainResult<RemoteDocumentSession>,
    },
    Reloaded {
        doc_id: u64,
        started_text: String,
        result: DomainResult<RemoteDocumentSession>,
    },
    SftpReady(Result<(), String>),
    DownloadError(String),
}

fn event_clears_busy(event: &ViewEvent) -> bool {
    !matches!(event, ViewEvent::SftpReady(_))
}

fn resolve_sftp_state_after_open(sftp_acquired: bool, error: Option<&str>) -> SftpWarmupState {
    if sftp_acquired {
        SftpWarmupState::Ready
    } else {
        SftpWarmupState::Failed(error.unwrap_or_default().to_string())
    }
}

fn should_focus_deferred_document(
    pending_focus_doc_id: Option<u64>,
    active_doc_id: Option<u64>,
) -> bool {
    matches!((pending_focus_doc_id, active_doc_id), (Some(a), Some(b)) if a == b)
}

/// Multi-document remote editor pane using verified SFTP save-back.
pub struct RemoteEditorView {
    services: AppServices,
    server_id: ServerId,
    i18n: I18n,
    synced_locale: domain::model::UiLocale,
    documents: Vec<OpenDocument>,
    next_doc_id: u64,
    active_index: Option<usize>,
    pending_focus_doc_id: Option<u64>,
    focus_handle: FocusHandle,
    open_path_input: Entity<InputState>,
    _open_path_sub: Subscription,
    save_as_input: Entity<InputState>,
    find_input: Entity<InputState>,
    replace_input: Entity<InputState>,
    find_cursor: usize,
    sftp_state: SftpWarmupState,
    on_browse_sftp: Option<ActionCallback>,
    busy: bool,
    loading_path: Option<RemotePath>,
    last_open_error: Option<String>,
    status: Option<String>,
    modal: Option<EditorModal>,
    events: mpsc::UnboundedSender<ViewEvent>,
}

impl RemoteEditorView {
    /// Construct a new remote editor pane bound to `server_id` and optionally warm up the
    /// pooled `SftpFileStore` context when no file open is queued immediately.
    pub fn new(
        services: AppServices,
        server_id: ServerId,
        i18n: I18n,
        on_browse_sftp: Option<ActionCallback>,
        auto_warm_sftp: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, mut incoming) = mpsc::unbounded_channel();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = incoming.recv().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        view.handle_event(event, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let open_path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("editor", "open_path_placeholder").to_string())
        });
        let open_path_sub = cx.subscribe_in(
            &open_path_input,
            window,
            |view, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.open_from_path_input(window, cx);
                }
            },
        );

        let synced_locale = i18n.locale();
        let mut view = Self {
            services,
            server_id,
            i18n: i18n.clone(),
            synced_locale,
            documents: Vec::new(),
            next_doc_id: 1,
            active_index: None,
            pending_focus_doc_id: None,
            focus_handle: cx.focus_handle(),
            open_path_input,
            _open_path_sub: open_path_sub,
            save_as_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("editor", "save_as_placeholder").to_string())
            }),
            find_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("editor", "find_placeholder").to_string())
            }),
            replace_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("editor", "replace_placeholder").to_string())
            }),
            find_cursor: 0,
            sftp_state: SftpWarmupState::Connecting,
            on_browse_sftp,
            busy: false,
            loading_path: None,
            last_open_error: None,
            status: None,
            modal: None,
            events,
        };
        if auto_warm_sftp {
            view.warm_sftp_context();
        }
        view
    }

    fn warm_sftp_context(&mut self) {
        self.sftp_state = SftpWarmupState::Connecting;
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let cancel = CancellationToken::new();
            let outcome = services
                .remote_file_store(server_id, cancel)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string());
            if events.send(ViewEvent::SftpReady(outcome)).is_err() {
                tracing::debug!("editor pane closed before SFTP warmup completed");
            }
        });
    }

    fn emit_toast(&self, tone: ToastTone, message: String) {
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast { tone, message })
            .is_err()
        {
            tracing::debug!("UI channel closed before editor status toast was delivered");
        }
    }

    fn open_from_path_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let raw = self.open_path_input.read(cx).value().to_string();
        match parse_editor_open_path(&raw) {
            Ok(path) => self.open(path, window, cx),
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
            }
        }
    }

    /// Refresh localized strings when switching UI language.
    pub fn set_locale(&mut self, i18n: &I18n, cx: &mut Context<Self>) {
        self.i18n = i18n.clone();
        cx.notify();
    }

    /// Return true if any open document has unsaved edits.
    pub fn has_dirty(&self, _cx: &App) -> bool {
        self.documents.iter().any(|doc| doc.dirty)
    }

    /// Open a remote text file, enforcing the default 2 MiB soft open guard.
    pub fn open(&mut self, path: RemotePath, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .documents
            .iter()
            .position(|doc| doc.session.path() == &path)
        {
            self.active_index = Some(index);
            cx.notify();
            return;
        }
        self.open_with_limit(path, Some(DEFAULT_MAX_OPEN_BYTES), cx);
    }

    fn open_with_limit(
        &mut self,
        path: RemotePath,
        max_bytes: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.loading_path = Some(path.clone());
        self.last_open_error = None;
        self.status = Some(self.i18n.text("editor", "loading").to_string());
        tracing::debug!(path = %path, "opening remote file in editor");
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        let path_clone = path.clone();
        services.runtime.clone().spawn(async move {
            let cancel = CancellationToken::new();
            let (sftp_acquired, result) =
                match services.remote_file_store(server_id, cancel.clone()).await {
                    Ok(store) => {
                        let signal = SftpCancellation(cancel);
                        let open_result =
                            RemoteDocumentSession::open(&store, path_clone, max_bytes, &signal)
                                .await;
                        (true, open_result)
                    }
                    Err(err) => (false, Err(err)),
                };
            if events
                .send(ViewEvent::Opened {
                    path,
                    sftp_acquired,
                    result,
                })
                .is_err()
            {
                tracing::debug!("editor pane closed before open completed");
            }
        });
        cx.notify();
    }

    fn handle_event(&mut self, event: ViewEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event_clears_busy(&event) {
            self.busy = false;
        }
        match event {
            ViewEvent::Opened {
                path,
                sftp_acquired,
                result,
            } => {
                self.loading_path = None;
                match result {
                    Ok(session) => {
                        let text = session.buffer().text().to_owned();
                        let language = session.language();
                        let initial_text = text.clone();
                        let editor = cx.new(|cx| {
                            EditorState::new(window, cx)
                                .language(language)
                                .line_number(true)
                                .searchable(true)
                                .default_value(initial_text)
                        });
                        let id = self.next_doc_id;
                        self.next_doc_id = self.next_doc_id.saturating_add(1);
                        let change_sub =
                            cx.subscribe(&editor, move |view, editor_entity, event, cx| {
                                if matches!(event, InputEvent::Change)
                                    && let Some(doc) =
                                        view.documents.iter_mut().find(|doc| doc.id == id)
                                {
                                    let next_dirty = is_text_dirty(
                                        editor_entity.read(cx).value().as_ref(),
                                        &doc.saved_text,
                                    );
                                    if doc.dirty != next_dirty {
                                        doc.dirty = next_dirty;
                                        cx.notify();
                                    }
                                }
                            });
                        self.documents.push(OpenDocument {
                            id,
                            session,
                            editor,
                            saved_text: text,
                            dirty: false,
                            _change_sub: change_sub,
                        });
                        self.active_index = Some(self.documents.len() - 1);
                        // Defer focusing the editor until `render` runs while this pane is visible,
                        // so background opens never steal keyboard focus from an active terminal.
                        self.pending_focus_doc_id = Some(id);
                        self.sftp_state = resolve_sftp_state_after_open(sftp_acquired, None);
                        self.last_open_error = None;
                        self.find_cursor = 0;
                        self.status = None;
                    }
                    Err(err) => {
                        tracing::warn!(path = %path, error = %err, "failed to open remote file in editor");
                        self.status = None;
                        let message = err.to_string();
                        self.sftp_state =
                            resolve_sftp_state_after_open(sftp_acquired, Some(&message));
                        if let Some(modal) = classify_open_error(path, &err) {
                            self.last_open_error = None;
                            self.modal = Some(modal);
                        } else {
                            self.last_open_error = Some(message.clone());
                            self.emit_toast(ToastTone::Error, message);
                        }
                    }
                }
            }
            ViewEvent::Saved {
                doc_id,
                path,
                origin,
                conflict_policy,
                result,
            } => match result {
                Ok(session) => {
                    let saved_text = session.buffer().text().to_owned();
                    let saved_path = session.path().clone();
                    let new_language = session.language();
                    // Never fall back to active_index: discard completions for closed documents.
                    if let Some(doc) = self.documents.iter_mut().find(|doc| doc.id == doc_id) {
                        let prev_language = doc.session.language();
                        doc.session = session;
                        doc.saved_text = saved_text;
                        doc.dirty =
                            is_text_dirty(doc.editor.read(cx).value().as_ref(), &doc.saved_text);
                        if new_language != prev_language {
                            doc.editor.update(cx, |editor, cx| {
                                editor.set_highlighter(new_language, cx);
                            });
                        }
                    }
                    let saved_msg =
                        self.i18n
                            .format("editor", "saved", &[("path", saved_path.as_str())]);
                    self.status = Some(saved_msg.clone());
                    self.emit_toast(ToastTone::Success, saved_msg);
                }
                Err(err) => match origin {
                    SaveOrigin::Save => {
                        if let Some(modal) =
                            classify_save_error(doc_id, path, conflict_policy, &err)
                        {
                            self.modal = Some(modal);
                        } else {
                            self.emit_toast(ToastTone::Error, err.to_string());
                        }
                    }
                    SaveOrigin::SaveAs { destination } => {
                        // Never present an ordinary-save in-place fallback for a failed Save As.
                        self.emit_toast(ToastTone::Error, format!("{destination}: {err}"));
                    }
                },
            },
            ViewEvent::Reloaded {
                doc_id,
                started_text,
                result,
            } => match result {
                Ok(session) => {
                    let reloaded_text = session.buffer().text().to_owned();
                    if let Some(doc) = self.documents.iter_mut().find(|doc| doc.id == doc_id) {
                        let current_text = doc.editor.read(cx).value().to_string();
                        if can_apply_reload(&started_text, &current_text) {
                            doc.session = session;
                            doc.saved_text = reloaded_text.clone();
                            doc.dirty = false;
                            doc.editor.update(cx, |editor, cx| {
                                editor.set_value(reloaded_text, window, cx);
                            });
                            self.status = None;
                        } else {
                            // Keep edits made while the reload request was in flight.
                            let conflict = self.i18n.text("editor", "conflict_title").to_string();
                            self.status = Some(conflict.clone());
                            self.emit_toast(ToastTone::Warning, conflict);
                        }
                    }
                }
                Err(err) => self.emit_toast(ToastTone::Error, err.to_string()),
            },
            ViewEvent::SftpReady(outcome) => match outcome {
                Ok(()) => self.sftp_state = SftpWarmupState::Ready,
                Err(message) => {
                    self.emit_toast(ToastTone::Error, message.clone());
                    self.sftp_state = SftpWarmupState::Failed(message);
                }
            },
            ViewEvent::DownloadError(message) => {
                self.emit_toast(ToastTone::Error, message);
            }
        }
        cx.notify();
    }

    fn save_active(
        &mut self,
        conflict_policy: ConflictPolicy,
        write_mode: WriteMode,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_id) = self
            .active_index
            .and_then(|idx| self.documents.get(idx))
            .map(|doc| doc.id)
        else {
            return;
        };
        self.save_doc(doc_id, conflict_policy, write_mode, cx);
    }

    fn save_doc(
        &mut self,
        doc_id: u64,
        conflict_policy: ConflictPolicy,
        write_mode: WriteMode,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.documents.iter().find(|doc| doc.id == doc_id) else {
            return;
        };
        let mut session = doc.session.clone();
        let path = session.path().clone();
        let text = doc.editor.read(cx).value().to_string();
        self.busy = true;
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                session
                    .save(&store, &text, conflict_policy, write_mode, &signal)
                    .await?;
                Ok(session)
            }
            .await;
            if events
                .send(ViewEvent::Saved {
                    doc_id,
                    path,
                    origin: SaveOrigin::Save,
                    conflict_policy,
                    result,
                })
                .is_err()
            {
                tracing::debug!("editor pane closed before save completed");
            }
        });
        cx.notify();
    }

    fn save_as_active(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.active_index.and_then(|idx| self.documents.get(idx)) else {
            return;
        };
        let raw_dest = self.save_as_input.read(cx).value().trim().to_owned();
        let dest = match RemotePath::new(raw_dest) {
            Ok(path) => path,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
        let doc_id = doc.id;
        let mut session = doc.session.clone();
        let text = doc.editor.read(cx).value().to_string();
        let old_path = session.path().clone();
        let dest_for_event = dest.clone();
        self.busy = true;
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                session.save_as(&store, dest, &text, &signal).await?;
                Ok(session)
            }
            .await;
            if events
                .send(ViewEvent::Saved {
                    doc_id,
                    path: old_path,
                    origin: SaveOrigin::SaveAs {
                        destination: dest_for_event,
                    },
                    conflict_policy: ConflictPolicy::Check,
                    result,
                })
                .is_err()
            {
                tracing::debug!("editor pane closed before save-as completed");
            }
        });
        cx.notify();
    }

    fn reload_doc(&mut self, doc_id: u64, cx: &mut Context<Self>) {
        let Some(doc) = self.documents.iter().find(|doc| doc.id == doc_id) else {
            return;
        };
        let mut session = doc.session.clone();
        let started_text = doc.editor.read(cx).value().to_string();
        self.busy = true;
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                session.reload(&store, &signal).await?;
                Ok(session)
            }
            .await;
            if events
                .send(ViewEvent::Reloaded {
                    doc_id,
                    started_text,
                    result,
                })
                .is_err()
            {
                tracing::debug!("editor pane closed before reload completed");
            }
        });
        cx.notify();
    }

    fn download_rejected(&mut self, path: RemotePath, cx: &mut Context<Self>) {
        let name = path.file_name().unwrap_or("download").to_owned();
        let local = downloads_dir().join(&name);
        let label = format!("↓ {name}");
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services.remote_file_store(server_id, cancel).await?;
                let (_id, mut rx) = services.transfer_queue.enqueue(
                    store,
                    TransferRequest::Download {
                        remote: path,
                        local,
                        recursive: false,
                    },
                )?;
                let ui_tx = services.ui_tx.clone();
                tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        if ui_tx
                            .send(UiEvent::Transfer {
                                label: label.clone(),
                                event,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                Ok::<(), DomainError>(())
            }
            .await;
            if let Err(err) = result
                && events
                    .send(ViewEvent::DownloadError(err.to_string()))
                    .is_err()
            {
                tracing::debug!("editor pane closed before download error surfaced");
            }
        });
        cx.notify();
    }

    fn run_find(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.active_index.and_then(|idx| self.documents.get(idx)) else {
            return;
        };
        let needle = self.find_input.read(cx).value().to_string();
        if needle.is_empty() {
            return;
        }
        let text = doc.editor.read(cx).value().to_string();
        let query = SearchQuery {
            needle,
            case_sensitive: false,
            whole_word: false,
        };
        let start = self.find_cursor.min(text.len());
        if let Some(range) = find_next(&text, &query, start, SearchDirection::Forward) {
            self.find_cursor = range.end.min(text.len());
            self.status = Some(format!("{}..{}", range.start, range.end));
        } else {
            self.find_cursor = 0;
            self.status = Some(self.i18n.text("terminal", "no_matches").to_string());
        }
        cx.notify();
    }

    fn run_replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_index.and_then(|idx| self.documents.get(idx)) else {
            return;
        };
        let needle = self.find_input.read(cx).value().to_string();
        if needle.is_empty() {
            return;
        }
        let replacement = self.replace_input.read(cx).value().to_string();
        let text = doc.editor.read(cx).value().to_string();
        let query = SearchQuery {
            needle,
            case_sensitive: false,
            whole_word: false,
        };
        let (updated, count) = replace_all(&text, &query, &replacement);
        if count > 0 {
            doc.editor.update(cx, |editor, cx| {
                editor.set_value(updated, window, cx);
            });
            self.find_cursor = 0;
        }
        let count_text = count.to_string();
        self.status = Some(
            self.i18n
                .format("editor", "replaced_count", &[("count", &count_text)]),
        );
        cx.notify();
    }

    fn request_close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.documents.get(index) else {
            return;
        };
        if let Some(modal) = dirty_close_modal(doc.id, doc.session.path().clone(), doc.dirty) {
            self.modal = Some(modal);
            cx.notify();
            return;
        }
        self.remove_document(index, cx);
    }

    fn remove_document(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.documents.len() {
            self.documents.remove(index);
            self.active_index = active_after_remove(self.documents.len(), index);
        }
        cx.notify();
    }
}

impl Render for RemoteEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(pending_id) = self.pending_focus_doc_id.take() {
            let active_doc = self.active_index.and_then(|idx| self.documents.get(idx));
            if should_focus_deferred_document(Some(pending_id), active_doc.map(|doc| doc.id))
                && let Some(doc) = active_doc
            {
                doc.editor.update(cx, |ed, ed_cx| ed.focus(window, ed_cx));
            }
        }
        if self.synced_locale != self.i18n.locale() {
            self.synced_locale = self.i18n.locale();
            let open_ph = self
                .i18n
                .text("editor", "open_path_placeholder")
                .to_string();
            let save_as_ph = self.i18n.text("editor", "save_as_placeholder").to_string();
            let find_ph = self.i18n.text("editor", "find_placeholder").to_string();
            let replace_ph = self.i18n.text("editor", "replace_placeholder").to_string();
            self.open_path_input
                .update(cx, |i, cx| i.set_placeholder(open_ph, window, cx));
            self.save_as_input
                .update(cx, |i, cx| i.set_placeholder(save_as_ph, window, cx));
            self.find_input
                .update(cx, |i, cx| i.set_placeholder(find_ph, window, cx));
            self.replace_input
                .update(cx, |i, cx| i.set_placeholder(replace_ph, window, cx));
        }
        let palette = UiPalette::of(cx);
        let mut card = v_flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .rounded(px(RADIUS_LG))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "s"
                    && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                    && !view.busy
                    && view.modal.is_none()
                {
                    cx.stop_propagation();
                    view.save_active(ConflictPolicy::Check, WriteMode::AtomicDefault, cx);
                }
            }));

        // `36px` file tab strip (`h=26px`, `maxWidth 180px`, `7px` dirty dot morphing to `×` on hover).
        let mut tab_bar = h_flex()
            .w_full()
            .min_w(px(0.0))
            .h(px(36.0))
            .flex_none()
            .px(px(SPACE_SM))
            .gap(px(SPACE_XS))
            .items_center()
            .border_b(px(1.0))
            .border_color(palette.hairline);
        for (idx, doc) in self.documents.iter().enumerate() {
            let active = self.active_index == Some(idx);
            let name = doc
                .session
                .path()
                .file_name()
                .unwrap_or(doc.session.path().as_str())
                .to_owned();
            let grp: gpui_kit::SharedString = format!("ed-tab-grp-{idx}").into();
            let is_dirty = doc.dirty;
            tab_bar = tab_bar.child(
                h_flex()
                    .id(ElementId::Name(format!("ed-tab-{idx}").into()))
                    .group(grp.clone())
                    .h(px(26.0))
                    .max_w(px(180.0))
                    .pl(px(10.0))
                    .pr(px(5.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .bg(if active {
                        palette.surface
                    } else {
                        gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .border(px(1.0))
                    .border_color(if active {
                        palette.hairline
                    } else {
                        gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .hover(move |s| if active { s } else { s.bg(palette.row_hover) })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.active_index = Some(idx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(if active {
                                gpui_kit::FontWeight::SEMIBOLD
                            } else {
                                gpui_kit::FontWeight::NORMAL
                            })
                            .text_color(if active {
                                palette.ink_primary
                            } else {
                                palette.ink_secondary
                            })
                            .child(name),
                    )
                    // Fixed `16×16px` slot: `7px` dirty dot morphs smoothly into `×` on hover with zero width jump.
                    .child(
                        div()
                            .id(ElementId::Name(format!("ed-close-{idx}").into()))
                            .relative()
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_none()
                            .rounded(px(RADIUS_PILL))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.request_close_tab(idx, cx);
                            }))
                            .when(is_dirty, |slot| {
                                slot.child(
                                    div()
                                        .absolute()
                                        .top(px(0.0))
                                        .left(px(0.0))
                                        .size_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .opacity(1.0)
                                        .group_hover(grp.clone(), |s| s.opacity(0.0))
                                        .child(
                                            div()
                                                .w(px(7.0))
                                                .h(px(7.0))
                                                .rounded(px(RADIUS_PILL))
                                                .bg(palette.accent),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .absolute()
                                    .top(px(0.0))
                                    .left(px(0.0))
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(FONT_BODY_PX))
                                    .text_color(palette.ink_secondary)
                                    .opacity(if is_dirty || !active { 0.0 } else { 0.75 })
                                    .group_hover(grp, |s| s.opacity(1.0))
                                    .child("×"),
                            ),
                    ),
            );
        }
        if let Some(browse_cb) = self.on_browse_sftp.clone() {
            tab_bar = tab_bar
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0)),
                )
                .child(
                    ui_button("ed-tab-browse-sftp")
                        .ghost()
                        .label(self.i18n.text("editor", "browse_sftp"))
                        .on_click(move |_, window, cx| browse_cb(window, cx)),
                );
        }
        card = card.child(tab_bar);

        if let Some(modal) = &self.modal {
            let modal_card = match modal {
                EditorModal::Conflict {
                    doc_id,
                    path,
                    expected,
                    actual,
                } => {
                    let message = self.i18n.format(
                        "editor",
                        "conflict_message",
                        &[
                            ("path", path.as_str()),
                            ("expected", &expected[..expected.len().min(12)]),
                            ("actual", &actual[..actual.len().min(12)]),
                        ],
                    );
                    let target_doc_id = *doc_id;
                    v_flex()
                        .gap(rems(0.4))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::BOLD)
                                .child(self.i18n.text("editor", "conflict_title").to_string()),
                        )
                        .child(div().text_xs().child(message))
                        .child(
                            h_flex()
                                .gap(rems(0.35))
                                .justify_end()
                                .child(
                                    ui_button("ed-conflict-cancel")
                                        .ghost()
                                        .label(self.i18n.text("common", "cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.modal = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button("ed-conflict-reload")
                                        .label(self.i18n.text("editor", "reload_remote"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            view.reload_doc(target_doc_id, cx);
                                        })),
                                )
                                .child(
                                    ui_button("ed-conflict-save-as")
                                        .label(self.i18n.text("editor", "save_as_new_path"))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.modal = None;
                                            if let Some(idx) = view
                                                .documents
                                                .iter()
                                                .position(|doc| doc.id == target_doc_id)
                                            {
                                                view.active_index = Some(idx);
                                            }
                                            let handle =
                                                view.save_as_input.read(cx).focus_handle(cx);
                                            window.focus(&handle, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button("ed-conflict-overwrite")
                                        .danger()
                                        .label(self.i18n.text("editor", "overwrite_remote"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            view.save_doc(
                                                target_doc_id,
                                                ConflictPolicy::ForceOverwrite,
                                                WriteMode::AtomicDefault,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                }
                EditorModal::InPlace {
                    doc_id,
                    path,
                    reason,
                    conflict_policy,
                } => {
                    let message = self.i18n.format(
                        "editor",
                        "in_place_message",
                        &[("path", path.as_str()), ("reason", reason)],
                    );
                    let target_doc_id = *doc_id;
                    let preserved_policy = *conflict_policy;
                    v_flex()
                        .gap(rems(0.4))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::BOLD)
                                .child(self.i18n.text("editor", "in_place_title").to_string()),
                        )
                        .child(div().text_xs().child(message))
                        .child(
                            h_flex()
                                .gap(rems(0.35))
                                .justify_end()
                                .child(
                                    ui_button("ed-inplace-cancel")
                                        .ghost()
                                        .label(self.i18n.text("common", "cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.modal = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button("ed-inplace-confirm")
                                        .danger()
                                        .label(self.i18n.text("editor", "write_in_place"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            view.save_doc(
                                                target_doc_id,
                                                preserved_policy,
                                                WriteMode::InPlaceConfirmed,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                }
                EditorModal::LargeFile { path, size, limit } => {
                    let size_s = size.to_string();
                    let limit_s = limit.to_string();
                    let message = self.i18n.format(
                        "editor",
                        "large_file_message",
                        &[
                            ("path", path.as_str()),
                            ("size", &size_s),
                            ("limit", &limit_s),
                        ],
                    );
                    let open_path = path.clone();
                    let download_path = path.clone();
                    v_flex()
                        .gap(rems(0.4))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::BOLD)
                                .child(self.i18n.text("editor", "large_file_title").to_string()),
                        )
                        .child(div().text_xs().child(message))
                        .child(
                            h_flex()
                                .gap(rems(0.35))
                                .justify_end()
                                .child(
                                    ui_button("ed-large-cancel")
                                        .ghost()
                                        .label(self.i18n.text("common", "cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.modal = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button("ed-large-download")
                                        .label(self.i18n.text("sftp", "download"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            view.download_rejected(download_path.clone(), cx);
                                        })),
                                )
                                .child(
                                    ui_button("ed-large-confirm")
                                        .primary()
                                        .label(self.i18n.text("editor", "open_anyway"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            view.open_with_limit(open_path.clone(), None, cx);
                                        })),
                                ),
                        )
                }
                EditorModal::BinaryFile { path } => {
                    let name = path.file_name().unwrap_or(path.as_str());
                    let message = self.i18n.format("sftp", "binary_notice", &[("name", name)]);
                    let download_path = path.clone();
                    v_flex()
                        .gap(rems(0.4))
                        .child(div().text_xs().child(message))
                        .child(
                            h_flex()
                                .gap(rems(0.35))
                                .justify_end()
                                .child(
                                    ui_button("ed-binary-cancel")
                                        .ghost()
                                        .label(self.i18n.text("common", "cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.modal = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button("ed-binary-download")
                                        .primary()
                                        .label(self.i18n.text("sftp", "download"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            view.download_rejected(download_path.clone(), cx);
                                        })),
                                ),
                        )
                }
                EditorModal::CloseDirty { doc_id, path } => {
                    let name = path.file_name().unwrap_or(path.as_str());
                    let message =
                        self.i18n
                            .format("editor", "dirty_close_confirm", &[("name", name)]);
                    let target_doc_id = *doc_id;
                    v_flex()
                        .gap(rems(0.4))
                        .child(div().text_xs().child(message))
                        .child(
                            h_flex()
                                .gap(rems(0.35))
                                .justify_end()
                                .child(
                                    ui_button("ed-dirty-cancel")
                                        .ghost()
                                        .label(self.i18n.text("common", "cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.modal = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button("ed-dirty-discard")
                                        .danger()
                                        .label(self.i18n.text("editor", "discard"))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.modal = None;
                                            if let Some(idx) = view
                                                .documents
                                                .iter()
                                                .position(|doc| doc.id == target_doc_id)
                                            {
                                                view.remove_document(idx, cx);
                                            }
                                        })),
                                ),
                        )
                }
            };
            let palette = UiPalette::of(cx);
            card = card.child(
                div()
                    .m(rems(0.5))
                    .p(rems(0.75))
                    .rounded(px(6.0))
                    .border(px(1.5))
                    .border_color(palette.warning)
                    .bg(palette.surface_elevated)
                    .child(modal_card),
            );
        }

        let Some(active_doc) = self.active_index.and_then(|idx| self.documents.get(idx)) else {
            let palette = UiPalette::of(cx);
            if let Some(loading_path) = &self.loading_path {
                let loading_body = v_flex()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .p(rems(1.5))
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.pill)
                            .border(px(1.0))
                            .border_color(palette.hairline)
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.warning)
                            .child(self.i18n.text("editor", "loading").to_string()),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_secondary)
                            .child(loading_path.as_str().to_string()),
                    );
                return v_flex()
                    .size_full()
                    .min_w(px(0.0))
                    .p(px(SPACE_SM))
                    .bg(palette.window)
                    .overflow_hidden()
                    .child(card.child(loading_body))
                    .into_any_element();
            }

            let (sftp_badge_text, sftp_badge_color) = match &self.sftp_state {
                SftpWarmupState::Connecting => (
                    self.i18n.text("editor", "sftp_connecting").to_string(),
                    palette.warning,
                ),
                SftpWarmupState::Ready => (
                    self.i18n.text("editor", "sftp_ready").to_string(),
                    palette.success,
                ),
                SftpWarmupState::Failed(err) => (
                    self.i18n.format("editor", "sftp_failed", &[("error", err)]),
                    palette.danger,
                ),
            };
            let browse_cb = self.on_browse_sftp.clone();
            let last_error = self.last_open_error.clone();
            let empty_body = v_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .p(rems(1.5))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.pill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .text_size(px(FONT_HELP_PX))
                        .text_color(sftp_badge_color)
                        .child(sftp_badge_text),
                )
                .when_some(last_error, |col, err| {
                    col.child(
                        div()
                            .max_w(px(520.0))
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(RADIUS_MD))
                            .bg(palette.danger.opacity(0.1))
                            .border(px(1.0))
                            .border_color(palette.danger.opacity(0.4))
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.danger)
                            .child(err),
                    )
                })
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_secondary)
                        .child(self.i18n.text("editor", "empty").to_string()),
                )
                .child(
                    h_flex()
                        .w_full()
                        .max_w(px(460.0))
                        .gap(px(SPACE_SM))
                        .items_center()
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .h(px(CONTROL_HEIGHT_PX))
                                .rounded(px(RADIUS_MD))
                                .child(Input::new(&self.open_path_input)),
                        )
                        .child(
                            ui_button_enabled("ed-direct-open", !self.busy)
                                .primary()
                                .label(self.i18n.text("editor", "open_file"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.open_from_path_input(window, cx);
                                })),
                        )
                        .when_some(browse_cb, |row, cb| {
                            row.child(
                                ui_button("ed-browse-sftp")
                                    .ghost()
                                    .label(self.i18n.text("editor", "browse_sftp"))
                                    .on_click(move |_, window, cx| cb(window, cx)),
                            )
                        }),
                )
                .when(
                    matches!(self.sftp_state, SftpWarmupState::Failed(_)),
                    |col| {
                        col.child(
                            ui_button("ed-retry-sftp")
                                .ghost()
                                .label(self.i18n.text("common", "reconnect"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.warm_sftp_context();
                                    cx.notify();
                                })),
                        )
                    },
                );
            return v_flex()
                .size_full()
                .min_w(px(0.0))
                .p(px(SPACE_SM))
                .bg(palette.window)
                .overflow_hidden()
                .child(card.child(empty_body))
                .into_any_element();
        };

        let active_doc_id = active_doc.id;
        let active_language = active_doc.session.language();
        let line_ending = format!("{:?}", active_doc.session.buffer().line_ending()).to_uppercase();
        let active_dirty = active_doc.dirty;
        let active_text = active_doc.editor.read(cx).value();
        let line_count = active_text.lines().count().max(1);
        let editor_entity = active_doc.editor.clone();

        card = card
            .child(
                h_flex()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_none()
                    .flex_wrap()
                    .px(px(SPACE_SM))
                    .py(px(SPACE_XS))
                    .gap(px(6.0))
                    .items_center()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .child(
                        ui_button_enabled("ed-save", !self.busy)
                            .primary()
                            .label(self.i18n.text("editor", "save"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.save_active(
                                    ConflictPolicy::Check,
                                    WriteMode::AtomicDefault,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        ui_button_enabled("ed-reload", !self.busy)
                            .ghost()
                            .label(self.i18n.text("editor", "reload"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.reload_doc(active_doc_id, cx);
                            })),
                    )
                    .child(div().w(px(150.0)).child(Input::new(&self.save_as_input)))
                    .child(
                        ui_button_enabled("ed-save-as", !self.busy)
                            .ghost()
                            .label(self.i18n.text("editor", "save_as"))
                            .on_click(cx.listener(|view, _, _, cx| view.save_as_active(cx))),
                    )
                    .child(div().w(px(140.0)).child(Input::new(&self.open_path_input)))
                    .child(
                        ui_button_enabled("ed-open-more", !self.busy)
                            .ghost()
                            .label(self.i18n.text("editor", "open_file"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_from_path_input(window, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0)),
                    )
                    .child(div().w(px(110.0)).child(Input::new(&self.find_input)))
                    .child(div().w(px(110.0)).child(Input::new(&self.replace_input)))
                    .child(
                        ui_button("ed-find")
                            .ghost()
                            .label(self.i18n.text("editor", "find"))
                            .on_click(cx.listener(|view, _, _, cx| view.run_find(cx))),
                    )
                    .child(
                        ui_button("ed-replace-all")
                            .ghost()
                            .label(self.i18n.text("editor", "replace_all"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.run_replace_all(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(Editor::new(&editor_entity).h(relative(1.0)).bordered(false)),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w(px(0.0))
                    .h(px(26.0))
                    .flex_none()
                    .px(px(SPACE_SM))
                    .gap(px(12.0))
                    .items_center()
                    .border_t(px(1.0))
                    .border_color(palette.hairline)
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(active_language)
                    .child(format!("{line_count}L"))
                    .child(line_ending)
                    .child(
                        div()
                            .text_color(if active_dirty {
                                palette.warning
                            } else {
                                palette.success
                            })
                            .child(
                                self.i18n
                                    .text(
                                        "editor",
                                        if active_dirty {
                                            "state_modified"
                                        } else {
                                            "state_saved"
                                        },
                                    )
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0)),
                    )
                    .child(self.status.clone().unwrap_or_default()),
            );

        v_flex()
            .size_full()
            .min_w(px(0.0))
            .p(px(SPACE_SM))
            .bg(palette.window)
            .overflow_hidden()
            .child(card)
            .into_any_element()
    }
}

fn is_text_dirty(current: &str, saved: &str) -> bool {
    current != saved
}

fn can_apply_reload(started_text: &str, current_text: &str) -> bool {
    started_text == current_text
}

fn classify_open_error(path: RemotePath, error: &DomainError) -> Option<EditorModal> {
    match error {
        DomainError::RemoteFileTooLarge {
            size_bytes,
            limit_bytes,
        } => Some(EditorModal::LargeFile {
            path,
            size: *size_bytes,
            limit: *limit_bytes,
        }),
        DomainError::BinaryFileUnsupported => Some(EditorModal::BinaryFile { path }),
        _ => None,
    }
}

fn classify_save_error(
    doc_id: u64,
    path: RemotePath,
    conflict_policy: ConflictPolicy,
    error: &DomainError,
) -> Option<EditorModal> {
    match error {
        DomainError::RemoteConflict {
            expected_sha256,
            actual_sha256,
        } => Some(EditorModal::Conflict {
            doc_id,
            path,
            expected: expected_sha256.clone(),
            actual: actual_sha256.clone(),
        }),
        DomainError::AtomicWriteUnavailable { reason } => Some(EditorModal::InPlace {
            doc_id,
            path,
            reason: reason.clone(),
            conflict_policy,
        }),
        _ => None,
    }
}

fn dirty_close_modal(doc_id: u64, path: RemotePath, is_dirty: bool) -> Option<EditorModal> {
    is_dirty.then_some(EditorModal::CloseDirty { doc_id, path })
}

fn active_after_remove(remaining_len: usize, removed_index: usize) -> Option<usize> {
    (remaining_len > 0).then(|| removed_index.min(remaining_len - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_tracking_and_close_prompt_follow_text_changes() {
        let path = RemotePath::new("/etc/hosts").unwrap();
        assert!(!is_text_dirty("abc\n", "abc\n"));
        assert!(is_text_dirty("abc\r\n", "abc\n"));
        assert!(can_apply_reload("abc", "abc"));
        assert!(!can_apply_reload("abc", "edited-while-loading"));
        assert_eq!(dirty_close_modal(7, path.clone(), false), None);
        assert_eq!(
            dirty_close_modal(7, path.clone(), true),
            Some(EditorModal::CloseDirty { doc_id: 7, path })
        );
    }

    #[test]
    fn classifies_open_and_save_errors_into_expected_modals() {
        let path = RemotePath::new("/var/log/app.log").unwrap();
        assert_eq!(
            classify_open_error(
                path.clone(),
                &DomainError::RemoteFileTooLarge {
                    size_bytes: 3_000_000,
                    limit_bytes: DEFAULT_MAX_OPEN_BYTES,
                }
            ),
            Some(EditorModal::LargeFile {
                path: path.clone(),
                size: 3_000_000,
                limit: DEFAULT_MAX_OPEN_BYTES,
            })
        );
        assert_eq!(
            classify_open_error(path.clone(), &DomainError::BinaryFileUnsupported),
            Some(EditorModal::BinaryFile { path: path.clone() })
        );
        assert_eq!(
            classify_save_error(
                42,
                path.clone(),
                ConflictPolicy::Check,
                &DomainError::RemoteConflict {
                    expected_sha256: "aaa".into(),
                    actual_sha256: "bbb".into(),
                }
            ),
            Some(EditorModal::Conflict {
                doc_id: 42,
                path: path.clone(),
                expected: "aaa".into(),
                actual: "bbb".into(),
            })
        );
        assert_eq!(
            classify_save_error(
                42,
                path.clone(),
                ConflictPolicy::ForceOverwrite,
                &DomainError::AtomicWriteUnavailable {
                    reason: "symlink".into(),
                }
            ),
            Some(EditorModal::InPlace {
                doc_id: 42,
                path: path.clone(),
                reason: "symlink".into(),
                conflict_policy: ConflictPolicy::ForceOverwrite,
            })
        );
        assert_eq!(
            classify_save_error(
                42,
                path,
                ConflictPolicy::Check,
                &DomainError::SftpProtocol("io failure".into())
            ),
            None
        );
    }

    #[test]
    fn active_tab_index_stays_in_bounds_after_removal() {
        assert_eq!(active_after_remove(0, 0), None);
        assert_eq!(active_after_remove(2, 0), Some(0));
        assert_eq!(active_after_remove(2, 2), Some(1));
        assert_eq!(active_after_remove(3, 1), Some(1));
    }

    #[test]
    fn direct_editor_open_initializes_sftp_context_without_prior_sftp_pane() {
        use domain::model::{LocalShellKind, LocalShellProfile, RemoteDesktopId};

        let server_id = ServerId::generate();
        let remote_target = WorkspaceTabTarget::Remote {
            server_id,
            is_ephemeral: false,
        };
        assert_eq!(
            should_auto_init_sftp_context(false, &remote_target),
            Some(server_id)
        );
        assert_eq!(should_auto_init_sftp_context(true, &remote_target), None);

        let local_target = WorkspaceTabTarget::Local {
            profile: LocalShellProfile {
                kind: LocalShellKind::Custom,
                display_name: "sh".into(),
                program: "/bin/sh".into(),
                args: Vec::new(),
            },
        };
        assert_eq!(should_auto_init_sftp_context(false, &local_target), None);

        let rd_target = WorkspaceTabTarget::RemoteDesktop {
            profile_id: RemoteDesktopId::generate(),
        };
        assert_eq!(should_auto_init_sftp_context(false, &rd_target), None);

        assert_eq!(
            parse_editor_open_path("  /etc/nginx/nginx.conf  ")
                .expect("valid remote path")
                .as_str(),
            "/etc/nginx/nginx.conf"
        );
        assert!(parse_editor_open_path("   ").is_err());
    }

    #[test]
    fn background_sftp_warmup_does_not_clear_inflight_file_operation_busy_state() {
        assert!(!event_clears_busy(&ViewEvent::SftpReady(Ok(()))));
        assert!(!event_clears_busy(&ViewEvent::SftpReady(Err(
            "warmup failed".into()
        ))));
        assert!(event_clears_busy(&ViewEvent::DownloadError(
            "download failed".into()
        )));
    }

    #[test]
    fn initial_open_error_settles_sftp_state_based_on_store_acquisition() {
        assert!(matches!(
            resolve_sftp_state_after_open(true, None),
            SftpWarmupState::Ready
        ));
        // Store succeeded, file open failed (e.g. NotFound): SFTP is still Ready, not Connecting.
        assert!(matches!(
            resolve_sftp_state_after_open(true, Some("not found: /missing.conf")),
            SftpWarmupState::Ready
        ));
        // Store acquisition itself failed: SFTP transitions to Failed so Reconnect becomes available.
        assert!(matches!(
            resolve_sftp_state_after_open(false, Some("connection refused")),
            SftpWarmupState::Failed(ref msg) if msg == "connection refused"
        ));
    }

    #[test]
    fn deferred_editor_focus_targets_only_matching_active_document_on_render() {
        assert!(should_focus_deferred_document(Some(7), Some(7)));
        assert!(!should_focus_deferred_document(Some(7), Some(8)));
        assert!(!should_focus_deferred_document(Some(7), None));
        assert!(!should_focus_deferred_document(None, Some(7)));
    }
}

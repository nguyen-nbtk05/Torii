//! SFTP file browser view with sorting, symlink badges, deletion guards, and transfer queue submission.

use std::path::PathBuf;

use domain::model::{RemoteEntry, RemoteEntryKind, RemotePath, ServerId};
use domain::{DomainError, DomainResult};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, ElementId, Entity, ExternalPaths, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use ssh::sftp::{SftpCancellation, TransferEvent, TransferRequest};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::app::i18n::I18n;
use crate::app::state::ToastTone;
use crate::app::transfers::format_transfer_bytes;
use crate::app::workspace::PaneId;
use crate::app::{AppServices, UiEvent};
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX, RADIUS_LG, RADIUS_MD, RADIUS_SM,
    SPACE_MD, SPACE_SM, SPACE_XS, TABLE_ROW_HEIGHT_PX, UiPalette,
};

/// One clickable segment inside the SFTP `FolderBreadcrumb` bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreadcrumbSegment {
    Folder {
        label: String,
        path: RemotePath,
        is_current: bool,
    },
    Ellipsis,
}

const BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS: usize = 5;

/// Split a remote path into clickable breadcrumb segments, collapsing middle directories
/// into a single `…` segment whenever total depth exceeds 5 segments (`DESIGN.md`).
pub fn build_breadcrumb_segments(path: &RemotePath) -> Vec<BreadcrumbSegment> {
    let raw = path.as_str();
    let is_absolute = path.is_absolute();
    let parts: Vec<&str> = raw
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let mut full: Vec<(String, RemotePath)> = Vec::with_capacity(parts.len() + 1);
    let mut acc = if is_absolute {
        full.push(("/".to_string(), RemotePath::root()));
        RemotePath::root()
    } else {
        let relative_base = RemotePath::new(".").unwrap_or_else(|_| path.clone());
        full.push((".".to_string(), relative_base.clone()));
        relative_base
    };
    for part in parts {
        if let Ok(next) = acc.join(part) {
            full.push((part.to_string(), next.clone()));
            acc = next;
        }
    }
    let total = full.len();
    if total <= BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS {
        return full
            .into_iter()
            .enumerate()
            .map(|(idx, (label, seg_path))| BreadcrumbSegment::Folder {
                label,
                path: seg_path,
                is_current: idx + 1 == total,
            })
            .collect();
    }

    let mut collapsed = Vec::with_capacity(5);
    if let Some((root_label, root_path)) = full.first().cloned() {
        collapsed.push(BreadcrumbSegment::Folder {
            label: root_label,
            path: root_path,
            is_current: false,
        });
    }
    collapsed.push(BreadcrumbSegment::Ellipsis);
    let tail_start = total.saturating_sub(3);
    for (offset, (label, seg_path)) in full[tail_start..].iter().cloned().enumerate() {
        collapsed.push(BreadcrumbSegment::Folder {
            label,
            path: seg_path,
            is_current: tail_start + offset + 1 == total,
        });
    }
    collapsed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Name,
    Size,
    Modified,
}

enum ViewEvent {
    Listed {
        generation: u64,
        path: RemotePath,
        result: DomainResult<Vec<RemoteEntry>>,
    },
    OpDone {
        refresh: bool,
        result: DomainResult<()>,
    },
}

/// Interactive SFTP directory browser bound to a single workspace pane and server.
pub struct FileTransferView {
    services: AppServices,
    server_id: ServerId,
    workspace_id: u64,
    pane_id: PaneId,
    i18n: I18n,
    current_path: RemotePath,
    path_input: Entity<InputState>,
    local_path_input: Entity<InputState>,
    name_input: Entity<InputState>,
    entries: Vec<RemoteEntry>,
    selected: Option<RemotePath>,
    sort_by: SortColumn,
    sort_asc: bool,
    loading: bool,
    pending_delete: Option<RemoteEntry>,
    generation: u64,
    active_cancel: Option<CancellationToken>,
    events: mpsc::UnboundedSender<ViewEvent>,
}

impl FileTransferView {
    /// Construct a new SFTP browser pane for `server_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: AppServices,
        server_id: ServerId,
        workspace_id: u64,
        pane_id: PaneId,
        i18n: I18n,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, mut incoming) = mpsc::unbounded_channel();
        cx.spawn(async move |this, cx| {
            while let Some(event) = incoming.recv().await {
                if this
                    .update(cx, |view, cx| view.handle_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let initial_path = RemotePath::root();
        let path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("/")
                .placeholder(i18n.text("sftp", "path_placeholder").to_string())
        });
        let local_path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("sftp", "local_path_placeholder").to_string())
        });
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("sftp", "name_placeholder").to_string())
        });

        let mut view = Self {
            services,
            server_id,
            workspace_id,
            pane_id,
            i18n,
            current_path: initial_path.clone(),
            path_input,
            local_path_input,
            name_input,
            entries: Vec::new(),
            selected: None,
            sort_by: SortColumn::Name,
            sort_asc: true,
            loading: false,
            pending_delete: None,
            generation: 0,
            active_cancel: None,
            events,
        };
        view.navigate(initial_path, cx);
        view
    }

    /// Refresh localized labels and placeholders after an interface locale switch.
    pub fn set_locale(&mut self, i18n: &I18n, cx: &mut Context<Self>) {
        self.i18n = i18n.clone();
        cx.notify();
    }

    fn emit_toast(&self, tone: ToastTone, message: String) {
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast { tone, message })
            .is_err()
        {
            tracing::debug!("UI channel closed before SFTP status toast was delivered");
        }
    }

    fn handle_event(&mut self, event: ViewEvent, cx: &mut Context<Self>) {
        match event {
            ViewEvent::Listed {
                generation,
                path,
                result,
            } if generation == self.generation => {
                self.loading = false;
                match result {
                    Ok(entries) => {
                        self.current_path = path;
                        self.entries = entries;
                        self.sort_entries();
                    }
                    Err(err) => self.emit_toast(ToastTone::Error, err.to_string()),
                }
            }
            ViewEvent::Listed { .. } => {}
            ViewEvent::OpDone { refresh, result } => match result {
                Ok(()) => {
                    if refresh {
                        self.navigate(self.current_path.clone(), cx);
                    }
                }
                Err(err) => self.emit_toast(ToastTone::Error, err.to_string()),
            },
        }
        cx.notify();
    }

    fn navigate(&mut self, path: RemotePath, cx: &mut Context<Self>) {
        if let Some(prev) = self.active_cancel.take() {
            prev.cancel();
        }
        self.generation = self.generation.saturating_add(1);
        let generation = self.generation;
        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.loading = true;
        self.selected = None;
        self.pending_delete = None;

        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                domain::traits::RemoteFileStore::list_dir(&store, &path, &signal).await
            }
            .await;
            if events
                .send(ViewEvent::Listed {
                    generation,
                    path,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP browser closed before directory listing arrived");
            }
        });
        cx.notify();
    }

    fn sort_entries(&mut self) {
        let asc = self.sort_asc;
        let sort_by = self.sort_by;
        self.entries.sort_by(|left, right| {
            let dir_rank = |entry: &RemoteEntry| match entry.kind {
                RemoteEntryKind::Directory => 0u8,
                _ => 1u8,
            };
            let by_type = dir_rank(left).cmp(&dir_rank(right));
            if by_type != std::cmp::Ordering::Equal {
                return by_type;
            }
            let ordering = match sort_by {
                SortColumn::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                SortColumn::Size => left.metadata.size.cmp(&right.metadata.size),
                SortColumn::Modified => left.metadata.mtime_secs.cmp(&right.metadata.mtime_secs),
            };
            if asc { ordering } else { ordering.reverse() }
        });
    }

    fn toggle_sort(&mut self, column: SortColumn, cx: &mut Context<Self>) {
        if self.sort_by == column {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_by = column;
            self.sort_asc = true;
        }
        self.sort_entries();
        cx.notify();
    }

    fn open_entry(&mut self, entry: &RemoteEntry, window: &mut Window, cx: &mut Context<Self>) {
        match &entry.kind {
            RemoteEntryKind::Directory => {
                let target = entry.path.clone();
                self.path_input.update(cx, |input, cx| {
                    input.set_value(target.as_str(), window, cx);
                });
                self.navigate(target, cx);
            }
            RemoteEntryKind::File | RemoteEntryKind::Symlink { .. } => {
                if self
                    .services
                    .ui_tx
                    .send(UiEvent::OpenRemoteEditor {
                        workspace_id: self.workspace_id,
                        pane_id: self.pane_id,
                        path: entry.path.clone(),
                    })
                    .is_err()
                {
                    tracing::debug!("UI channel closed before opening remote editor");
                }
            }
            RemoteEntryKind::Other => {}
        }
    }

    fn enqueue_transfer(
        &mut self,
        request: TransferRequest,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services.remote_file_store(server_id, cancel).await?;
                let (_id, mut rx) = services.transfer_queue.enqueue(store, request)?;
                let ui_tx = services.ui_tx.clone();
                let view_events = events.clone();
                tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        let refresh_after = matches!(event, TransferEvent::Completed { .. });
                        if ui_tx
                            .send(UiEvent::Transfer {
                                label: label.clone(),
                                event,
                            })
                            .is_err()
                        {
                            break;
                        }
                        if refresh_after
                            && view_events
                                .send(ViewEvent::OpDone {
                                    refresh: true,
                                    result: Ok(()),
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                });
                Ok(())
            }
            .await;
            if let Err(err) = result
                && events
                    .send(ViewEvent::OpDone {
                        refresh: false,
                        result: Err(err),
                    })
                    .is_err()
            {
                tracing::debug!("SFTP view closed before transfer error surfaced");
            }
        });
        cx.notify();
    }

    fn create_folder(&mut self, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("sftp", "name_required").into(),
            );
            cx.notify();
            return;
        }
        let target = match self.current_path.join(&name) {
            Ok(path) => path,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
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
                domain::traits::RemoteFileStore::mkdir(&store, &target, &signal).await
            }
            .await;
            if events
                .send(ViewEvent::OpDone {
                    refresh: true,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP view closed before mkdir finished");
            }
        });
    }

    fn rename_selected(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.selected.clone() else {
            return;
        };
        let new_name = self.name_input.read(cx).value().trim().to_owned();
        if new_name.is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("sftp", "name_required").into(),
            );
            cx.notify();
            return;
        }
        let destination = match self.current_path.join(&new_name) {
            Ok(path) => path,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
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
                domain::traits::RemoteFileStore::rename(&store, &source, &destination, &signal)
                    .await
            }
            .await;
            if events
                .send(ViewEvent::OpDone {
                    refresh: true,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP view closed before rename finished");
            }
        });
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.pending_delete.take() else {
            return;
        };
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
                match entry.kind {
                    RemoteEntryKind::Directory => {
                        domain::traits::RemoteFileStore::remove_dir_recursive(
                            &store,
                            &entry.path,
                            &signal,
                        )
                        .await
                        .map(|_| ())
                    }
                    _ => {
                        domain::traits::RemoteFileStore::remove_file(&store, &entry.path, &signal)
                            .await
                    }
                }
            }
            .await;
            if events
                .send(ViewEvent::OpDone {
                    refresh: true,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP view closed before delete finished");
            }
        });
        cx.notify();
    }

    fn enqueue_local_upload(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        if let Err(err) = validate_upload_leaf(&self.current_path, &local) {
            let (tone, message) = match err {
                DomainError::Validation(_) => (
                    ToastTone::Warning,
                    self.i18n.text("sftp", "local_path_required").to_string(),
                ),
                other => (ToastTone::Error, other.to_string()),
            };
            self.emit_toast(tone, message);
            cx.notify();
            return;
        }
        let services = self.services.clone();
        let server_id = self.server_id;
        let current_dir = self.current_path.clone();
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let is_dir_path = local.clone();
                let is_dir = tokio::task::spawn_blocking(move || is_dir_path.is_dir())
                    .await
                    .map_err(|err| DomainError::Storage(format!("inspect local path: {err}")))?;
                let (request, label) = build_upload_request(&current_dir, local, is_dir)?;
                let cancel = CancellationToken::new();
                let store = services.remote_file_store(server_id, cancel).await?;
                let (_id, mut rx) = services.transfer_queue.enqueue(store, request)?;
                let ui_tx = services.ui_tx.clone();
                let view_events = events.clone();
                tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        let refresh_after = matches!(event, TransferEvent::Completed { .. });
                        if ui_tx
                            .send(UiEvent::Transfer {
                                label: label.clone(),
                                event,
                            })
                            .is_err()
                        {
                            break;
                        }
                        if refresh_after
                            && view_events
                                .send(ViewEvent::OpDone {
                                    refresh: true,
                                    result: Ok(()),
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                });
                Ok(())
            }
            .await;
            if let Err(err) = result
                && events
                    .send(ViewEvent::OpDone {
                        refresh: false,
                        result: Err(err),
                    })
                    .is_err()
            {
                tracing::debug!("SFTP view closed before upload error surfaced");
            }
        });
        cx.notify();
    }

    fn trigger_upload(&mut self, cx: &mut Context<Self>) {
        let local_raw = self.local_path_input.read(cx).value().trim().to_owned();
        if local_raw.is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("sftp", "local_path_required").into(),
            );
            cx.notify();
            return;
        }
        self.enqueue_local_upload(PathBuf::from(local_raw), cx);
    }

    fn handle_dropped_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        for path in paths {
            self.enqueue_local_upload(path.clone(), cx);
        }
    }

    fn trigger_download(&mut self, entry: &RemoteEntry, cx: &mut Context<Self>) {
        let local_raw = self.local_path_input.read(cx).value().trim().to_owned();
        if local_raw.is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("sftp", "local_path_required").into(),
            );
            cx.notify();
            return;
        }
        let recursive = matches!(entry.kind, RemoteEntryKind::Directory);
        let local = PathBuf::from(local_raw).join(&entry.name);
        let label = format!("↓ {}", entry.name);
        self.enqueue_transfer(
            TransferRequest::Download {
                remote: entry.path.clone(),
                local,
                recursive,
            },
            label,
            cx,
        );
    }
}

impl Render for FileTransferView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let can_up = self.current_path.parent().is_some();

        // Clickable `FolderBreadcrumb` (`h=24px` segments, collapsing middle segments past 5 levels).
        let segments = build_breadcrumb_segments(&self.current_path);
        let mut breadcrumb = h_flex()
            .w_full()
            .min_h(px(28.0))
            .px(px(SPACE_SM))
            .py(px(2.0))
            .gap(px(SPACE_XS))
            .items_center()
            .flex_wrap()
            .rounded(px(RADIUS_MD))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline);

        for (idx, seg) in segments.into_iter().enumerate() {
            if idx > 0 {
                breadcrumb = breadcrumb.child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_tertiary)
                        .child("/"),
                );
            }
            match seg {
                BreadcrumbSegment::Ellipsis => {
                    breadcrumb = breadcrumb.child(
                        div()
                            .h(px(24.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_tertiary)
                            .child("…"),
                    );
                }
                BreadcrumbSegment::Folder {
                    label,
                    path,
                    is_current,
                } => {
                    breadcrumb = breadcrumb.child(
                        div()
                            .id(ElementId::Name(format!("sftp-crumb-{idx}").into()))
                            .h(px(24.0))
                            .px(px(7.0))
                            .flex()
                            .items_center()
                            .rounded(px(RADIUS_SM))
                            .cursor_pointer()
                            .text_size(px(FONT_BODY_PX))
                            .font_weight(if is_current {
                                gpui_kit::FontWeight::SEMIBOLD
                            } else {
                                gpui_kit::FontWeight::NORMAL
                            })
                            .text_color(if is_current {
                                palette.ink_primary
                            } else {
                                palette.ink_secondary
                            })
                            .hover(move |s| s.bg(palette.row_hover).text_color(palette.ink_primary))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.path_input.update(cx, |input, cx| {
                                    input.set_value(path.as_str(), window, cx);
                                });
                                view.navigate(path.clone(), cx);
                            }))
                            .child(label),
                    );
                }
            }
        }

        let mut root = v_flex()
            .id("sftp-drop-zone")
            .size_full()
            .p(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .bg(palette.window)
            .border(px(1.0))
            .border_color(palette.hairline)
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(palette.accent))
            .on_drop::<ExternalPaths>(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                view.handle_dropped_paths(paths.paths(), cx);
            }))
            .child(breadcrumb)
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        Button::new("sftp-up")
                            .ghost()
                            .label(self.i18n.text("sftp", "up"))
                            .disabled(!can_up)
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(parent) = view.current_path.parent() {
                                    view.path_input.update(cx, |input, cx| {
                                        input.set_value(parent.as_str(), window, cx);
                                    });
                                    view.navigate(parent, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&self.path_input)),
                    )
                    .child(
                        Button::new("sftp-go")
                            .primary()
                            .label(self.i18n.text("sftp", "go"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                let raw = view.path_input.read(cx).value().trim().to_owned();
                                match RemotePath::new(raw) {
                                    Ok(path) => view.navigate(path, cx),
                                    Err(err) => {
                                        view.emit_toast(ToastTone::Error, err.to_string());
                                        cx.notify();
                                    }
                                }
                            })),
                    )
                    .child(
                        Button::new("sftp-refresh")
                            .ghost()
                            .label(self.i18n.text("sftp", "refresh"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.navigate(view.current_path.clone(), cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&self.local_path_input)),
                    )
                    .child(
                        Button::new("sftp-upload")
                            .label(self.i18n.text("sftp", "upload"))
                            .on_click(cx.listener(|view, _, _, cx| view.trigger_upload(cx))),
                    )
                    .child(div().w(px(160.0)).child(Input::new(&self.name_input)))
                    .child(
                        Button::new("sftp-mkdir")
                            .ghost()
                            .label(self.i18n.text("sftp", "new_folder"))
                            .on_click(cx.listener(|view, _, _, cx| view.create_folder(cx))),
                    )
                    .child(
                        Button::new("sftp-rename")
                            .ghost()
                            .label(self.i18n.text("sftp", "rename"))
                            .disabled(self.selected.is_none())
                            .on_click(cx.listener(|view, _, _, cx| view.rename_selected(cx))),
                    ),
            );

        if let Some(pending) = self.pending_delete.clone() {
            let prompt = self
                .i18n
                .format("sftp", "confirm_delete", &[("name", &pending.name)]);
            root = root.child(
                h_flex()
                    .px(px(10.0))
                    .py(px(8.0))
                    .gap(px(8.0))
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_MD))
                    .border(px(1.0))
                    .border_color(palette.warning)
                    .bg(palette.surface_elevated)
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_primary)
                            .child(prompt),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .child(
                                Button::new("sftp-del-cancel")
                                    .ghost()
                                    .label(self.i18n.text("common", "cancel"))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.pending_delete = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("sftp-del-confirm")
                                    .danger()
                                    .label(self.i18n.text("common", "delete"))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.confirm_delete(cx);
                                    })),
                            ),
                    ),
            );
        }

        // Stripe-free `r=10px` `surface` table with `40px` rows and `1px` `hairline` dividers.
        let header_row = h_flex()
            .w_full()
            .h(px(34.0))
            .px(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .items_center()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                div()
                    .id("sftp-sort-name")
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .cursor_pointer()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(if self.sort_by == SortColumn::Name {
                        gpui_kit::FontWeight::BOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if self.sort_by == SortColumn::Name {
                        palette.ink_primary
                    } else {
                        palette.ink_tertiary
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.toggle_sort(SortColumn::Name, cx);
                    }))
                    .child(self.i18n.text("sftp", "col_name").to_uppercase()),
            )
            .child(
                div()
                    .id("sftp-sort-size")
                    .w(px(78.0))
                    .flex()
                    .justify_end()
                    .cursor_pointer()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(if self.sort_by == SortColumn::Size {
                        gpui_kit::FontWeight::BOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if self.sort_by == SortColumn::Size {
                        palette.ink_primary
                    } else {
                        palette.ink_tertiary
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.toggle_sort(SortColumn::Size, cx);
                    }))
                    .child(self.i18n.text("sftp", "col_size").to_uppercase()),
            )
            .child(
                div()
                    .w(px(64.0))
                    .flex()
                    .justify_end()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.ink_tertiary)
                    .child(self.i18n.text("sftp", "col_mode").to_uppercase()),
            )
            .child(
                div()
                    .id("sftp-sort-mtime")
                    .w(px(90.0))
                    .flex()
                    .justify_end()
                    .cursor_pointer()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(if self.sort_by == SortColumn::Modified {
                        gpui_kit::FontWeight::BOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if self.sort_by == SortColumn::Modified {
                        palette.ink_primary
                    } else {
                        palette.ink_tertiary
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.toggle_sort(SortColumn::Modified, cx);
                    }))
                    .child(self.i18n.text("sftp", "col_modified").to_uppercase()),
            )
            .child(
                div()
                    .w(px(190.0))
                    .flex()
                    .justify_end()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.ink_tertiary)
                    .child(self.i18n.text("sftp", "col_actions").to_uppercase()),
            );

        let mut list = v_flex().w_full();
        if self.loading {
            list = list.child(
                div()
                    .p(px(SPACE_MD))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("sftp", "loading").to_string()),
            );
        } else if self.entries.is_empty() {
            list = list.child(
                div()
                    .p(px(SPACE_MD))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("sftp", "empty_dir").to_string()),
            );
        } else {
            for entry in &self.entries {
                let is_selected = self.selected.as_ref() == Some(&entry.path);
                let prefix = match entry.kind {
                    RemoteEntryKind::Directory => "▸",
                    RemoteEntryKind::Symlink { .. } => "↗",
                    RemoteEntryKind::File => "·",
                    RemoteEntryKind::Other => "?",
                };
                let symlink_badge = match &entry.kind {
                    RemoteEntryKind::Symlink {
                        target: Some(target),
                    } => Some(
                        self.i18n
                            .format("sftp", "symlink_badge", &[("target", target)]),
                    ),
                    _ => None,
                };
                let mode_text = entry
                    .metadata
                    .posix_mode
                    .map_or_else(|| "—".into(), |mode| format!("{:04o}", mode & 0o7777));
                let mtime_text = entry
                    .metadata
                    .mtime_secs
                    .map_or_else(|| "—".into(), |ts| ts.to_string());
                let size_text = if matches!(entry.kind, RemoteEntryKind::Directory) {
                    "—".to_string()
                } else {
                    format_transfer_bytes(entry.metadata.size)
                };
                let entry_select = entry.clone();
                let entry_open = entry.clone();
                let entry_dl = entry.clone();
                let entry_del = entry.clone();
                let row_id = ElementId::Name(format!("sftp-row-{}", entry.path).into());

                let mut name_block = h_flex().gap(px(6.0)).items_center().child(
                    div()
                        .w(px(14.0))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(if matches!(entry.kind, RemoteEntryKind::Directory) {
                            palette.accent
                        } else {
                            palette.ink_tertiary
                        })
                        .child(prefix),
                );
                name_block = name_block.child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .font_weight(if matches!(entry.kind, RemoteEntryKind::Directory) {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(palette.ink_primary)
                        .child(entry.name.clone()),
                );
                if let Some(badge) = symlink_badge {
                    name_block = name_block.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.accent_fill)
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.accent)
                            .child(badge),
                    );
                }

                list = list.child(
                    h_flex()
                        .id(row_id)
                        .w_full()
                        .h(px(TABLE_ROW_HEIGHT_PX))
                        .px(px(SPACE_MD))
                        .gap(px(SPACE_SM))
                        .items_center()
                        .border_b(px(1.0))
                        .border_color(palette.hairline)
                        .bg(if is_selected {
                            palette.row_selected
                        } else {
                            palette.surface
                        })
                        .hover(move |s| {
                            if is_selected {
                                s
                            } else {
                                s.bg(palette.row_hover)
                            }
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(
                            move |view, event: &gpui_kit::ClickEvent, window, cx| {
                                view.selected = Some(entry_select.path.clone());
                                if event.click_count() >= 2 {
                                    view.open_entry(&entry_select, window, cx);
                                } else {
                                    cx.notify();
                                }
                            },
                        ))
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .overflow_hidden()
                                .child(name_block),
                        )
                        .child(
                            div()
                                .w(px(78.0))
                                .flex()
                                .justify_end()
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX))
                                .text_color(palette.ink_secondary)
                                .child(size_text),
                        )
                        .child(
                            div()
                                .w(px(64.0))
                                .flex()
                                .justify_end()
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX))
                                .text_color(palette.ink_tertiary)
                                .child(mode_text),
                        )
                        .child(
                            div()
                                .w(px(90.0))
                                .flex()
                                .justify_end()
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX))
                                .text_color(palette.ink_tertiary)
                                .child(mtime_text),
                        )
                        .child(
                            h_flex()
                                .w(px(190.0))
                                .justify_end()
                                .gap(px(SPACE_XS))
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("sftp-open-{}", entry.path).into(),
                                    ))
                                    .ghost()
                                    .label(self.i18n.text("sftp", "open_editor"))
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.open_entry(&entry_open, window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("sftp-dl-{}", entry.path).into(),
                                    ))
                                    .ghost()
                                    .label(self.i18n.text("sftp", "download"))
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.trigger_download(&entry_dl, cx);
                                        },
                                    )),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("sftp-del-{}", entry.path).into(),
                                    ))
                                    .danger()
                                    .label(self.i18n.text("common", "delete"))
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.pending_delete = Some(entry_del.clone());
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                );
            }
        }

        let table_card = v_flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .w_full()
            .rounded(px(RADIUS_LG))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .overflow_hidden()
            .child(header_row)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .child(list)
                    .overflow_y_scrollbar(),
            );

        root.child(table_card).child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_tertiary)
                .child(self.i18n.text("sftp", "drop_hint").to_string()),
        )
    }
}

fn validate_upload_leaf(
    current_dir: &RemotePath,
    local: &std::path::Path,
) -> DomainResult<(String, RemotePath)> {
    let name = local
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::Validation("missing local file name".into()))?;
    let remote = current_dir.join(name)?;
    Ok((name.to_owned(), remote))
}

fn build_upload_request(
    current_dir: &RemotePath,
    local: PathBuf,
    is_dir: bool,
) -> DomainResult<(TransferRequest, String)> {
    let (name, remote) = validate_upload_leaf(current_dir, &local)?;
    let label = format!("↑ {name}");
    Ok((
        TransferRequest::Upload {
            local,
            remote,
            recursive: is_dir,
        },
        label,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_upload_request_maps_files_folders_and_unicode_names() {
        let root = RemotePath::new("/").unwrap();
        let (file_req, file_label) =
            build_upload_request(&root, PathBuf::from("notes.txt"), false).unwrap();
        assert_eq!(file_label, "↑ notes.txt");
        match file_req {
            TransferRequest::Upload {
                remote, recursive, ..
            } => {
                assert_eq!(remote.as_str(), "/notes.txt");
                assert!(!recursive);
            }
            other => panic!("unexpected transfer request: {other:?}"),
        }

        let nested = RemotePath::new("/srv/app").unwrap();
        let (dir_req, dir_label) =
            build_upload_request(&nested, PathBuf::from("báo-cáo"), true).unwrap();
        assert_eq!(dir_label, "↑ báo-cáo");
        match dir_req {
            TransferRequest::Upload {
                remote, recursive, ..
            } => {
                assert_eq!(remote.as_str(), "/srv/app/báo-cáo");
                assert!(recursive);
            }
            other => panic!("unexpected transfer request: {other:?}"),
        }
    }

    #[test]
    fn build_upload_request_rejects_paths_without_leaf_name() {
        let root = RemotePath::new("/").unwrap();
        for invalid in ["", "/", "..", "."] {
            assert!(
                build_upload_request(&root, PathBuf::from(invalid), false).is_err(),
                "expected error for {invalid:?}"
            );
        }
    }

    #[test]
    fn breadcrumb_segments_preserve_up_to_five_and_collapse_middle_beyond_five() {
        let root_segs = build_breadcrumb_segments(&RemotePath::root());
        assert_eq!(
            root_segs,
            vec![BreadcrumbSegment::Folder {
                label: "/".into(),
                path: RemotePath::root(),
                is_current: true,
            }]
        );

        let shallow = build_breadcrumb_segments(&RemotePath::new("/var/log/nginx/sites").unwrap());
        assert_eq!(shallow.len(), 5);
        assert!(!shallow.contains(&BreadcrumbSegment::Ellipsis));
        assert!(matches!(
            shallow.last(),
            Some(BreadcrumbSegment::Folder {
                label,
                is_current: true,
                ..
            }) if label == "sites"
        ));

        let deep = build_breadcrumb_segments(
            &RemotePath::new("/srv/apps/torii/releases/current/config").unwrap(),
        );
        assert_eq!(deep.len(), 5);
        assert_eq!(deep[1], BreadcrumbSegment::Ellipsis);
        assert!(matches!(
            &deep[0],
            BreadcrumbSegment::Folder {
                label,
                is_current: false,
                ..
            } if label == "/"
        ));
        assert!(matches!(
            &deep[2],
            BreadcrumbSegment::Folder { label, .. } if label == "releases"
        ));
        assert!(matches!(
            &deep[4],
            BreadcrumbSegment::Folder {
                label,
                is_current: true,
                ..
            } if label == "config"
        ));

        let rel = build_breadcrumb_segments(&RemotePath::new("logs/app").unwrap());
        assert_eq!(
            rel,
            vec![
                BreadcrumbSegment::Folder {
                    label: ".".into(),
                    path: RemotePath::new(".").unwrap(),
                    is_current: false,
                },
                BreadcrumbSegment::Folder {
                    label: "logs".into(),
                    path: RemotePath::new("logs").unwrap(),
                    is_current: false,
                },
                BreadcrumbSegment::Folder {
                    label: "app".into(),
                    path: RemotePath::new("logs/app").unwrap(),
                    is_current: true,
                },
            ]
        );
    }
}

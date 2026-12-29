//! SFTP file browser view with sorting, symlink badges, deletion guards, and transfer queue submission.

use std::path::PathBuf;

use domain::model::{RemoteEntry, RemoteEntryKind, RemotePath, ServerId};
use domain::{DomainError, DomainResult};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, ElementId, Entity, ExternalPaths, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px, relative, rems,
};
use ssh::sftp::{SftpCancellation, TransferEvent, TransferRequest};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::app::i18n::I18n;
use crate::app::workspace::PaneId;
use crate::app::{AppServices, UiEvent};
use crate::theme::UiPalette;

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
    error: Option<String>,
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
            error: None,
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
                        self.error = None;
                    }
                    Err(err) => self.error = Some(err.to_string()),
                }
            }
            ViewEvent::Listed { .. } => {}
            ViewEvent::OpDone { refresh, result } => match result {
                Ok(()) => {
                    self.error = None;
                    if refresh {
                        self.navigate(self.current_path.clone(), cx);
                    }
                }
                Err(err) => self.error = Some(err.to_string()),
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
            self.error = Some(self.i18n.text("sftp", "name_required").into());
            cx.notify();
            return;
        }
        let target = match self.current_path.join(&name) {
            Ok(path) => path,
            Err(err) => {
                self.error = Some(err.to_string());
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
            self.error = Some(self.i18n.text("sftp", "name_required").into());
            cx.notify();
            return;
        }
        let destination = match self.current_path.join(&new_name) {
            Ok(path) => path,
            Err(err) => {
                self.error = Some(err.to_string());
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
            self.error = Some(match err {
                DomainError::Validation(_) => {
                    self.i18n.text("sftp", "local_path_required").to_string()
                }
                other => other.to_string(),
            });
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
            self.error = Some(self.i18n.text("sftp", "local_path_required").into());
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
            self.error = Some(self.i18n.text("sftp", "local_path_required").into());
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
        let theme = cx.theme();
        let palette = UiPalette::of(cx);
        let can_up = self.current_path.parent().is_some();

        let mut root = v_flex()
            .id("sftp-drop-zone")
            .size_full()
            .p(rems(0.75))
            .gap(rems(0.5))
            .border(px(1.0))
            .border_color(theme.border)
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(palette.accent))
            .on_drop::<ExternalPaths>(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                view.handle_dropped_paths(paths.paths(), cx);
            }))
            .child(
                h_flex()
                    .w_full()
                    .gap(rems(0.35))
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
                                        view.error = Some(err.to_string());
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
                    .gap(rems(0.35))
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

        if let Some(error) = &self.error {
            root = root.child(
                div()
                    .p(rems(0.5))
                    .rounded(px(6.0))
                    .border(px(1.0))
                    .border_color(palette.danger)
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(error.clone()),
            );
        }

        if let Some(pending) = self.pending_delete.clone() {
            let prompt = self
                .i18n
                .format("sftp", "confirm_delete", &[("name", &pending.name)]);
            root = root.child(
                h_flex()
                    .p(rems(0.5))
                    .gap(rems(0.5))
                    .items_center()
                    .justify_between()
                    .rounded(px(6.0))
                    .border(px(1.0))
                    .border_color(palette.warning)
                    .bg(theme.muted)
                    .child(div().text_xs().child(prompt))
                    .child(
                        h_flex()
                            .gap(rems(0.25))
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

        // Column headers with sort controls.
        root = root.child(
            h_flex()
                .w_full()
                .px(rems(0.5))
                .py(rems(0.25))
                .gap(rems(0.5))
                .border_b(px(1.0))
                .border_color(theme.border)
                .child(
                    Button::new("sftp-sort-name")
                        .ghost()
                        .label(self.i18n.text("sftp", "col_name"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.toggle_sort(SortColumn::Name, cx);
                        })),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0)),
                )
                .child(
                    Button::new("sftp-sort-size")
                        .ghost()
                        .label(self.i18n.text("sftp", "col_size"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.toggle_sort(SortColumn::Size, cx);
                        })),
                )
                .child(
                    div()
                        .w(px(64.0))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(self.i18n.text("sftp", "col_mode").to_string()),
                )
                .child(
                    Button::new("sftp-sort-mtime")
                        .ghost()
                        .label(self.i18n.text("sftp", "col_modified"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.toggle_sort(SortColumn::Modified, cx);
                        })),
                )
                .child(
                    div()
                        .w(px(190.0))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(self.i18n.text("sftp", "col_actions").to_string()),
                ),
        );

        let mut list = v_flex().w_full().gap(px(2.0));
        if self.loading {
            list = list.child(
                div()
                    .p(rems(0.75))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.i18n.text("sftp", "loading").to_string()),
            );
        } else if self.entries.is_empty() {
            list = list.child(
                div()
                    .p(rems(0.75))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.i18n.text("sftp", "empty_dir").to_string()),
            );
        } else {
            for entry in &self.entries {
                let is_selected = self.selected.as_ref() == Some(&entry.path);
                let prefix = match entry.kind {
                    RemoteEntryKind::Directory => "[D]",
                    RemoteEntryKind::Symlink { .. } => "[L]",
                    RemoteEntryKind::File => "[F]",
                    RemoteEntryKind::Other => "[?]",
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
                    .map_or_else(|| "-".into(), |mode| format!("{:04o}", mode & 0o7777));
                let mtime_text = entry
                    .metadata
                    .mtime_secs
                    .map_or_else(|| "-".into(), |ts| ts.to_string());
                let entry_select = entry.clone();
                let entry_open = entry.clone();
                let entry_dl = entry.clone();
                let entry_del = entry.clone();
                let row_id = ElementId::Name(format!("sftp-row-{}", entry.path).into());

                let mut name_block = h_flex().gap(rems(0.35)).items_center().child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(prefix),
                );
                name_block = name_block.child(
                    div()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(entry.name.clone()),
                );
                if let Some(badge) = symlink_badge {
                    name_block = name_block.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(theme.accent)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(badge),
                    );
                }

                list = list.child(
                    h_flex()
                        .id(row_id)
                        .w_full()
                        .px(rems(0.5))
                        .py(rems(0.35))
                        .gap(rems(0.5))
                        .items_center()
                        .rounded(px(4.0))
                        .bg(if is_selected {
                            theme.accent
                        } else {
                            theme.background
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
                                .child(name_block),
                        )
                        .child(
                            div()
                                .w(px(72.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(entry.metadata.size.to_string()),
                        )
                        .child(
                            div()
                                .w(px(64.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(mode_text),
                        )
                        .child(
                            div()
                                .w(px(90.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(mtime_text),
                        )
                        .child(
                            h_flex()
                                .w(px(190.0))
                                .gap(rems(0.25))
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

        root.child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .w_full()
                .child(list)
                .overflow_y_scrollbar(),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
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
}

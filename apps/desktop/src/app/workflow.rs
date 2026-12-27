//! GPUI composition of split workspace panes and workflow services.

use std::rc::Rc;
use std::sync::Arc;

use domain::model::{MonitorPhase, RemotePath, TransferId};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, IntoElement, ParentElement, Styled, Window, div, px, relative,
};
use monitor::{MonitorController, MonitorEvent};
use ssh::PooledCommandRunner;
use tokio_util::sync::CancellationToken;

use super::ToriiApp;
use super::UiEvent;
use super::state::{NavSection, WorkspaceTabTarget};
use super::transfers::TransferPhase;
use super::workspace::{PaneId, PaneTool, SplitAxis, WorkspacePane};
use crate::views::editor::RemoteEditorView;
use crate::views::file_transfer::FileTransferView;
use crate::views::monitor::MonitorView;
use crate::views::workspace::{PaneAction, render_pane_tree};

#[derive(Clone, Copy)]
enum TransferAction {
    Pause,
    Resume,
    Cancel,
}

impl ToriiApp {
    pub(super) fn refresh_workflow_context(&mut self, cx: &mut Context<Self>) {
        let servers = &self.state.servers;
        let folders = &self.state.folders;
        self.port_forward_view.update(cx, |view, cx| {
            view.set_context(servers, folders, &self.i18n, cx)
        });
        self.snippets_view.update(cx, |view, cx| {
            view.set_context(servers, folders, &self.i18n, cx)
        });
        for view in self.file_views.values() {
            view.update(cx, |view, cx| view.set_locale(&self.i18n, cx));
        }
        for view in self.editor_views.values() {
            view.update(cx, |view, cx| view.set_locale(&self.i18n, cx));
        }
        for view in self.monitor_views.values() {
            view.update(cx, |view, cx| view.set_locale(self.i18n.clone(), cx));
        }
    }

    fn ensure_pane(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        tool: PaneTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.state.tabs.iter().find(|tab| tab.id == workspace_id) else {
            return;
        };
        let server_id = workspace.server_id;
        let title = workspace.title.clone();
        let local_profile = match &workspace.target {
            WorkspaceTabTarget::Local { profile } => Some(profile.clone()),
            WorkspaceTabTarget::Remote { .. } => None,
        };
        let key = (workspace_id, pane_id);
        match tool {
            PaneTool::Terminal if local_profile.is_some() => {
                if let Some(profile) = local_profile {
                    let needs_terminal = self
                        .state
                        .workspace_layouts
                        .get(&workspace_id)
                        .and_then(|layout| layout.root.pane(pane_id))
                        .and_then(|pane| pane.terminal_id)
                        .is_none();
                    if needs_terminal {
                        self.spawn_local_terminal_tab(profile, Some(key), window, cx);
                    }
                }
            }
            PaneTool::Terminal => {
                let terminal_id = self
                    .state
                    .workspace_layouts
                    .get(&workspace_id)
                    .and_then(|layout| layout.root.pane(pane_id))
                    .and_then(|pane| pane.terminal_id);
                let terminal_id = terminal_id.or_else(|| {
                    self.state
                        .workspace_layouts
                        .get(&workspace_id)
                        .filter(|layout| !layout.terminal_attached(workspace_id))
                        .map(|_| workspace_id)
                });
                if let Some(id) = terminal_id {
                    self.state.attach_terminal(workspace_id, pane_id, id);
                    if let Some(view) = self.terminal_views.get(&id) {
                        view.update(cx, |view, cx| view.focus(window, cx));
                    }
                } else {
                    self.spawn_terminal_tab(server_id, title, None, Some(key), window, cx);
                }
            }
            PaneTool::Sftp => {
                if !self.file_views.contains_key(&key) {
                    let services = self.services.clone();
                    let i18n = self.i18n.clone();
                    self.file_views.insert(
                        key,
                        cx.new(|cx| {
                            FileTransferView::new(
                                services,
                                server_id,
                                workspace_id,
                                pane_id,
                                i18n,
                                window,
                                cx,
                            )
                        }),
                    );
                }
            }
            PaneTool::Editor => {
                if !self.editor_views.contains_key(&key) {
                    let services = self.services.clone();
                    let i18n = self.i18n.clone();
                    self.editor_views.insert(
                        key,
                        cx.new(|cx| RemoteEditorView::new(services, server_id, i18n, window, cx)),
                    );
                }
            }
            PaneTool::Monitor => {
                if local_profile.is_some() {
                    return;
                }
                if !self.monitor_views.contains_key(&key) {
                    let interval_secs = self.state.settings.monitor.interval_secs;
                    let view =
                        cx.new(|_| MonitorView::new(pane_id, self.i18n.clone(), interval_secs));
                    self.monitor_views.insert(key, view);
                }
                if !self.monitor_handles.contains_key(&key) && self.monitor_pending.insert(key) {
                    let services = self.services.clone();
                    let runtime = services.runtime.clone();
                    let runtime_for_run = runtime.clone();
                    let settings = self.state.settings.monitor.clone();
                    let ui_tx = services.ui_tx.clone();
                    runtime.spawn(async move {
                        match services
                            .pool
                            .acquire(server_id, CancellationToken::new())
                            .await
                        {
                            Ok(session) => {
                                let runner = Arc::new(PooledCommandRunner::new(session));
                                let (controller, handle) =
                                    MonitorController::new(runner, &settings);
                                let (events_tx, mut events_rx) =
                                    tokio::sync::mpsc::unbounded_channel::<MonitorEvent>();
                                let forward_tx = ui_tx.clone();
                                tokio::spawn(async move {
                                    while let Some(event) = events_rx.recv().await {
                                        if forward_tx
                                            .send(UiEvent::MonitorEvent {
                                                workspace_id,
                                                pane_id,
                                                event: Box::new(event),
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                });
                                if ui_tx
                                    .send(UiEvent::MonitorControllerReady {
                                        workspace_id,
                                        pane_id,
                                        handle: handle.clone(),
                                    })
                                    .is_err()
                                {
                                    handle.cancel();
                                }
                                drop(runtime_for_run.spawn(controller.run(events_tx)));
                            }
                            Err(error) => {
                                drop(ui_tx.send(UiEvent::MonitorEvent {
                                    workspace_id,
                                    pane_id,
                                    event: Box::new(MonitorEvent {
                                        phase: MonitorPhase::Failed {
                                            message: error.to_string(),
                                        },
                                        sample: None,
                                        history: Vec::new(),
                                    }),
                                }));
                            }
                        }
                    });
                }
            }
        }
    }

    fn handle_pane_action(
        &mut self,
        workspace_id: u64,
        action: PaneAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PaneAction::Select(id) => {
                if let Some(layout) = self.state.workspace_layouts.get_mut(&workspace_id) {
                    layout.select(id);
                }
            }
            PaneAction::Switch(id, tool) => {
                if self
                    .state
                    .workspace_layouts
                    .get_mut(&workspace_id)
                    .is_some_and(|layout| layout.switch(id, tool))
                {
                    self.ensure_pane(workspace_id, id, tool, window, cx);
                }
            }
            PaneAction::Split(id, axis) => {
                let is_local = self
                    .state
                    .workspace_layouts
                    .get(&workspace_id)
                    .and_then(|layout| layout.root.pane(id))
                    .is_some_and(|pane| pane.is_local);
                let split_tool = if is_local {
                    PaneTool::Terminal
                } else {
                    PaneTool::Sftp
                };
                if let Some(new_id) = self
                    .state
                    .workspace_layouts
                    .get_mut(&workspace_id)
                    .and_then(|layout| layout.split(id, axis, split_tool))
                {
                    self.ensure_pane(workspace_id, new_id, split_tool, window, cx);
                }
            }
            PaneAction::Close(id) => {
                if self
                    .editor_views
                    .get(&(workspace_id, id))
                    .is_some_and(|view| view.read(cx).has_dirty(cx))
                {
                    self.state.toast_message =
                        Some(self.i18n.text("editor", "close_dirty_pane").to_string());
                    cx.notify();
                    return;
                }
                if let Some(pane) = self
                    .state
                    .workspace_layouts
                    .get_mut(&workspace_id)
                    .and_then(|layout| layout.close(id))
                {
                    self.file_views.remove(&(workspace_id, id));
                    self.editor_views.remove(&(workspace_id, id));
                    self.monitor_views.remove(&(workspace_id, id));
                    self.monitor_pending.remove(&(workspace_id, id));
                    if let Some(handle) = self.monitor_handles.remove(&(workspace_id, id)) {
                        handle.cancel();
                    }
                    if let Some(terminal_id) = pane.terminal_id
                        && terminal_id != workspace_id
                    {
                        self.state.close_terminal(terminal_id);
                        self.terminal_views.remove(&terminal_id);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn open_remote_editor(
        &mut self,
        workspace_id: u64,
        source: PaneId,
        path: RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.state.workspace_layouts.get_mut(&workspace_id) else {
            return;
        };
        if layout.root.pane(source).is_none() {
            return;
        }
        let pane_id = layout
            .root
            .first_tool(PaneTool::Editor)
            .or_else(|| layout.split(source, SplitAxis::Horizontal, PaneTool::Editor));
        let Some(pane_id) = pane_id else {
            return;
        };
        layout.select(pane_id);
        self.state.active_tab_id = Some(workspace_id);
        self.state.active_section = NavSection::Workspace;
        self.ensure_pane(workspace_id, pane_id, PaneTool::Editor, window, cx);
        if let Some(view) = self.editor_views.get(&(workspace_id, pane_id)) {
            view.update(cx, |view, cx| view.open(path, window, cx));
        }
        cx.notify();
    }

    pub(super) fn workspace_has_dirty(&self, workspace_id: u64, cx: &gpui_kit::App) -> bool {
        self.editor_views
            .iter()
            .any(|((id, _), view)| *id == workspace_id && view.read(cx).has_dirty(cx))
    }

    pub(super) fn remove_workspace_views(&mut self, workspace_id: u64) {
        self.file_views.retain(|(id, _), _| *id != workspace_id);
        self.editor_views.retain(|(id, _), _| *id != workspace_id);
        self.monitor_views.retain(|(id, _), _| *id != workspace_id);
        self.monitor_pending.retain(|(id, _)| *id != workspace_id);
        let stale_handles: Vec<_> = self
            .monitor_handles
            .keys()
            .filter(|(id, _)| *id == workspace_id)
            .copied()
            .collect();
        for key in stale_handles {
            if let Some(handle) = self.monitor_handles.remove(&key) {
                handle.cancel();
            }
        }
        self.terminal_views
            .retain(|id, _| self.state.tabs.iter().any(|tab| tab.id == *id));
    }

    pub(super) fn render_workspace_panes(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let workspace_id = self.state.active_tab_id?;
        let layout = self.state.workspace_layouts.get(&workspace_id)?;
        let weak = cx.entity().downgrade();
        let on_action: crate::components::ValueCallback<PaneAction> =
            Rc::new(move |action, window: &mut Window, cx: &mut gpui_kit::App| {
                if weak
                    .update(cx, |app, cx| {
                        app.handle_pane_action(workspace_id, action, window, cx)
                    })
                    .is_err()
                {
                    tracing::debug!("workspace released before pane action");
                }
            });
        let mut content = |pane: &WorkspacePane| {
            match pane.tool {
                PaneTool::Terminal => pane
                    .terminal_id
                    .and_then(|id| self.terminal_views.get(&id))
                    .map(|view| view.clone().into_any_element()),
                PaneTool::Sftp => self
                    .file_views
                    .get(&(workspace_id, pane.id))
                    .map(|view| view.clone().into_any_element()),
                PaneTool::Editor => self
                    .editor_views
                    .get(&(workspace_id, pane.id))
                    .map(|view| view.clone().into_any_element()),
                PaneTool::Monitor => self
                    .monitor_views
                    .get(&(workspace_id, pane.id))
                    .map(|view| view.clone().into_any_element()),
            }
            .unwrap_or_else(|| {
                div()
                    .child(self.i18n.text("workspace", "tool_unavailable").to_string())
                    .into_any_element()
            })
        };
        Some(render_pane_tree(
            workspace_id,
            &layout.root,
            layout.active,
            &mut content,
            &on_action,
            &self.i18n,
            cx,
        ))
    }

    fn transfer_action(&mut self, id: TransferId, action: TransferAction, cx: &mut Context<Self>) {
        let queue = &self.services.transfer_queue;
        let result = match action {
            TransferAction::Pause => queue.pause(id),
            TransferAction::Resume => queue.resume(id),
            TransferAction::Cancel => queue.cancel(id),
        };
        if let Err(error) = result {
            self.state.toast_message = Some(error.to_string());
        }
        cx.notify();
    }

    pub(super) fn render_transfer_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self
            .transfer_drawer
            .rows
            .iter()
            .filter(|row| row.phase.is_live())
            .count();
        let title = format!("{} ({count})", self.i18n.text("transfer", "title"));
        let mut drawer = v_flex()
            .flex_none()
            .w_full()
            .border_t(px(1.))
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex().px(px(8.)).py(px(4.)).items_center().child(
                    Button::new("transfer-queue-toggle")
                        .ghost()
                        .label(title)
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.transfer_drawer.open = !app.transfer_drawer.open;
                            cx.notify();
                        })),
                ),
            );
        if self.transfer_drawer.open {
            let mut rows = v_flex().w_full().gap(px(4.)).p(px(6.));
            for row in self.transfer_drawer.rows.iter().rev() {
                let id = row.id;
                let fraction = row.total.filter(|total| *total > 0).map_or(
                    if row.phase == TransferPhase::Completed {
                        1.
                    } else {
                        0.
                    },
                    |total| (row.bytes as f32 / total as f32).clamp(0., 1.),
                );
                let label = format!(
                    "{} · {} / {} · {} KiB/s · {} {}",
                    self.i18n.text("transfer", row.phase.key()),
                    row.bytes,
                    row.total
                        .map_or_else(|| "?".into(), |value| value.to_string()),
                    row.bytes_per_second() / 1024,
                    row.symlinks,
                    self.i18n.text("transfer", "symlinks_skipped")
                );
                let mut controls = h_flex().gap(px(4.));
                if row.phase.is_live() {
                    let (action, text) = if row.phase == TransferPhase::Paused {
                        (TransferAction::Resume, "resume")
                    } else {
                        (TransferAction::Pause, "pause")
                    };
                    controls =
                        controls
                            .child(
                                Button::new(gpui_kit::ElementId::Name(
                                    format!("transfer-{id}-{text}").into(),
                                ))
                                .ghost()
                                .label(self.i18n.text("transfer", text).to_string())
                                .on_click(cx.listener(
                                    move |app, _, _, cx| app.transfer_action(id, action, cx),
                                )),
                            )
                            .child(
                                Button::new(gpui_kit::ElementId::Name(
                                    format!("transfer-{id}-cancel").into(),
                                ))
                                .ghost()
                                .label(self.i18n.text("common", "cancel").to_string())
                                .on_click(cx.listener(
                                    move |app, _, _, cx| {
                                        app.transfer_action(id, TransferAction::Cancel, cx)
                                    },
                                )),
                            );
                }
                let mut body = v_flex()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .gap(px(3.))
                    .child(div().text_sm().child(row.label.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .w_full()
                            .rounded(px(2.))
                            .bg(theme.muted)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(2.))
                                    .bg(theme.primary),
                            ),
                    );
                if let Some(error) = &row.error {
                    body = body.child(
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(error.clone()),
                    );
                }
                rows = rows.child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(body)
                        .child(controls),
                );
            }
            drawer = drawer.child(
                div()
                    .w_full()
                    .max_h(px(180.))
                    .child(rows)
                    .overflow_y_scrollbar(),
            );
        }
        drawer.into_any_element()
    }
}

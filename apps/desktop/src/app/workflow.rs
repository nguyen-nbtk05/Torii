//! GPUI composition of split workspace panes and workflow services.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use domain::model::{MonitorPhase, RemotePath, ServerId, TransferId};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use monitor::{MonitorController, MonitorEvent};
use ssh::PooledCommandRunner;
use tokio_util::sync::CancellationToken;

use super::ToriiApp;
use super::UiEvent;
use super::state::{NavSection, WorkspaceTabTarget};
use super::transfers::{TransferPhase, format_transfer_bytes, truncate_middle};
use super::workspace::{
    PaneId, PaneTool, SplitAxis, SplitPlacement, WorkspaceLayout, WorkspacePane,
};
use crate::components::ActionCallback;
use crate::components::ui::{ui_button, ui_icon};
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX, RADIUS_LG, RADIUS_MD, RADIUS_PILL,
    SPACE_SM, SPACE_XS, UiPalette,
};
use crate::views::editor::{RemoteEditorView, should_auto_init_sftp_context};
use crate::views::file_transfer::FileTransferView;
use crate::views::monitor::MonitorView;
use crate::views::remote_desktop::{RemoteDesktopView, RootShareConfirmCallback};
use crate::views::workspace::{PaneAction, format_inline_server_load, render_pane_tree};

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
        let identities = &self.state.identities;
        let privacy_redaction = self.state.privacy_redaction;
        self.port_forward_view.update(cx, |view, cx| {
            view.set_context(
                servers,
                folders,
                identities,
                privacy_redaction,
                &self.i18n,
                cx,
            )
        });
        self.snippets_view.update(cx, |view, cx| {
            view.set_context(servers, folders, &self.i18n, cx)
        });
        let snippets_snapshot = self.state.snippets.clone();
        self.quick_snippets_drawer.update(cx, |view, cx| {
            view.set_snippets(snippets_snapshot, cx);
        });
        for view in self.file_views.values() {
            view.update(cx, |view, cx| view.set_locale(&self.i18n, cx));
        }
        for view in self.editor_views.values() {
            view.update(cx, |view, cx| view.set_locale(&self.i18n, cx));
        }
        for view in self.monitor_views.values() {
            view.update(cx, |view, cx| {
                view.set_locale(self.i18n.clone(), cx);
                view.set_privacy_redaction(privacy_redaction, cx);
            });
        }
        let remote_desktops = &self.state.remote_desktops;
        for view in self.remote_desktop_views.values() {
            view.update(cx, |view, cx| {
                view.set_locale(self.i18n.clone(), cx);
                view.set_profiles(remote_desktops.clone(), cx);
            });
        }
    }

    pub(super) fn ensure_pane(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        tool: PaneTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.id == workspace_id)
        else {
            return;
        };
        let title = workspace.title.clone();
        let target = workspace.target.clone();
        let key = (workspace_id, pane_id);
        match (tool, target) {
            (PaneTool::Terminal, WorkspaceTabTarget::Local { profile }) => {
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
            (PaneTool::Terminal, WorkspaceTabTarget::Remote { server_id, .. }) => {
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
                        .filter(|_| self.state.tabs.iter().any(|tab| tab.id == workspace_id))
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
            (PaneTool::Sftp, WorkspaceTabTarget::Remote { server_id, .. }) => {
                if !self.file_views.contains_key(&key) {
                    let services = self.services.clone();
                    let i18n = self.i18n.clone();
                    let remote_label = self
                        .state
                        .servers
                        .iter()
                        .find(|srv| srv.id == server_id)
                        .map(|srv| srv.host.clone())
                        .or_else(|| {
                            self.state
                                .workspace_tabs
                                .iter()
                                .find(|tab| tab.id == workspace_id)
                                .map(|tab| tab.title.clone())
                        })
                        .unwrap_or_else(|| i18n.text("sftp", "remote_pane").to_string());
                    let privacy_redaction = self.state.privacy_redaction;
                    self.file_views.insert(
                        key,
                        cx.new(|cx| {
                            FileTransferView::new(
                                services,
                                server_id,
                                workspace_id,
                                pane_id,
                                remote_label,
                                privacy_redaction,
                                i18n,
                                window,
                                cx,
                            )
                        }),
                    );
                }
            }
            (PaneTool::Editor, target @ WorkspaceTabTarget::Remote { .. }) => {
                self.ensure_editor_pane(workspace_id, pane_id, &target, true, window, cx);
            }
            (PaneTool::Monitor, WorkspaceTabTarget::Remote { server_id, .. }) => {
                if !self.monitor_views.contains_key(&key) {
                    let weak = cx.entity().downgrade();
                    let on_retry: ActionCallback = Rc::new(move |_window, cx| {
                        if weak
                            .update(cx, |app, cx| app.retry_monitor(workspace_id, pane_id, cx))
                            .is_err()
                        {
                            tracing::debug!("workspace released before monitor retry");
                        }
                    });
                    let interval_secs = self.state.settings.monitor.interval_secs;
                    let privacy_redaction = self.state.privacy_redaction;
                    let view = cx.new(|cx| {
                        let mut mv = MonitorView::new(
                            workspace_id,
                            pane_id,
                            self.i18n.clone(),
                            interval_secs,
                            on_retry,
                        );
                        mv.set_privacy_redaction(privacy_redaction, cx);
                        mv
                    });
                    self.monitor_views.insert(key, view);
                }
                if !self.monitor_handles.contains_key(&key) && !self.monitor_pending.contains(&key)
                {
                    self.start_monitor_pane(workspace_id, pane_id, server_id, cx);
                }
                self.sync_monitor_visibility(cx);
            }
            (
                PaneTool::Sftp | PaneTool::Editor | PaneTool::Monitor,
                WorkspaceTabTarget::Local { .. } | WorkspaceTabTarget::RemoteDesktop { .. },
            ) => {}
            (PaneTool::Terminal, WorkspaceTabTarget::RemoteDesktop { .. }) => {}
            (PaneTool::RemoteDesktop, target) => {
                if !self.remote_desktop_views.contains_key(&key) {
                    let services = self.services.clone();
                    let i18n = self.i18n.clone();
                    let profiles = self.state.remote_desktops.clone();
                    let server_id = target.remote_server_id();
                    let locked_profile_id = target.remote_desktop_profile_id();
                    let weak = cx.entity().downgrade();
                    let on_confirm_roots: RootShareConfirmCallback =
                        Rc::new(move |approved_profile, paths, app_cx| {
                            if weak
                                .update(app_cx, |app, inner_cx| {
                                    app.state.pending_root_shares.push_back(
                                        super::state::PendingRootShareDialog {
                                            workspace_id,
                                            pane_id,
                                            approved_profile,
                                            paths,
                                        },
                                    );
                                    inner_cx.notify();
                                })
                                .is_err()
                            {
                                tracing::debug!(
                                    "workspace released before root share confirmation modal"
                                );
                            }
                        });
                    self.remote_desktop_views.insert(
                        key,
                        cx.new(|cx| {
                            RemoteDesktopView::new(
                                services,
                                workspace_id,
                                pane_id,
                                server_id,
                                locked_profile_id,
                                profiles,
                                i18n,
                                on_confirm_roots,
                                cx,
                            )
                        }),
                    );
                }
            }
        }
    }

    fn start_monitor_pane(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        server_id: ServerId,
        _cx: &mut Context<Self>,
    ) {
        let key = (workspace_id, pane_id);
        if self.monitor_handles.contains_key(&key) || !self.monitor_pending.insert(key) {
            return;
        }
        self.monitor_auto_paused.remove(&key);
        if let Some(previous_cancel) = self.monitor_acquire_cancels.remove(&key) {
            previous_cancel.cancel();
        }
        self.next_monitor_generation = self.next_monitor_generation.wrapping_add(1);
        let generation = self.next_monitor_generation;
        self.monitor_generations.insert(key, generation);

        let acquire_cancel = CancellationToken::new();
        self.monitor_acquire_cancels
            .insert(key, acquire_cancel.clone());

        let services = self.services.clone();
        let runtime = services.runtime.clone();
        let runtime_for_run = runtime.clone();
        let settings = self.state.settings.monitor.clone();
        let ui_tx = services.ui_tx.clone();
        drop(runtime.spawn(async move {
            match services
                .pool
                .acquire(server_id, acquire_cancel.clone())
                .await
            {
                Ok(session) => {
                    if acquire_cancel.is_cancelled() {
                        return;
                    }
                    let runner = Arc::new(PooledCommandRunner::new(session));
                    let (controller, handle) = MonitorController::new(runner, &settings);
                    let (events_tx, mut events_rx) =
                        tokio::sync::mpsc::unbounded_channel::<MonitorEvent>();
                    let forward_tx = ui_tx.clone();
                    drop(runtime_for_run.spawn(async move {
                        while let Some(event) = events_rx.recv().await {
                            if forward_tx
                                .send(UiEvent::MonitorEvent {
                                    workspace_id,
                                    pane_id,
                                    generation,
                                    event: Box::new(event),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }));
                    if ui_tx
                        .send(UiEvent::MonitorControllerReady {
                            workspace_id,
                            pane_id,
                            generation,
                            handle: handle.clone(),
                        })
                        .is_err()
                    {
                        handle.cancel();
                        return;
                    }
                    drop(runtime_for_run.spawn(controller.run(events_tx)));
                }
                Err(error) => {
                    if acquire_cancel.is_cancelled() {
                        return;
                    }
                    if ui_tx
                        .send(UiEvent::MonitorEvent {
                            workspace_id,
                            pane_id,
                            generation,
                            event: Box::new(MonitorEvent {
                                phase: MonitorPhase::Failed {
                                    message: error.to_string(),
                                },
                                sample: None,
                                history: Vec::new(),
                            }),
                        })
                        .is_err()
                    {
                        tracing::debug!("UI closed before monitor error event");
                    }
                }
            }
        }));
    }

    pub(super) fn retry_monitor(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        cx: &mut Context<Self>,
    ) {
        let Some(server_id) = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.id == workspace_id)
            .and_then(|tab| tab.target.remote_server_id())
        else {
            return;
        };
        let key = (workspace_id, pane_id);
        self.monitor_auto_paused.remove(&key);
        if let Some(view) = self.monitor_views.get(&key) {
            view.update(cx, |view, cx| view.reset_for_retry(cx));
        }

        if let Some(handle) = self.monitor_handles.get(&key).cloned()
            && handle.is_alive()
            && !handle.is_cancelled()
        {
            handle.retry();
            self.sync_monitor_visibility(cx);
            return;
        }

        if let Some(acquire_cancel) = self.monitor_acquire_cancels.remove(&key) {
            acquire_cancel.cancel();
        }
        self.monitor_pending.remove(&key);
        if let Some(stale) = self.monitor_handles.remove(&key) {
            stale.cancel();
        }
        if let Some(view) = self.monitor_views.get(&key) {
            view.update(cx, |view, _| view.clear_handle());
        }
        self.start_monitor_pane(workspace_id, pane_id, server_id, cx);
        self.sync_monitor_visibility(cx);
    }

    pub(super) fn sync_monitor_visibility(&mut self, cx: &mut Context<Self>) {
        let handles: Vec<((u64, PaneId), _)> = self
            .monitor_handles
            .iter()
            .map(|(key, handle)| (*key, handle.clone()))
            .collect();
        for (key, handle) in handles {
            let (workspace_id, pane_id) = key;
            let visible = self.state.active_section == NavSection::Workspace
                && self.state.active_tab_id == Some(workspace_id)
                && self
                    .state
                    .workspace_layouts
                    .get(&workspace_id)
                    .and_then(|layout| layout.root.pane(pane_id))
                    .is_some_and(|pane| pane.tool == PaneTool::Monitor);
            let user_paused = self
                .monitor_views
                .get(&key)
                .is_some_and(|view| view.read(cx).is_user_paused());
            if !visible {
                if !user_paused && self.monitor_auto_paused.insert(key) {
                    handle.pause();
                }
            } else if self.monitor_auto_paused.remove(&key) && !user_paused {
                handle.resume();
            }
        }
    }

    pub(super) fn on_remote_connected(&mut self, server_id: ServerId, cx: &mut Context<Self>) {
        let workspace_ids: HashSet<u64> = self
            .state
            .workspace_tabs
            .iter()
            .filter(|tab| tab.target.remote_server_id() == Some(server_id))
            .map(|tab| tab.id)
            .collect();
        let keys: Vec<(u64, PaneId)> = self
            .monitor_views
            .keys()
            .filter(|(workspace_id, _)| workspace_ids.contains(workspace_id))
            .copied()
            .collect();
        for (workspace_id, pane_id) in keys {
            let key = (workspace_id, pane_id);
            if self.monitor_pending.contains(&key) {
                continue;
            }
            if let Some(handle) = self.monitor_handles.get(&key).cloned()
                && handle.is_alive()
                && !handle.is_cancelled()
            {
                handle.reset_connection();
            } else {
                self.retry_monitor(workspace_id, pane_id, cx);
            }
        }
        self.sync_monitor_visibility(cx);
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
                    self.state.sync_workspace_status(workspace_id);
                }
            }
            PaneAction::Switch(id, tool) => {
                if self
                    .state
                    .workspace_layouts
                    .get_mut(&workspace_id)
                    .is_some_and(|layout| layout.switch(id, tool))
                {
                    self.state.sync_workspace_status(workspace_id);
                    self.ensure_pane(workspace_id, id, tool, window, cx);
                    self.sync_monitor_visibility(cx);
                }
            }
            PaneAction::Split(id, axis) => {
                let placement = match axis {
                    SplitAxis::Horizontal => SplitPlacement::Right,
                    SplitAxis::Vertical => SplitPlacement::Bottom,
                };
                self.split_workspace_pane(workspace_id, id, placement, window, cx);
            }
            PaneAction::SplitPlaced(id, placement) => {
                self.state.split_overlay_pane = None;
                self.split_workspace_pane(workspace_id, id, placement, window, cx);
            }
            PaneAction::ToggleSplitOverlay(id) => {
                let target = (workspace_id, id);
                if self.state.split_overlay_pane == Some(target) {
                    self.state.split_overlay_pane = None;
                } else {
                    self.state.split_overlay_pane = Some(target);
                }
            }
            PaneAction::OpenSnippets => {
                self.state.terminal_snippets_open = !self.state.terminal_snippets_open;
                if self.state.terminal_snippets_open {
                    self.quick_snippets_drawer.update(cx, |drawer, drawer_cx| {
                        drawer.focus_search(window, drawer_cx)
                    });
                } else {
                    self.focus_active_terminal_if_workspace(window, cx);
                }
            }
            PaneAction::ToggleFind => {
                let mut closed_search = false;
                if let Some(tab) = self.state.active_tab_mut() {
                    tab.search_open = !tab.search_open;
                    if tab.search_open {
                        self.search_input.update(cx, |input, input_cx| {
                            input.focus(window, input_cx);
                        });
                    } else {
                        closed_search = true;
                    }
                }
                if closed_search {
                    if let Some(term_id) = self.state.active_terminal_id()
                        && let Some(view) = self.terminal_views.get(&term_id).cloned()
                    {
                        view.update(cx, |term_view, term_cx| {
                            term_view.focus_search_match(None, term_cx);
                        });
                    }
                    self.focus_active_terminal_if_workspace(window, cx);
                }
            }
            PaneAction::Reconnect => {
                self.reconnect_workspace_tab(workspace_id, window, cx);
                return;
            }
            PaneAction::ShowTabError => {
                if let Some(super::state::TabStatus::Error(message)) = self
                    .state
                    .workspace_tabs
                    .iter()
                    .find(|tab| tab.id == workspace_id)
                    .map(|tab| &tab.status)
                {
                    let formatted =
                        format!("{}: {message}", self.i18n.text("common", "status_error"));
                    self.state
                        .set_toast(super::state::ToastTone::Error, formatted);
                }
            }
            PaneAction::Close(id) => {
                if self.state.split_overlay_pane == Some((workspace_id, id)) {
                    self.state.split_overlay_pane = None;
                }
                if self
                    .editor_views
                    .get(&(workspace_id, id))
                    .is_some_and(|view| view.read(cx).has_dirty(cx))
                {
                    self.state.set_toast(
                        super::state::ToastTone::Warning,
                        self.i18n.text("editor", "close_dirty_pane").to_string(),
                    );
                    cx.notify();
                    return;
                }
                if let Some(pane) = self
                    .state
                    .workspace_layouts
                    .get_mut(&workspace_id)
                    .and_then(|layout| layout.close(id))
                {
                    let key = (workspace_id, id);
                    self.file_views.remove(&key);
                    self.editor_views.remove(&key);
                    self.monitor_views.remove(&key);
                    if let Some(rd_view) = self.remote_desktop_views.remove(&key) {
                        rd_view.update(cx, |view, view_cx| view.teardown(view_cx));
                    }
                    self.monitor_pending.remove(&key);
                    self.monitor_generations.remove(&key);
                    self.monitor_auto_paused.remove(&key);
                    if let Some(acquire_cancel) = self.monitor_acquire_cancels.remove(&key) {
                        acquire_cancel.cancel();
                    }
                    if let Some(handle) = self.monitor_handles.remove(&key) {
                        handle.cancel();
                    }
                    if let Some(terminal_id) = pane.terminal_id {
                        self.state.close_terminal(terminal_id);
                        self.terminal_views.remove(&terminal_id);
                    }
                    self.sync_monitor_visibility(cx);
                }
            }
        }
        cx.notify();
    }

    fn split_workspace_pane(
        &mut self,
        workspace_id: u64,
        id: PaneId,
        placement: SplitPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (is_local, remote_desktop_only) = self
            .state
            .workspace_layouts
            .get(&workspace_id)
            .and_then(|layout| layout.root.pane(id))
            .map_or((false, false), |pane| {
                (pane.is_local, pane.remote_desktop_only)
            });
        let split_tool = if remote_desktop_only {
            PaneTool::RemoteDesktop
        } else if is_local {
            PaneTool::Terminal
        } else {
            PaneTool::Sftp
        };
        if let Some(new_id) = self
            .state
            .workspace_layouts
            .get_mut(&workspace_id)
            .and_then(|layout| layout.split_placed(id, placement, split_tool))
        {
            self.ensure_pane(workspace_id, new_id, split_tool, window, cx);
        }
    }

    fn ensure_editor_pane(
        &mut self,
        workspace_id: u64,
        pane_id: PaneId,
        target: &WorkspaceTabTarget,
        auto_warm_sftp: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (workspace_id, pane_id);
        if let Some(server_id) =
            should_auto_init_sftp_context(self.editor_views.contains_key(&key), target)
        {
            let services = self.services.clone();
            let i18n = self.i18n.clone();
            let weak = cx.entity().downgrade();
            let on_browse_sftp: ActionCallback = Rc::new(move |window, cx| {
                if weak
                    .update(cx, |app, cx| {
                        app.handle_pane_action(
                            workspace_id,
                            PaneAction::Switch(pane_id, PaneTool::Sftp),
                            window,
                            cx,
                        );
                    })
                    .is_err()
                {
                    tracing::debug!("workspace released before editor browse SFTP action");
                }
            });
            self.editor_views.insert(
                key,
                cx.new(|cx| {
                    RemoteEditorView::new(
                        services,
                        server_id,
                        i18n,
                        Some(on_browse_sftp),
                        auto_warm_sftp,
                        window,
                        cx,
                    )
                }),
            );
        }
    }

    pub(super) fn open_remote_editor(
        &mut self,
        workspace_id: u64,
        source: PaneId,
        path: RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.id == workspace_id)
            .map(|tab| tab.target.clone())
        else {
            return;
        };
        let Some(pane_id) = self
            .state
            .workspace_layouts
            .get_mut(&workspace_id)
            .and_then(|layout| switch_pane_to_remote_editor(layout, source))
        else {
            return;
        };
        self.state.sync_workspace_status(workspace_id);
        self.state.active_tab_id = Some(workspace_id);
        self.state.active_section = NavSection::Workspace;
        self.ensure_editor_pane(workspace_id, pane_id, &target, false, window, cx);
        self.sync_monitor_visibility(cx);
        if let Some(view) = self.editor_views.get(&(workspace_id, pane_id)).cloned() {
            view.update(cx, |view, cx| view.open(path, window, cx));
        }
        cx.notify();
    }

    pub(super) fn workspace_has_dirty(&self, workspace_id: u64, cx: &gpui_kit::App) -> bool {
        self.editor_views
            .iter()
            .any(|((id, _), view)| *id == workspace_id && view.read(cx).has_dirty(cx))
    }

    pub(super) fn remove_workspace_views(&mut self, workspace_id: u64, cx: &mut Context<Self>) {
        self.file_views.retain(|(id, _), _| *id != workspace_id);
        self.editor_views.retain(|(id, _), _| *id != workspace_id);
        self.monitor_views.retain(|(id, _), _| *id != workspace_id);
        let stale_rd_keys: Vec<_> = self
            .remote_desktop_views
            .keys()
            .filter(|(id, _)| *id == workspace_id)
            .copied()
            .collect();
        for key in stale_rd_keys {
            if let Some(rd_view) = self.remote_desktop_views.remove(&key) {
                rd_view.update(cx, |view, view_cx| view.teardown(view_cx));
            }
        }
        self.monitor_pending.retain(|(id, _)| *id != workspace_id);
        self.monitor_generations
            .retain(|(id, _), _| *id != workspace_id);
        self.monitor_auto_paused
            .retain(|(id, _)| *id != workspace_id);
        let stale_cancels: Vec<_> = self
            .monitor_acquire_cancels
            .keys()
            .filter(|(id, _)| *id == workspace_id)
            .copied()
            .collect();
        for key in stale_cancels {
            if let Some(cancel) = self.monitor_acquire_cancels.remove(&key) {
                cancel.cancel();
            }
        }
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
                PaneTool::RemoteDesktop => self
                    .remote_desktop_views
                    .get(&(workspace_id, pane.id))
                    .map(|view| view.clone().into_any_element()),
            }
            .unwrap_or_else(|| {
                div()
                    .child(self.i18n.text("workspace", "tool_unavailable").to_string())
                    .into_any_element()
            })
        };
        let active_workspace_tab = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.id == workspace_id);
        let tab_status = active_workspace_tab.map(|tab| &tab.status);
        let can_reconnect = active_workspace_tab.is_some_and(|tab| !tab.target.is_ephemeral());
        let inline_load = active_workspace_tab
            .and_then(|tab| tab.target.remote_server_id())
            .and_then(|server_id| self.state.latest_monitor_samples.get(&server_id))
            .map(format_inline_server_load);
        let split_overlay_pane = self
            .state
            .split_overlay_pane
            .and_then(|(ws_id, pane_id)| (ws_id == workspace_id).then_some(pane_id));
        Some(render_pane_tree(
            workspace_id,
            &layout.root,
            layout.active,
            tab_status,
            can_reconnect,
            inline_load.as_ref(),
            split_overlay_pane,
            self.state.terminal_snippets_open,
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
            self.state
                .set_toast(super::state::ToastTone::Error, error.to_string());
        }
        cx.notify();
    }

    pub(super) fn render_transfer_drawer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.transfer_drawer.rows.is_empty() {
            return None;
        }
        let palette = UiPalette::of(cx);
        let live_count = self
            .transfer_drawer
            .rows
            .iter()
            .filter(|row| row.phase.is_live())
            .count();
        let total_count = self.transfer_drawer.rows.len();
        let has_finished = total_count > live_count;
        let badge_count = if live_count > 0 {
            live_count
        } else {
            total_count
        };
        let chevron_icon = if self.transfer_drawer.open {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };

        let mut drawer = v_flex()
            .flex_none()
            .w_full()
            .border_t(px(1.0))
            .border_color(palette.hairline)
            .bg(palette.surface)
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.0))
                    .px(px(SPACE_SM))
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .id("transfer-queue-toggle")
                            .h(px(28.0))
                            .px(px(8.0))
                            .gap(px(6.0))
                            .items_center()
                            .rounded(px(RADIUS_MD))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.transfer_drawer.open = !app.transfer_drawer.open;
                                cx.notify();
                            }))
                            .child(ui_icon(
                                IconName::ArrowLeftRight,
                                13.0,
                                if live_count > 0 {
                                    palette.accent
                                } else {
                                    palette.ink_secondary
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(FONT_BODY_PX - 0.5))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_primary)
                                    .child(self.i18n.text("transfer", "title").to_string()),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(if live_count > 0 {
                                        palette.accent_fill
                                    } else {
                                        palette.control_fill
                                    })
                                    .text_size(px(FONT_HELP_PX - 0.5))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(if live_count > 0 {
                                        palette.accent
                                    } else {
                                        palette.ink_secondary
                                    })
                                    .child(badge_count.to_string()),
                            )
                            .child(ui_icon(chevron_icon, 13.0, palette.ink_tertiary)),
                    )
                    .when(has_finished, |bar| {
                        bar.child(
                            ui_button("transfer-clear-finished")
                                .ghost()
                                .label(self.i18n.text("transfer", "clear_finished"))
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.transfer_drawer.clear_finished();
                                    cx.notify();
                                })),
                        )
                    }),
            );
        if self.transfer_drawer.open {
            let mut rows = v_flex().w_full().gap(px(6.0)).p(px(SPACE_SM));
            for row in self.transfer_drawer.rows.iter().rev() {
                let id = row.id;
                let fraction = row.total.filter(|total| *total > 0).map_or(
                    if row.phase == TransferPhase::Completed {
                        1.0
                    } else {
                        0.0
                    },
                    |total| (row.bytes as f32 / total as f32).clamp(0.0, 1.0),
                );
                let display_name = truncate_middle(&row.label, 42);
                let total_str = row.total.map_or_else(|| "?".into(), format_transfer_bytes);
                let rate_str = format!("{}/s", format_transfer_bytes(row.bytes_per_second()));
                let progress_summary = if row.symlinks > 0 {
                    format!(
                        "{} / {} · {} · {} {}",
                        format_transfer_bytes(row.bytes),
                        total_str,
                        rate_str,
                        row.symlinks,
                        self.i18n.text("transfer", "symlinks_skipped")
                    )
                } else {
                    format!(
                        "{} / {} · {}",
                        format_transfer_bytes(row.bytes),
                        total_str,
                        rate_str
                    )
                };
                let mut controls = h_flex().gap(px(SPACE_XS));
                if row.phase.is_live() {
                    let (action, text) = if row.phase == TransferPhase::Paused {
                        (TransferAction::Resume, "resume")
                    } else {
                        (TransferAction::Pause, "pause")
                    };
                    controls =
                        controls
                            .child(
                                ui_button(gpui_kit::ElementId::Name(
                                    format!("transfer-{id}-{text}").into(),
                                ))
                                .ghost()
                                .label(self.i18n.text("transfer", text).to_string())
                                .on_click(cx.listener(
                                    move |app, _, _, cx| app.transfer_action(id, action, cx),
                                )),
                            )
                            .child(
                                ui_button(gpui_kit::ElementId::Name(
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
                let phase_color = match row.phase {
                    TransferPhase::Completed => palette.success,
                    TransferPhase::Failed => palette.danger,
                    TransferPhase::Paused | TransferPhase::Queued => palette.warning,
                    TransferPhase::Running => palette.accent,
                    TransferPhase::Cancelled => palette.ink_tertiary,
                };
                let mut card = v_flex()
                    .flex_none()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .gap(px(5.0))
                    .rounded(px(RADIUS_LG))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(
                        h_flex()
                            .w_full()
                            .min_h(px(22.0))
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_SM))
                            .child(
                                h_flex()
                                    .flex_grow(1.0)
                                    .flex_shrink(1.0)
                                    .flex_basis(relative(0.0))
                                    .min_w(px(0.0))
                                    .items_center()
                                    .gap(px(8.0))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(RADIUS_PILL))
                                            .bg(phase_color.opacity(0.14))
                                            .text_size(px(FONT_LABEL_PX - 0.5))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(phase_color)
                                            .whitespace_nowrap()
                                            .child(
                                                self.i18n
                                                    .text("transfer", row.phase.key())
                                                    .to_uppercase(),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(FONT_CODE_PX))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(palette.ink_primary)
                                            .child(display_name),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(SPACE_SM))
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(FONT_HELP_PX - 0.5))
                                            .text_color(palette.ink_secondary)
                                            .whitespace_nowrap()
                                            .child(progress_summary),
                                    )
                                    .child(controls),
                            ),
                    )
                    .child(
                        div()
                            .h(px(3.0))
                            .w_full()
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.surface_sunken)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(if row.phase == TransferPhase::Failed {
                                        palette.danger
                                    } else if row.phase == TransferPhase::Completed {
                                        palette.success
                                    } else {
                                        palette.accent
                                    }),
                            ),
                    );
                if let Some(error) = &row.error {
                    let lower = error.to_ascii_lowercase();
                    let error_text = if lower.contains("atomic write unavailable")
                        || lower.contains("permission denied")
                    {
                        self.i18n
                            .text("transfer", "permission_denied_hint")
                            .to_string()
                    } else {
                        error.clone()
                    };
                    card = card.child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(px(FONT_HELP_PX - 0.5))
                            .text_color(palette.danger)
                            .child(error_text),
                    );
                }
                rows = rows.child(card);
            }
            let newest_has_error = self
                .transfer_drawer
                .rows
                .last()
                .is_some_and(|row| row.error.is_some());
            let single_card_viewport_h = if newest_has_error { 92.0 } else { 68.0 };
            let list_container: AnyElement = if total_count > 1 {
                div()
                    .w_full()
                    .h(px(single_card_viewport_h))
                    .border_t(px(1.0))
                    .border_color(palette.hairline)
                    .bg(palette.window)
                    .child(rows)
                    .overflow_y_scrollbar()
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .border_t(px(1.0))
                    .border_color(palette.hairline)
                    .bg(palette.window)
                    .child(rows)
                    .into_any_element()
            };
            drawer = drawer.child(list_container);
        }
        Some(drawer.into_any_element())
    }
}

/// Switch the invoking workspace pane directly to full-pane `PaneTool::Editor` instead of
/// splitting the workspace, preserving the existing SFTP view for instant return.
pub(super) fn switch_pane_to_remote_editor(
    layout: &mut WorkspaceLayout,
    source: PaneId,
) -> Option<PaneId> {
    layout.switch(source, PaneTool::Editor).then_some(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_remote_editor_switches_in_place_without_splitting() {
        let mut layout = WorkspaceLayout::new_with_kind(1, false);
        assert!(layout.switch(1, PaneTool::Sftp));
        assert!(!layout.is_split());

        let target = switch_pane_to_remote_editor(&mut layout, 1);
        assert_eq!(target, Some(1));
        assert!(!layout.is_split());
        assert_eq!(
            layout.root.pane(1).map(|pane| pane.tool),
            Some(PaneTool::Editor)
        );

        // Returning to SFTP and opening another file must keep reusing the full pane.
        assert!(layout.switch(1, PaneTool::Sftp));
        let second = switch_pane_to_remote_editor(&mut layout, 1);
        assert_eq!(second, Some(1));
        assert!(!layout.is_split());
        assert_eq!(
            layout.root.pane(1).map(|pane| pane.tool),
            Some(PaneTool::Editor)
        );
    }

    #[test]
    fn opening_remote_editor_rejects_local_or_missing_panes() {
        let mut local = WorkspaceLayout::new_with_kind(1, true);
        assert_eq!(switch_pane_to_remote_editor(&mut local, 1), None);
        assert_eq!(switch_pane_to_remote_editor(&mut local, 99), None);
    }
}

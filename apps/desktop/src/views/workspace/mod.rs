//! Multi-tab SSH workspace hosting active GPU terminal sessions and scrollback search.

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative, rems, rgb,
};

use crate::app::i18n::I18n;
use crate::app::state::{TabStatus, TerminalTab, WorkspaceTabEntry};
use crate::app::workspace::{PaneId, PaneNode, PaneTool, SplitAxis, WorkspacePane};
use crate::components::{ActionCallback, ValueCallback};

/// Callbacks injected into the Workspace view.
pub struct WorkspaceCallbacks {
    pub on_select_tab: ValueCallback<u64>,
    pub on_close_tab: ValueCallback<u64>,
    pub on_reconnect_tab: ValueCallback<u64>,
    pub on_run_search: ActionCallback,
    pub on_prev_match: ActionCallback,
    pub on_next_match: ActionCallback,
    pub on_close_search: ActionCallback,
}

#[derive(Clone, Copy)]
pub enum PaneAction {
    Select(PaneId),
    Switch(PaneId, PaneTool),
    Split(PaneId, SplitAxis),
    Close(PaneId),
}

/// Layout a per-workspace pane tree using native resizable groups.
pub fn render_pane_tree(
    workspace_id: u64,
    node: &PaneNode,
    active: PaneId,
    content: &mut dyn FnMut(&WorkspacePane) -> AnyElement,
    on_action: &ValueCallback<PaneAction>,
    i18n: &I18n,
    cx: &App,
) -> AnyElement {
    let can_close = matches!(node, PaneNode::Split { .. });
    render_pane_node(
        workspace_id,
        node,
        active,
        can_close,
        content,
        on_action,
        i18n,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_pane_node(
    workspace_id: u64,
    node: &PaneNode,
    active: PaneId,
    can_close: bool,
    content: &mut dyn FnMut(&WorkspacePane) -> AnyElement,
    on_action: &ValueCallback<PaneAction>,
    i18n: &I18n,
    cx: &App,
) -> AnyElement {
    match node {
        PaneNode::Split {
            id,
            axis,
            first,
            second,
        } => {
            let group_id =
                gpui_kit::ElementId::Name(format!("workspace-{workspace_id}-split-{id}").into());
            let group = match axis {
                SplitAxis::Horizontal => h_resizable(group_id),
                SplitAxis::Vertical => v_resizable(group_id),
            };
            group
                .child(resizable_panel().child(render_pane_node(
                    workspace_id,
                    first,
                    active,
                    true,
                    content,
                    on_action,
                    i18n,
                    cx,
                )))
                .child(resizable_panel().child(render_pane_node(
                    workspace_id,
                    second,
                    active,
                    true,
                    content,
                    on_action,
                    i18n,
                    cx,
                )))
                .into_any_element()
        }
        PaneNode::Leaf(pane) => {
            let theme = cx.theme();
            let id = pane.id;
            let mut tools = h_flex()
                .w_full()
                .flex_wrap()
                .gap(px(3.))
                .items_center()
                .px(px(6.))
                .py(px(3.))
                .bg(theme.muted)
                .border_b(px(1.))
                .border_color(theme.border);
            let mut tool_entries: Vec<(PaneTool, &str)> = vec![(PaneTool::Terminal, "terminal")];
            if !pane.is_local {
                tool_entries.extend([
                    (PaneTool::Sftp, "sftp"),
                    (PaneTool::Editor, "editor"),
                    (PaneTool::Monitor, "monitor"),
                ]);
            }
            for (tool, key) in tool_entries {
                let cb = on_action.clone();
                tools = tools.child(
                    Button::new(gpui_kit::ElementId::Name(format!("pane-{id}-{key}").into()))
                        .label(i18n.text("workspace", key).to_string())
                        .when(pane.tool == tool, ButtonVariants::primary)
                        .when(pane.tool != tool, ButtonVariants::ghost)
                        .on_click(move |_, window, cx| {
                            cb(PaneAction::Switch(id, tool), window, cx)
                        }),
                );
            }
            if !pane.is_local {
                tools = tools.child(
                    Button::new(gpui_kit::ElementId::Name(
                        format!("pane-{id}-remote_desktop").into(),
                    ))
                    .ghost()
                    .disabled(true)
                    .label(i18n.text("workspace", "remote_desktop").to_string()),
                );
            }
            tools = tools.child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0)),
            );
            for (axis, key) in [
                (SplitAxis::Horizontal, "split_horizontal"),
                (SplitAxis::Vertical, "split_vertical"),
            ] {
                let cb = on_action.clone();
                tools = tools.child(
                    Button::new(gpui_kit::ElementId::Name(format!("pane-{id}-{key}").into()))
                        .ghost()
                        .label(i18n.text("workspace", key).to_string())
                        .on_click(move |_, window, cx| cb(PaneAction::Split(id, axis), window, cx)),
                );
            }
            let focus = on_action.clone();
            if can_close {
                let close = on_action.clone();
                tools = tools.child(
                    Button::new(gpui_kit::ElementId::Name(format!("pane-{id}-close").into()))
                        .ghost()
                        .label("×")
                        .on_click(move |_, window, cx| close(PaneAction::Close(id), window, cx)),
                );
            }
            v_flex()
                .id(gpui_kit::ElementId::Name(
                    format!("workspace-{workspace_id}-pane-{id}").into(),
                ))
                .size_full()
                .overflow_hidden()
                .border(px(1.))
                .border_color(if id == active {
                    rgb(0xFF7645).into()
                } else {
                    theme.border
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    focus(PaneAction::Select(id), window, cx)
                })
                .child(tools)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .size_full()
                        .overflow_hidden()
                        .child(content(pane)),
                )
                .into_any_element()
        }
    }
}

/// Render the multi-tab SSH/local workspace and active terminal viewport.
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_view(
    workspace_tabs: &[WorkspaceTabEntry],
    terminal_tabs: &[TerminalTab],
    active_tab_id: Option<u64>,
    active_terminal_id: Option<u64>,
    pane_content: Option<AnyElement>,
    transfer_drawer: AnyElement,
    search_input: &Entity<InputState>,
    i18n: &I18n,
    callbacks: &WorkspaceCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

    if workspace_tabs.is_empty() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p(rems(1.5))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(i18n.text("terminal", "no_tabs").to_string()),
            )
            .into_any_element();
    }

    let mut tab_bar = h_flex()
        .w_full()
        .h(px(40.0))
        .px(rems(0.5))
        .gap(rems(0.25))
        .items_center()
        .bg(theme.sidebar)
        .border_b(px(1.0))
        .border_color(theme.border);

    for tab in workspace_tabs {
        let tab_id = tab.id;
        let active = active_tab_id == Some(tab_id);
        let select_cb = callbacks.on_select_tab.clone();
        let close_cb = callbacks.on_close_tab.clone();
        let dot_color = match &tab.status {
            TabStatus::Connected => rgb(0x2E7D4F),
            TabStatus::Connecting => rgb(0xE5B567),
            TabStatus::Disconnected => rgb(0x6E6762),
            TabStatus::Error(_) => rgb(0xD42F1A),
        };

        tab_bar = tab_bar.child(
            h_flex()
                .id(gpui_kit::ElementId::Name(
                    format!("workspace-tab-{tab_id}").into(),
                ))
                .h(px(30.0))
                .px(rems(0.75))
                .gap(rems(0.5))
                .items_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .bg(if active {
                    theme.background
                } else {
                    theme.muted
                })
                .border(px(1.0))
                .border_color(if active {
                    rgb(0xFF7645).into()
                } else {
                    theme.border
                })
                .on_click(move |_event, window, cx| select_cb(tab_id, window, cx))
                .child(div().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(dot_color))
                .child(
                    div()
                        .text_xs()
                        .font_weight(if active {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(theme.foreground)
                        .child(tab.title.clone()),
                )
                .child(
                    Button::new(gpui_kit::ElementId::Name(
                        format!("close-tab-{tab_id}").into(),
                    ))
                    .ghost()
                    .label("×")
                    .on_click(move |_event, window, cx| close_cb(tab_id, window, cx)),
                ),
        );
    }

    let active_tab = active_tab_id.and_then(|id| workspace_tabs.iter().find(|tab| tab.id == id));
    let mut body = v_flex().size_full().child(tab_bar);

    if let Some(tab) = active_tab {
        match &tab.status {
            TabStatus::Error(message) => {
                let reconnect_cb = callbacks.on_reconnect_tab.clone();
                let tab_id = tab.id;
                body = body.child(
                    h_flex()
                        .w_full()
                        .px(rems(0.75))
                        .py(rems(0.5))
                        .gap(rems(0.5))
                        .items_center()
                        .justify_between()
                        .bg(rgb(0xC23320))
                        .child(div().text_xs().text_color(rgb(0xFFFFFF)).child(format!(
                            "{}: {message}",
                            i18n.text("common", "status_error")
                        )))
                        .when(!tab.target.is_ephemeral(), |row| {
                            row.child(
                                Button::new("tab-reconnect-err")
                                    .label(i18n.text("common", "reconnect"))
                                    .on_click(move |_event, window, cx| {
                                        reconnect_cb(tab_id, window, cx)
                                    }),
                            )
                        }),
                );
            }
            TabStatus::Disconnected => {
                let reconnect_cb = callbacks.on_reconnect_tab.clone();
                let tab_id = tab.id;
                body = body.child(
                    h_flex()
                        .w_full()
                        .px(rems(0.75))
                        .py(rems(0.5))
                        .gap(rems(0.5))
                        .items_center()
                        .justify_between()
                        .bg(theme.muted)
                        .border_b(px(1.0))
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n.text("common", "status_disconnected").to_string()),
                        )
                        .when(!tab.target.is_ephemeral(), |row| {
                            row.child(
                                Button::new("tab-reconnect-disc")
                                    .primary()
                                    .label(i18n.text("common", "reconnect"))
                                    .on_click(move |_event, window, cx| {
                                        reconnect_cb(tab_id, window, cx)
                                    }),
                            )
                        }),
                );
            }
            TabStatus::Connected | TabStatus::Connecting => {}
        }
    }

    if let Some(tab) =
        active_terminal_id.and_then(|id| terminal_tabs.iter().find(|tab| tab.id == id))
        && tab.search_open
    {
        let match_label = if tab.search_matches.is_empty() {
            i18n.text("terminal", "no_matches").to_string()
        } else {
            let current = (tab.search_index + 1).to_string();
            let total = tab.search_matches.len().to_string();
            i18n.format(
                "terminal",
                "matches_count",
                &[("current", &current), ("total", &total)],
            )
        };
        let search_cb = callbacks.on_run_search.clone();
        let prev_cb = callbacks.on_prev_match.clone();
        let next_cb = callbacks.on_next_match.clone();
        let close_search_cb = callbacks.on_close_search.clone();
        body = body.child(
            h_flex()
                .w_full()
                .px(rems(0.75))
                .py(rems(0.5))
                .gap(rems(0.5))
                .items_center()
                .bg(theme.muted)
                .border_b(px(1.0))
                .border_color(theme.border)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(search_input)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(match_label),
                )
                .child(
                    Button::new("term-search-prev")
                        .ghost()
                        .label(i18n.text("terminal", "prev_match"))
                        .on_click(move |_event, window, cx| prev_cb(window, cx)),
                )
                .child(
                    Button::new("term-search-next")
                        .ghost()
                        .label(i18n.text("terminal", "next_match"))
                        .on_click(move |_event, window, cx| next_cb(window, cx)),
                )
                .child(
                    Button::new("term-search-run")
                        .primary()
                        .label(i18n.text("common", "search"))
                        .on_click(move |_event, window, cx| search_cb(window, cx)),
                )
                .child(
                    Button::new("term-search-close")
                        .ghost()
                        .label("×")
                        .on_click(move |_event, window, cx| close_search_cb(window, cx)),
                ),
        );
    }

    if let Some(view) = pane_content {
        body = body.child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .size_full()
                .child(view),
        );
    }

    body = body.child(transfer_drawer);

    body.into_any_element()
}

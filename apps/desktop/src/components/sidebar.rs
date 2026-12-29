//! Collapsible left navigation rail for Torii desktop views.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px, rems,
};

use crate::app::i18n::I18n;
use crate::app::state::NavSection;
use crate::app::vault_store::VaultUiStatus;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{UiPalette, accent_color};

/// Inputs required to render the collapsible left navigation rail.
pub struct SidebarProps<'a> {
    pub active: NavSection,
    pub collapsed: bool,
    pub active_tab_count: usize,
    pub i18n: &'a I18n,
    pub is_dark: bool,
    pub has_local_tab: bool,
    pub vault_status: VaultUiStatus,
    pub on_select: ValueCallback<NavSection>,
    pub on_toggle_collapse: ActionCallback,
    pub on_open_local_shell: ActionCallback,
    pub on_vault_action: ActionCallback,
}

/// Render the collapsible left navigation sidebar.
pub fn render_sidebar(props: SidebarProps<'_>, cx: &App) -> impl IntoElement + use<> {
    let SidebarProps {
        active,
        collapsed,
        active_tab_count,
        i18n,
        is_dark,
        has_local_tab,
        vault_status,
        on_select,
        on_toggle_collapse,
        on_open_local_shell,
        on_vault_action,
    } = props;
    let theme = cx.theme();
    let palette = UiPalette::resolve(is_dark);
    let accent = accent_color(is_dark);
    let width = if collapsed { px(64.0) } else { px(216.0) };

    let items = [
        (
            NavSection::Home,
            "icons/house.svg",
            "home",
            i18n.text("nav", "home"),
            None,
        ),
        (
            NavSection::Servers,
            "icons/server.svg",
            "servers",
            i18n.text("nav", "servers"),
            None,
        ),
        (
            NavSection::Identities,
            "icons/key-round.svg",
            "identities",
            i18n.text("nav", "identities"),
            None,
        ),
        (
            NavSection::Workspace,
            "icons/terminal.svg",
            "workspace",
            i18n.text("nav", "workspace"),
            (active_tab_count > 0).then_some(active_tab_count),
        ),
        (
            NavSection::PortForwards,
            "icons/arrow-left-right.svg",
            "port-forwards",
            i18n.text("nav", "port_forwards"),
            None,
        ),
        (
            NavSection::Snippets,
            "icons/scroll-text.svg",
            "snippets",
            i18n.text("nav", "snippets"),
            None,
        ),
        (
            NavSection::RemoteDesktop,
            "icons/monitor.svg",
            "remote-desktop",
            i18n.text("nav", "remote_desktop"),
            None,
        ),
        (
            NavSection::Settings,
            "icons/settings.svg",
            "settings",
            i18n.text("nav", "settings"),
            None,
        ),
    ];

    let mut nav_list = v_flex().gap(rems(0.25)).w_full();
    for (section, icon_path, id_slug, label, badge) in items {
        let is_active = section == active;
        let select_cb = on_select.clone();
        let label_text = if let Some(count) = badge {
            format!("{label} ({count})")
        } else {
            label.to_string()
        };

        let row = h_flex()
            .id(gpui_kit::ElementId::Name(
                format!("nav-item-{id_slug}").into(),
            ))
            .w_full()
            .h(px(36.0))
            .px(rems(0.5))
            .gap(rems(0.5))
            .items_center()
            .when(collapsed, |el| el.justify_center())
            .rounded(px(6.0))
            .cursor_pointer()
            .when(is_active, |el| {
                el.bg(theme.accent).border_l(px(2.0)).border_color(accent)
            })
            .on_click(move |_event, window, cx| {
                select_cb(section, window, cx);
            })
            .child(
                Icon::empty()
                    .path(icon_path)
                    .size(px(16.0))
                    .text_color(if is_active {
                        accent
                    } else {
                        theme.muted_foreground
                    }),
            )
            .when(!collapsed, |el| {
                el.child(
                    div()
                        .text_sm()
                        .font_weight(if is_active {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(if is_active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(label_text),
                )
            });

        nav_list = nav_list.child(row);
    }

    let toggle_cb = on_toggle_collapse;
    v_flex()
        .w(width)
        .h_full()
        .flex_none()
        .p(rems(0.75))
        .gap(rems(1.0))
        .bg(theme.sidebar)
        .border_r(px(1.0))
        .border_color(theme.border)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .items_center()
                        .child(
                            v_flex()
                                .w(px(20.0))
                                .h(px(20.0))
                                .items_center()
                                .justify_between()
                                .child(div().w(px(20.0)).h(px(3.5)).rounded(px(1.0)).bg(accent))
                                .child(div().w(px(15.0)).h(px(2.5)).rounded(px(1.0)).bg(accent))
                                .child(
                                    h_flex()
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .justify_between()
                                        .child(
                                            div()
                                                .w(px(3.0))
                                                .h(px(12.0))
                                                .rounded(px(1.0))
                                                .bg(accent),
                                        )
                                        .child(
                                            div()
                                                .w(px(3.0))
                                                .h(px(12.0))
                                                .rounded(px(1.0))
                                                .bg(accent),
                                        ),
                                ),
                        )
                        .when(!collapsed, |el| {
                            el.child(
                                div()
                                    .text_base()
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .child(i18n.text("app", "name").to_string()),
                            )
                        }),
                )
                .child(
                    Button::new("toggle-sidebar")
                        .ghost()
                        .label(if collapsed { "»" } else { "«" })
                        .on_click(move |_event, window, cx| toggle_cb(window, cx)),
                ),
        )
        .child(nav_list)
        .child(
            h_flex()
                .id("open-local-shell")
                .w_full()
                .h(px(36.0))
                .px(rems(0.5))
                .gap(rems(0.5))
                .items_center()
                .when(collapsed, |el| el.justify_center())
                .rounded(px(6.0))
                .cursor_pointer()
                .overflow_hidden()
                .bg(theme.muted)
                .border(px(1.0))
                .border_color(theme.border)
                .on_click(move |_event, window, cx| on_open_local_shell(window, cx))
                .child(
                    Icon::empty()
                        .path("icons/square-terminal.svg")
                        .size(px(16.0))
                        .text_color(theme.foreground),
                )
                .when(has_local_tab, |row| {
                    row.child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .flex_none()
                            .rounded(px(4.0))
                            .bg(palette.success),
                    )
                })
                .when(!collapsed, |row| {
                    row.child(
                        div()
                            .text_sm()
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .child(i18n.text("local", "open_shell").to_string()),
                    )
                }),
        )
        .when(
            matches!(
                vault_status,
                VaultUiStatus::Locked | VaultUiStatus::Unlocked
            ),
            |sidebar| {
                let is_unlocked = vault_status == VaultUiStatus::Unlocked;
                let vault_icon = if is_unlocked {
                    "icons/lock-open.svg"
                } else {
                    "icons/lock.svg"
                };
                let vault_label = if is_unlocked {
                    i18n.text("vault", "unlocked_indicator")
                } else {
                    i18n.text("vault", "lock_indicator")
                };
                let vault_color = if is_unlocked {
                    palette.success
                } else {
                    palette.warning
                };
                sidebar.child(
                    h_flex()
                        .id("sidebar-vault-status")
                        .w_full()
                        .h(px(34.0))
                        .px(rems(0.5))
                        .gap(rems(0.5))
                        .items_center()
                        .when(collapsed, |el| el.justify_center())
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .overflow_hidden()
                        .bg(theme.muted)
                        .border(px(1.0))
                        .border_color(theme.border)
                        .on_click(move |_event, window, cx| on_vault_action(window, cx))
                        .child(
                            Icon::empty()
                                .path(vault_icon)
                                .size(px(15.0))
                                .text_color(vault_color),
                        )
                        .when(!collapsed, |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(vault_color)
                                    .overflow_hidden()
                                    .child(vault_label.to_string()),
                            )
                        }),
                )
            },
        )
}

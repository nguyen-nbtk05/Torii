//! Collapsible left navigation rail for Torii desktop views.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px, rems,
};

use crate::app::i18n::I18n;
use crate::app::state::NavSection;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::accent_color;

/// Inputs required to render the collapsible left navigation rail.
pub struct SidebarProps<'a> {
    pub active: NavSection,
    pub collapsed: bool,
    pub active_tab_count: usize,
    pub i18n: &'a I18n,
    pub is_dark: bool,
    pub on_select: ValueCallback<NavSection>,
    pub on_toggle_collapse: ActionCallback,
}

/// Render the collapsible left navigation sidebar.
pub fn render_sidebar(props: SidebarProps<'_>, cx: &App) -> impl IntoElement {
    let SidebarProps {
        active,
        collapsed,
        active_tab_count,
        i18n,
        is_dark,
        on_select,
        on_toggle_collapse,
    } = props;
    let theme = cx.theme();
    let accent = accent_color(is_dark);
    let width = if collapsed { px(64.0) } else { px(216.0) };

    let items = [
        (NavSection::Home, "H", i18n.text("nav", "home"), None),
        (NavSection::Servers, "S", i18n.text("nav", "servers"), None),
        (
            NavSection::Identities,
            "K",
            i18n.text("nav", "identities"),
            None,
        ),
        (
            NavSection::Workspace,
            "T",
            i18n.text("nav", "workspace"),
            (active_tab_count > 0).then_some(active_tab_count),
        ),
        (
            NavSection::Settings,
            "G",
            i18n.text("nav", "settings"),
            None,
        ),
    ];

    let mut nav_list = v_flex().gap(rems(0.25)).w_full();
    for (section, glyph, label, badge) in items {
        let is_active = section == active;
        let select_cb = on_select.clone();
        let label_text = if collapsed {
            glyph.to_string()
        } else if let Some(count) = badge {
            format!("{label} ({count})")
        } else {
            label.to_string()
        };

        let row = h_flex()
            .id(gpui_kit::ElementId::Name(
                format!("nav-item-{glyph}").into(),
            ))
            .w_full()
            .h(px(36.0))
            .px(rems(0.5))
            .gap(rems(0.5))
            .items_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .when(is_active, |el| {
                el.bg(theme.accent).border_l(px(2.0)).border_color(accent)
            })
            .on_click(move |_event, window, cx| {
                select_cb(section, window, cx);
            })
            .child(
                div()
                    .w(px(20.0))
                    .flex_none()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(if is_active {
                        accent
                    } else {
                        theme.muted_foreground
                    })
                    .child(glyph),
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
                        .child(div().w(px(10.0)).h(px(20.0)).rounded(px(2.0)).bg(accent))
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
}

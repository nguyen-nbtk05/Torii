//! Curated Lucide icon helpers, Torii brand SVG asset source, floating pill primitives,
//! and reusable modal shells aligned with `DESIGN.md`.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, IconName, icon_assets};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnimationExt, AnyElement, AssetSource, Hsla, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Result as GpuiResult, SharedString, StatefulInteractiveElement, Styled, div, px,
    relative, svg,
};

use crate::app::state::{StatusToast, ToastTone};
use crate::components::ActionCallback;
use crate::theme::motion::{modal_reveal_animation, toast_rise_animation};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_BODY_PX, FONT_HELP_PX, FONT_TITLE_PX, RADIUS_CARD, RADIUS_LG,
    RADIUS_PILL, SPACE_LG, SPACE_MD, SPACE_SM, UiPalette,
};

/// Asset path registered for Torii's geometric gate SVG mark.
pub const TORII_LOGO_ASSET_PATH: &str = "torii/logo-mark.svg";
const TORII_LOGO_SVG_BYTES: &[u8] = include_bytes!("../../../../assets/icons/logo-mark.svg");

icon_assets!(
    ToriiLucideIcons,
    [
        Activity,
        ArrowLeftRight,
        ArrowRight,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        CircleQuestionMark,
        ClipboardPaste,
        Cloud,
        CodeXml,
        Copy,
        Cpu,
        Download,
        Ellipsis,
        ExternalLink,
        Eye,
        EyeOff,
        File,
        FileCode,
        Folder,
        FolderPlus,
        Gauge,
        Globe,
        HardDrive,
        House,
        Info,
        KeyRound,
        Keyboard,
        Laptop,
        LayoutGrid,
        LayoutList,
        Link,
        Lock,
        LockOpen,
        Maximize,
        Minimize,
        Monitor,
        Palette,
        PanelLeft,
        Pencil,
        Play,
        Plus,
        Redo,
        RefreshCw,
        RotateCcw,
        Search,
        Server,
        Settings,
        Shield,
        SlidersHorizontal,
        Split,
        SquareTerminal,
        Terminal,
        Trash,
        Type,
        Undo,
        Upload,
        UserRoundKey,
        Volume,
        VolumeX,
        X,
    ]
);

/// Combined desktop asset source serving curated Lucide SVGs, Torii's gate mark, and `gpui-kit`
/// default component icons without embedding the full 1,830-icon catalog.
pub struct ToriiAssets;

impl AssetSource for ToriiAssets {
    fn load(&self, path: &str) -> GpuiResult<Option<Cow<'static, [u8]>>> {
        if path == TORII_LOGO_ASSET_PATH {
            return Ok(Some(Cow::Borrowed(TORII_LOGO_SVG_BYTES)));
        }
        if let Some(bytes) = ToriiLucideIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> GpuiResult<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(ToriiLucideIcons.list(path)?);
        if TORII_LOGO_ASSET_PATH.starts_with(path) {
            paths.push(TORII_LOGO_ASSET_PATH.into());
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Render a crisp Lucide icon sized in logical pixels with an explicit semantic color.
pub fn ui_icon(name: IconName, size_px: f32, color: Hsla) -> AnyElement {
    Icon::new(name)
        .size(px(size_px))
        .text_color(color)
        .into_any_element()
}

/// Construct a `gpui-kit` `Button` with a pointing-hand hover cursor enabled by default.
///
/// Upstream `gpui-component` applies `cursor_default()` to non-link buttons; Torii constructs
/// buttons through this helper so interactive controls consistently display a pointer cursor.
pub fn ui_button(id: impl Into<gpui_kit::ElementId>) -> Button {
    Button::new(id).cursor_pointer()
}

/// Construct a `gpui-kit` `Button` whose hover cursor tracks its enabled state: pointing hand
/// when clickable and not-allowed when disabled.
pub fn ui_button_enabled(id: impl Into<gpui_kit::ElementId>, enabled: bool) -> Button {
    let button = Button::new(id).disabled(!enabled);
    if enabled {
        button.cursor_pointer()
    } else {
        button.cursor_not_allowed()
    }
}

/// Render Torii's native SVG gate emblem tinted cleanly to `color`.
pub fn torii_svg_mark(size_px: f32, color: Hsla) -> AnyElement {
    svg()
        .path(TORII_LOGO_ASSET_PATH)
        .size(px(size_px))
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// Render a floating primary Indigo pill CTA button (`+ New Server`, `+ Add Snippet`, ...).
pub fn primary_pill_button(
    id: impl Into<gpui_kit::ElementId>,
    icon: IconName,
    label: String,
    palette: UiPalette,
    on_click: ActionCallback,
) -> AnyElement {
    h_flex()
        .id(id)
        .h(px(FLOATING_PILL_HEIGHT_PX))
        .px(px(14.0))
        .gap(px(6.0))
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.accent)
        .shadow(palette.pill_shadow())
        .cursor_pointer()
        .hover(move |s| s.bg(palette.accent_hover))
        .on_click(move |_ev, window, cx| on_click(window, cx))
        .child(ui_icon(icon, 14.0, palette.on_accent))
        .child(
            div()
                .text_size(px(FONT_BODY_PX - 0.5))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.on_accent)
                .line_height(relative(1.3))
                .whitespace_nowrap()
                .child(label),
        )
        .into_any_element()
}

/// Render a compact floating status toast card (green/amber/red/vermilion) that
/// glides upward without shifting page layout and supports immediate manual dismissal.
pub fn render_status_toast(
    toast: &StatusToast,
    palette: UiPalette,
    on_dismiss: ActionCallback,
) -> AnyElement {
    let (accent, badge_bg) = match toast.tone {
        ToastTone::Success => (palette.success, palette.success_halo),
        ToastTone::Warning => (palette.warning, palette.warning.opacity(0.16)),
        ToastTone::Error => (palette.danger, palette.danger.opacity(0.15)),
        ToastTone::Info => (palette.accent, palette.accent_fill),
    };
    let badge_icon: AnyElement = match toast.tone {
        ToastTone::Success => ui_icon(IconName::Check, 12.0, accent),
        ToastTone::Warning => div()
            .text_size(px(12.0))
            .font_weight(gpui_kit::FontWeight::BOLD)
            .text_color(accent)
            .line_height(relative(1.0))
            .child("!")
            .into_any_element(),
        ToastTone::Error => ui_icon(IconName::X, 12.0, accent),
        ToastTone::Info => ui_icon(IconName::Info, 12.0, accent),
    };

    h_flex()
        .id(gpui_kit::ElementId::Name(
            format!("status-toast-{}", toast.id).into(),
        ))
        .max_w(px(420.0))
        .min_w(px(180.0))
        .px(px(12.0))
        .py(px(9.0))
        .gap(px(10.0))
        .items_center()
        .rounded(px(RADIUS_LG))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(accent.opacity(0.45))
        .shadow(palette.pill_shadow())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .w(px(20.0))
                .h(px(20.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_PILL))
                .bg(badge_bg)
                .child(badge_icon),
        )
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_size(px(FONT_HELP_PX + 1.0))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_primary)
                .child(toast.message.clone()),
        )
        .child(
            div()
                .id("dismiss-status-toast")
                .w(px(20.0))
                .h(px(20.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_PILL))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_ev, window, cx| on_dismiss(window, cx))
                .child(ui_icon(IconName::X, 11.0, palette.ink_tertiary)),
        )
        .with_animation(
            gpui_kit::ElementId::Name(format!("status-toast-anim-{}", toast.id).into()),
            toast_rise_animation(),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
}

/// Anchor floating bottom-right chrome (privacy redaction pill + status toast) in a single
/// right-aligned vertical stack that never shifts page layout or hides behind modal scrims.
pub fn render_floating_overlay_stack(
    redaction_pill: Option<AnyElement>,
    status_toast: Option<AnyElement>,
) -> Option<AnyElement> {
    if redaction_pill.is_none() && status_toast.is_none() {
        return None;
    }
    let mut stack = v_flex()
        .absolute()
        .bottom(px(16.0))
        .right(px(20.0))
        .items_end()
        .gap(px(8.0));
    if let Some(pill) = redaction_pill {
        stack = stack.child(
            div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(pill),
        );
    }
    if let Some(toast) = status_toast {
        stack = stack.child(toast);
    }
    Some(stack.into_any_element())
}

/// Render a centered floating CRUD modal dialog with scrim backdrop, `×` dismiss header,
/// scrollable padded body, and optional pinned footer outside the scroll viewport.
pub fn render_modal_overlay(
    id_prefix: &str,
    title: String,
    max_width_px: f32,
    body: AnyElement,
    footer: Option<AnyElement>,
    palette: UiPalette,
    on_close: ActionCallback,
) -> AnyElement {
    let backdrop_close = on_close.clone();
    let header_close = on_close;
    let mut panel = v_flex()
        .id(gpui_kit::ElementId::Name(
            format!("{id_prefix}-panel").into(),
        ))
        .w_full()
        .max_w(px(max_width_px))
        .max_h(px(580.0))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.modal_shadow())
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .h(px(48.0))
                .flex_none()
                .px(px(SPACE_LG))
                .items_center()
                .justify_between()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .text_size(px(FONT_TITLE_PX + 2.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.ink_primary)
                        .child(title),
                )
                .child(
                    div()
                        .id(gpui_kit::ElementId::Name(
                            format!("{id_prefix}-close").into(),
                        ))
                        .w(px(28.0))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.row_hover))
                        .on_click(move |_, window, cx| header_close(window, cx))
                        .child(ui_icon(IconName::X, 15.0, palette.ink_secondary)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .overflow_hidden()
                .child(
                    v_flex()
                        .size_full()
                        .overflow_y_scrollbar()
                        .id(gpui_kit::ElementId::Name(
                            format!("{id_prefix}-scroll").into(),
                        ))
                        .p(px(SPACE_LG))
                        .gap(px(SPACE_MD))
                        .child(body),
                ),
        );

    if let Some(footer_content) = footer {
        panel = panel.child(
            h_flex()
                .w_full()
                .flex_none()
                .px(px(SPACE_LG))
                .py(px(SPACE_MD))
                .gap(px(SPACE_SM))
                .items_center()
                .justify_end()
                .border_t(px(1.0))
                .border_color(palette.hairline)
                .child(footer_content),
        );
    }

    let panel = panel.relative().with_animation(
        gpui_kit::ElementId::Name(format!("{id_prefix}-panel-reveal").into()),
        modal_reveal_animation(),
        |el, delta| el.opacity(delta),
    );

    let scrim = div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .bg(palette.modal_scrim)
        .with_animation(
            gpui_kit::ElementId::Name(format!("{id_prefix}-scrim-reveal").into()),
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    // Keep the outer overlay container at opacity 1.0 with `scrim` and `panel` as siblings so
    // modal text never suffers nested `p²` alpha attenuation or layout-thrashing margin shifts.
    // `.occlude()` prevents mouse clicks from hitting underlying Terminal/RDP panes behind the modal.
    div()
        .id(gpui_kit::ElementId::Name(
            format!("{id_prefix}-scrim").into(),
        ))
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            backdrop_close(window, cx);
        })
        .child(scrim)
        .child(panel)
        .into_any_element()
}

/// Render an inset `1px` horizontal divider (`mx=16px`) inside elevated paper cards.
pub fn inset_hairline(palette: UiPalette) -> AnyElement {
    div()
        .w_full()
        .px(px(SPACE_LG))
        .child(div().w_full().h(px(1.0)).bg(palette.hairline))
        .into_any_element()
}

/// Render a reusable subtle pill tag or badge (`h=22px`, `px=8px`).
pub fn soft_badge(label: String, text_color: Hsla, bg: Hsla) -> AnyElement {
    div()
        .h(px(22.0))
        .px(px(SPACE_SM))
        .flex()
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(bg)
        .text_size(px(FONT_BODY_PX - 1.5))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(text_color)
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect_rs_files(&path, out);
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(path);
                }
            }
        }
    }

    #[test]
    fn all_desktop_buttons_use_pointer_cursor_helpers() {
        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let ui_file = src_root.join("components").join("ui.rs");
        let mut files = Vec::new();
        collect_rs_files(&src_root, &mut files);
        let mut violations = Vec::new();
        for file in files {
            if file == ui_file {
                continue;
            }
            let content = fs::read_to_string(&file).unwrap_or_default();
            for (idx, line) in content.lines().enumerate() {
                if line.contains("Button::new(") {
                    violations.push(format!("{}:{}", file.display(), idx + 1));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "use components::ui::ui_button or ui_button_enabled instead of raw Button::new so buttons always get pointer cursors: {violations:?}"
        );
    }
}

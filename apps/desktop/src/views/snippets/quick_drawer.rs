//! Termius-inspired right-side Quick Snippets drawer docked inside live Terminal workspaces.
//!
//! Allows searching saved snippets, one-click injection into the active terminal (with inline
//! `{{placeholder}}` filling and paste-protection enforcement), and quick inline creation synced
//! directly to `SqliteSnippetRepository`.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use domain::DomainResult;
use domain::model::{Snippet, SnippetId};
use domain::traits::SnippetRepository;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window,
    div, px, relative,
};
use ssh::snippet::render_template;
use tokio::sync::mpsc;

use crate::app::i18n::I18n;
use crate::app::state::ToastTone;
use crate::app::{AppServices, UiEvent};
use crate::components::ActionCallback;
use crate::components::ui::{ui_button, ui_button_enabled, ui_icon};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX,
    FONT_TITLE_PX, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM, SPACE_MD, SPACE_SM, SPACE_XS,
    UiPalette,
};

/// Width of the docked right-side Quick Snippets drawer in logical pixels.
pub const QUICK_SNIPPETS_DRAWER_WIDTH_PX: f32 = 296.0;

enum DrawerEvent {
    Saved {
        generation: u64,
        result: DomainResult<()>,
    },
}

fn should_clear_draft_after_save(current_generation: u64, completed_generation: u64) -> bool {
    current_generation == completed_generation
}

enum DrawerMode {
    Browse,
    Create,
    FillVariables {
        snippet: Snippet,
        inputs: Vec<(String, Entity<InputState>)>,
        _subs: Vec<Subscription>,
    },
}

/// Derive a valid non-empty snippet title when the user leaves the optional name blank,
/// taking the first non-empty command line (trimmed and bounded at 48 characters).
pub fn derive_snippet_name(raw_name: &str, command: &str) -> String {
    let trimmed = raw_name.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    let first_line = command
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut out = String::new();
    for (idx, ch) in first_line.chars().enumerate() {
        if idx >= 48 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Filter snippets case-insensitively across name, description, command, and tags.
pub fn filter_quick_snippets<'a>(snippets: &'a [Snippet], query: &str) -> Vec<&'a Snippet> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return snippets.iter().collect();
    }
    snippets
        .iter()
        .filter(|snippet| {
            snippet.name.to_lowercase().contains(&needle)
                || snippet.description.to_lowercase().contains(&needle)
                || snippet.command.to_lowercase().contains(&needle)
                || snippet
                    .tags
                    .iter()
                    .any(|tag| tag.to_lowercase().contains(&needle))
        })
        .collect()
}

/// Split a comma-separated tag draft into trimmed, non-empty, deduplicated tags.
pub fn parse_quick_snippet_tags(raw: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for piece in raw.split(',') {
        let trimmed = piece.trim();
        if !trimmed.is_empty() && !tags.iter().any(|existing: &String| existing == trimmed) {
            tags.push(trimmed.to_owned());
        }
    }
    tags
}

/// Docked right-side Quick Snippets drawer for live Terminal workspaces.
pub struct QuickSnippetsDrawer {
    services: AppServices,
    i18n: I18n,
    snippets: Vec<Snippet>,
    search: Entity<InputState>,
    create_name: Entity<InputState>,
    create_command: Entity<TextareaState>,
    create_tags: Entity<InputState>,
    mode: DrawerMode,
    draft_generation: u64,
    saving_generation: Option<u64>,
    on_close: ActionCallback,
    on_open_manager: ActionCallback,
    events: mpsc::UnboundedSender<DrawerEvent>,
    _subs: Vec<Subscription>,
}

impl QuickSnippetsDrawer {
    /// Construct a new in-terminal Quick Snippets drawer.
    pub fn new(
        services: AppServices,
        i18n: I18n,
        on_close: ActionCallback,
        on_open_manager: ActionCallback,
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

        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(
                i18n.text("snippets", "drawer_search_placeholder")
                    .to_string(),
            )
        });
        let create_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("snippets", "name_optional").to_string())
        });
        let create_command = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 10)
                .placeholder(i18n.text("snippets", "command").to_string())
        });
        let create_tags = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n.text("snippets", "tags").to_string())
        });

        let search_sub = cx.subscribe(&search, |_view, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });

        Self {
            services,
            i18n,
            snippets: Vec::new(),
            search,
            create_name,
            create_command,
            create_tags,
            mode: DrawerMode::Browse,
            draft_generation: 0,
            saving_generation: None,
            on_close,
            on_open_manager,
            events,
            _subs: vec![search_sub],
        }
    }

    /// Replace the cached snippets snapshot from `ToriiApp`.
    pub fn set_snippets(&mut self, mut snippets: Vec<Snippet>, cx: &mut Context<Self>) {
        snippets.sort_by_key(|snippet| snippet.name.to_lowercase());
        self.snippets = snippets;
        cx.notify();
    }

    /// Refresh localized labels and placeholders after an interface locale switch.
    pub fn set_locale(&mut self, i18n: &I18n, window: &mut Window, cx: &mut Context<Self>) {
        self.i18n = i18n.clone();
        self.search.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("snippets", "drawer_search_placeholder")
                    .to_string(),
                window,
                input_cx,
            );
        });
        self.create_name.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("snippets", "name_optional").to_string(),
                window,
                input_cx,
            );
        });
        self.create_command.update(cx, |input, input_cx| {
            input.set_placeholder(
                i18n.text("snippets", "command").to_string(),
                window,
                input_cx,
            );
        });
        self.create_tags.update(cx, |input, input_cx| {
            input.set_placeholder(i18n.text("snippets", "tags").to_string(), window, input_cx);
        });
        cx.notify();
    }

    /// Focus the drawer's search bar when toggled open.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.mode, DrawerMode::Browse) {
            self.search
                .update(cx, |input, input_cx| input.focus(window, input_cx));
        }
    }

    fn emit_toast(&self, tone: ToastTone, message: String) {
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast { tone, message })
            .is_err()
        {
            tracing::debug!("UI channel closed before quick snippet toast arrived");
        }
    }

    fn handle_event(&mut self, event: DrawerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DrawerEvent::Saved {
                generation,
                result: Ok(()),
            } => {
                if self.saving_generation == Some(generation) {
                    self.saving_generation = None;
                }
                if should_clear_draft_after_save(self.draft_generation, generation) {
                    self.create_name
                        .update(cx, |input, input_cx| input.set_value("", window, input_cx));
                    self.create_command
                        .update(cx, |input, input_cx| input.set_value("", window, input_cx));
                    self.create_tags
                        .update(cx, |input, input_cx| input.set_value("", window, input_cx));
                    self.mode = DrawerMode::Browse;
                }
                if self.services.ui_tx.send(UiEvent::SnippetsChanged).is_err() {
                    tracing::debug!("UI channel closed before snippets reload event");
                }
                self.emit_toast(
                    ToastTone::Success,
                    self.i18n.text("snippets", "saved_toast").to_string(),
                );
            }
            DrawerEvent::Saved {
                generation,
                result: Err(err),
            } => {
                if self.saving_generation == Some(generation) {
                    self.saving_generation = None;
                }
                self.emit_toast(ToastTone::Error, err.to_string());
            }
        }
        cx.notify();
    }

    fn is_current_draft_saving(&self) -> bool {
        self.saving_generation == Some(self.draft_generation)
    }

    fn enter_create_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft_generation = self.draft_generation.saturating_add(1);
        self.create_name
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.create_command
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.create_tags
            .update(cx, |input, input_cx| input.set_value("", window, input_cx));
        self.mode = DrawerMode::Create;
        self.create_command
            .update(cx, |input, input_cx| input.focus(window, input_cx));
        cx.notify();
    }

    fn save_new_snippet(&mut self, cx: &mut Context<Self>) {
        if self.is_current_draft_saving() {
            return;
        }
        let raw_name = self.create_name.read(cx).value().to_string();
        let command = self.create_command.read(cx).value().to_string();
        if command.trim().is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("snippets", "command_required").to_string(),
            );
            cx.notify();
            return;
        }
        let name = derive_snippet_name(&raw_name, &command);
        let tags = parse_quick_snippet_tags(self.create_tags.read(cx).value().as_ref());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        let snippet = Snippet {
            id: SnippetId::generate(),
            folder_id: None,
            name,
            description: String::new(),
            command,
            tags,
            created_at_ms: now,
            updated_at_ms: now,
        };
        if let Err(err) = snippet.validate() {
            self.emit_toast(ToastTone::Error, err.to_string());
            cx.notify();
            return;
        }
        let generation = self.draft_generation;
        self.saving_generation = Some(generation);
        let repo = self.services.snippets.clone();
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let result = repo.save(&snippet).await;
            if events
                .send(DrawerEvent::Saved { generation, result })
                .is_err()
            {
                tracing::debug!("quick snippets drawer closed before save finished");
            }
        });
        cx.notify();
    }

    fn trigger_snippet(&mut self, snippet: Snippet, window: &mut Window, cx: &mut Context<Self>) {
        let placeholders = match domain::model::snippet::extract_placeholders(&snippet.command) {
            Ok(list) => list,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
        if placeholders.is_empty() {
            self.send_to_terminal(snippet.command);
            return;
        }

        let mut inputs = Vec::with_capacity(placeholders.len());
        let mut subs = Vec::with_capacity(placeholders.len());
        for name in &placeholders {
            let placeholder =
                self.i18n
                    .format("snippets", "variable_placeholder", &[("name", name)]);
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            subs.push(
                cx.subscribe_in(
                    &entity,
                    window,
                    |view, _input, event, _window, cx| match event {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter { .. } => view.submit_fill_variables(cx),
                        _ => {}
                    },
                ),
            );
            inputs.push((name.clone(), entity));
        }
        if let Some((_, first)) = inputs.first() {
            first.update(cx, |input, input_cx| input.focus(window, input_cx));
        }
        self.mode = DrawerMode::FillVariables {
            snippet,
            inputs,
            _subs: subs,
        };
        cx.notify();
    }

    fn submit_fill_variables(&mut self, cx: &mut Context<Self>) {
        let DrawerMode::FillVariables {
            snippet, inputs, ..
        } = &self.mode
        else {
            return;
        };
        let values: HashMap<String, String> = inputs
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
            .collect();
        match render_template(&snippet.command, &values) {
            Ok(rendered) => {
                self.mode = DrawerMode::Browse;
                self.send_to_terminal(rendered);
                cx.notify();
            }
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
            }
        }
    }

    fn send_to_terminal(&self, command: String) {
        if self
            .services
            .ui_tx
            .send(UiEvent::SendSnippetToTerminal(command))
            .is_err()
        {
            tracing::debug!("UI channel closed before sending quick snippet to terminal");
        }
    }

    fn render_browse(&self, palette: UiPalette, cx: &mut Context<Self>) -> AnyElement {
        let query = self.search.read(cx).value().to_string();
        let filtered = filter_quick_snippets(&self.snippets, &query);
        let close_cb = self.on_close.clone();
        let manager_cb = self.on_open_manager.clone();

        let header = h_flex()
            .w_full()
            .h(px(42.0))
            .flex_none()
            .px(px(SPACE_SM + 2.0))
            .gap(px(6.0))
            .items_center()
            .justify_between()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .gap(px(6.0))
                    .items_center()
                    .child(ui_icon(IconName::CodeXml, 14.0, palette.accent))
                    .child(
                        div()
                            .text_size(px(FONT_TITLE_PX))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("snippets", "title").to_string()),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(4.0))
                    .items_center()
                    .child(
                        h_flex()
                            .id("quick-snippets-new-btn")
                            .h(px(26.0))
                            .px(px(8.0))
                            .gap(px(4.0))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.accent)
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.accent_hover))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.enter_create_mode(window, cx);
                            }))
                            .child(ui_icon(IconName::Plus, 12.0, palette.on_accent))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(palette.on_accent)
                                    .child(self.i18n.text("snippets", "drawer_new").to_string()),
                            ),
                    )
                    .child(drawer_icon_btn(
                        "quick-snippets-open-manager",
                        IconName::ExternalLink,
                        palette,
                        move |_, window, cx| manager_cb(window, cx),
                    ))
                    .child(drawer_icon_btn(
                        "quick-snippets-close",
                        IconName::X,
                        palette,
                        move |_, window, cx| close_cb(window, cx),
                    )),
            );

        let search_bar = h_flex()
            .w_full()
            .flex_none()
            .px(px(SPACE_SM + 2.0))
            .py(px(SPACE_SM))
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .w_full()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(9.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.control_fill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(ui_icon(IconName::Search, 13.0, palette.ink_tertiary))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .min_w(px(0.0))
                            .child(Input::new(&self.search).appearance(false)),
                    ),
            );

        let list_body: AnyElement = if self.snippets.is_empty() {
            v_flex()
                .w_full()
                .flex_grow(1.0)
                .px(px(SPACE_MD))
                .py(px(36.0))
                .gap(px(10.0))
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(40.0))
                        .h(px(40.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_LG))
                        .bg(palette.control_fill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .child(ui_icon(IconName::CodeXml, 18.0, palette.ink_secondary)),
                )
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.ink_primary)
                        .text_center()
                        .child(self.i18n.text("snippets", "drawer_empty_title").to_string()),
                )
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .text_center()
                        .child(self.i18n.text("snippets", "drawer_empty_hint").to_string()),
                )
                .child(
                    ui_button("quick-snippets-empty-add")
                        .primary()
                        .label(self.i18n.text("snippets", "add_snippet"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.enter_create_mode(window, cx);
                        })),
                )
                .into_any_element()
        } else if filtered.is_empty() {
            div()
                .w_full()
                .p(px(SPACE_MD))
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .text_center()
                .child(self.i18n.text("snippets", "drawer_no_matches").to_string())
                .into_any_element()
        } else {
            let mut list = v_flex()
                .w_full()
                .min_w(px(0.0))
                .p(px(SPACE_SM))
                .gap(px(6.0));
            for snippet in filtered {
                let snippet_click = snippet.clone();
                let preview_line = snippet
                    .command
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or(snippet.command.as_str())
                    .trim()
                    .to_owned();
                let multiline = snippet.command.lines().count() > 1;
                let has_vars = snippet.command.contains("{{");

                list = list.child(
                    v_flex()
                        .id(ElementId::Name(
                            format!("quick-snippet-item-{}", snippet.id).into(),
                        ))
                        .w_full()
                        .min_w(px(0.0))
                        .p(px(9.0))
                        .gap(px(4.0))
                        .rounded(px(RADIUS_MD))
                        .bg(palette.surface_elevated)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .cursor_pointer()
                        .hover(move |s| {
                            s.border_color(palette.accent.opacity(0.55))
                                .bg(palette.row_hover)
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.trigger_snippet(snippet_click.clone(), window, cx);
                        }))
                        .child(
                            h_flex()
                                .w_full()
                                .min_w(px(0.0))
                                .gap(px(6.0))
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex_grow(1.0)
                                        .flex_shrink(1.0)
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_size(px(FONT_BODY_PX - 0.5))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(palette.ink_primary)
                                        .child(snippet.name.clone()),
                                )
                                .child(
                                    h_flex()
                                        .flex_none()
                                        .gap(px(4.0))
                                        .items_center()
                                        .when(has_vars, |row| {
                                            row.child(
                                                div()
                                                    .px(px(4.0))
                                                    .py(px(1.0))
                                                    .rounded(px(RADIUS_SM))
                                                    .bg(palette.accent_fill)
                                                    .font_family("JetBrains Mono")
                                                    .text_size(px(FONT_AXIS_PX))
                                                    .text_color(palette.accent)
                                                    .child("{{}}"),
                                            )
                                        })
                                        .child(ui_icon(IconName::Play, 12.0, palette.accent)),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX - 1.5))
                                .text_color(palette.ink_secondary)
                                .child(if multiline {
                                    format!("{preview_line} …")
                                } else {
                                    preview_line
                                }),
                        ),
                );
            }
            list.into_any_element()
        };

        v_flex()
            .size_full()
            .min_w(px(0.0))
            .child(header)
            .child(search_bar)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_h(px(0.0))
                    .child(list_body)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }

    fn render_create(&self, palette: UiPalette, cx: &mut Context<Self>) -> AnyElement {
        let header = h_flex()
            .w_full()
            .h(px(42.0))
            .flex_none()
            .px(px(SPACE_SM + 2.0))
            .gap(px(6.0))
            .items_center()
            .justify_between()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .gap(px(4.0))
                    .items_center()
                    .child(drawer_icon_btn(
                        "quick-snippets-create-back",
                        IconName::ChevronLeft,
                        palette,
                        cx.listener(|view, _, _, cx| {
                            view.draft_generation = view.draft_generation.saturating_add(1);
                            view.mode = DrawerMode::Browse;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .text_size(px(FONT_TITLE_PX))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("snippets", "add_snippet").to_string()),
                    ),
            )
            .child(
                ui_button_enabled(
                    "quick-snippets-create-save",
                    !self.is_current_draft_saving(),
                )
                .primary()
                .label(self.i18n.text("common", "save"))
                .on_click(cx.listener(|view, _, _, cx| view.save_new_snippet(cx))),
            );

        let form = v_flex()
            .w_full()
            .p(px(SPACE_SM + 2.0))
            .gap(px(SPACE_MD))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(SPACE_XS))
                    .child(field_label(self.i18n.text("snippets", "name"), palette))
                    .child(Input::new(&self.create_name)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(SPACE_XS))
                    .child(field_label_required(
                        self.i18n.text("snippets", "command"),
                        palette,
                    ))
                    .child(
                        div()
                            .w_full()
                            .font_family("JetBrains Mono")
                            .child(Textarea::new(&self.create_command)),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(SPACE_XS))
                    .child(field_label(self.i18n.text("snippets", "tags"), palette))
                    .child(Input::new(&self.create_tags)),
            );

        v_flex()
            .size_full()
            .min_w(px(0.0))
            .child(header)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_h(px(0.0))
                    .child(form)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }

    fn render_fill_variables(
        &self,
        snippet: &Snippet,
        inputs: &[(String, Entity<InputState>)],
        palette: UiPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let values: HashMap<String, String> = inputs
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
            .collect();
        let preview =
            render_template(&snippet.command, &values).unwrap_or_else(|_| snippet.command.clone());

        let header = h_flex()
            .w_full()
            .h(px(42.0))
            .flex_none()
            .px(px(SPACE_SM + 2.0))
            .gap(px(6.0))
            .items_center()
            .justify_between()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .gap(px(4.0))
                    .items_center()
                    .overflow_hidden()
                    .child(drawer_icon_btn(
                        "quick-snippets-vars-back",
                        IconName::ChevronLeft,
                        palette,
                        cx.listener(|view, _, _, cx| {
                            view.mode = DrawerMode::Browse;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(px(FONT_TITLE_PX))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .child(snippet.name.clone()),
                    ),
            )
            .child(
                ui_button("quick-snippets-vars-send")
                    .primary()
                    .label(self.i18n.text("snippets", "execute"))
                    .on_click(cx.listener(|view, _, _, cx| view.submit_fill_variables(cx))),
            );

        let mut body = v_flex().w_full().p(px(SPACE_SM + 2.0)).gap(px(SPACE_MD));

        for (name, input) in inputs {
            body = body.child(
                v_flex()
                    .w_full()
                    .gap(px(SPACE_XS))
                    .child(field_label(name, palette))
                    .child(Input::new(input)),
            );
        }

        body = body.child(
            v_flex()
                .w_full()
                .gap(px(SPACE_XS))
                .child(field_label(
                    self.i18n.text("snippets", "drawer_preview_label"),
                    palette,
                ))
                .child(
                    div()
                        .w_full()
                        .p(px(SPACE_SM))
                        .rounded(px(RADIUS_MD))
                        .bg(palette.terminal_bg)
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_CODE_PX - 1.0))
                        .text_color(palette.terminal_fg)
                        .child(preview),
                ),
        );

        v_flex()
            .size_full()
            .min_w(px(0.0))
            .child(header)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_h(px(0.0))
                    .child(body)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }
}

impl Render for QuickSnippetsDrawer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let content = match &self.mode {
            DrawerMode::Browse => self.render_browse(palette, cx),
            DrawerMode::Create => self.render_create(palette, cx),
            DrawerMode::FillVariables {
                snippet, inputs, ..
            } => self.render_fill_variables(snippet, inputs, palette, cx),
        };

        v_flex()
            .size_full()
            .min_w(px(0.0))
            .bg(palette.surface)
            .border_l(px(1.0))
            .border_color(palette.hairline)
            .overflow_hidden()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    match view.mode {
                        DrawerMode::Browse => {
                            let cb = view.on_close.clone();
                            cb(window, cx);
                        }
                        DrawerMode::Create | DrawerMode::FillVariables { .. } => {
                            view.mode = DrawerMode::Browse;
                            cx.notify();
                        }
                    }
                }
            }))
            .child(content)
    }
}

fn field_label(label: &str, palette: UiPalette) -> AnyElement {
    div()
        .text_size(px(FONT_LABEL_PX))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(palette.ink_secondary)
        .child(label.to_string())
        .into_any_element()
}

fn field_label_required(label: &str, palette: UiPalette) -> AnyElement {
    h_flex()
        .gap(px(3.0))
        .items_center()
        .child(
            div()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
        .child(
            div()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.danger)
                .child("*"),
        )
        .into_any_element()
}

fn drawer_icon_btn(
    id: &'static str,
    icon: IconName,
    palette: UiPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .w(px(26.0))
        .h(px(26.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.row_hover))
        .on_click(on_click)
        .child(ui_icon(icon, 14.0, palette.ink_secondary))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snippet(name: &str, desc: &str, cmd: &str, tags: &[&str]) -> Snippet {
        Snippet {
            id: SnippetId::generate(),
            folder_id: None,
            name: name.into(),
            description: desc.into(),
            command: cmd.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn quick_snippets_filter_matches_name_description_command_and_tags_case_insensitively() {
        let snippets = vec![
            sample_snippet(
                "Restart Nginx",
                "Reload reverse proxy",
                "sudo systemctl restart nginx",
                &["web", "ops"],
            ),
            sample_snippet(
                "Disk Usage",
                "Check free space",
                "df -h",
                &["storage", "diagnostics"],
            ),
        ];

        assert_eq!(filter_quick_snippets(&snippets, "").len(), 2);
        assert_eq!(filter_quick_snippets(&snippets, "  NGINX ").len(), 1);
        assert_eq!(filter_quick_snippets(&snippets, "proxy").len(), 1);
        assert_eq!(filter_quick_snippets(&snippets, "df -h").len(), 1);
        assert_eq!(filter_quick_snippets(&snippets, "DIAGNOSTICS").len(), 1);
        assert!(filter_quick_snippets(&snippets, "nonexistent").is_empty());
    }

    #[test]
    fn quick_snippet_tag_parser_trims_and_deduplicates_entries() {
        assert_eq!(
            parse_quick_snippet_tags(" web, ops , web, , prod "),
            vec!["web", "ops", "prod"]
        );
        assert!(parse_quick_snippet_tags(" , , ").is_empty());
    }

    #[test]
    fn derive_snippet_name_falls_back_to_first_command_line_when_blank() {
        assert_eq!(
            derive_snippet_name("  Deploy API  ", "kubectl rollout restart"),
            "Deploy API"
        );
        assert_eq!(
            derive_snippet_name("   ", "\n  docker compose up -d\necho done"),
            "docker compose up -d"
        );
        let long_cmd = "a".repeat(60);
        let derived = derive_snippet_name("", &long_cmd);
        assert_eq!(derived.chars().count(), 49);
        assert!(derived.ends_with('…'));
    }

    #[test]
    fn stale_save_completion_never_clears_a_newer_snippet_draft() {
        assert!(should_clear_draft_after_save(1, 1));
        assert!(!should_clear_draft_after_save(2, 1));
        assert!(!should_clear_draft_after_save(3, 1));
    }
}

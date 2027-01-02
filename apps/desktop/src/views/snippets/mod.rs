//! Batch snippets 3-column card grid, floating Add/Edit & Variable Preview modals,
//! and side-by-side Parallel Batch Execution modal aligned with `DESIGN.md`.

pub mod quick_drawer;
pub use quick_drawer::{QUICK_SNIPPETS_DRAWER_WIDTH_PX, QuickSnippetsDrawer, derive_snippet_name};

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use domain::DomainResult;
use domain::model::{
    BatchExecutionStatus, Folder, FolderId, ServerId, ServerProfile, Snippet, SnippetId,
};
use domain::traits::SnippetRepository;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window,
    div, px, relative,
};
use ssh::snippet::{BatchSnippetControl, BatchSnippetEvent, SnippetOutputStream, render_template};
use tokio::sync::mpsc;

use crate::app::i18n::I18n;
use crate::app::state::ToastTone;
use crate::app::{AppServices, UiEvent};
use crate::components::ui::{inset_hairline, soft_badge, ui_button, ui_button_enabled, ui_icon};
use crate::theme::motion::{hover_mix, mix_hsla};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX,
    FONT_HELP_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_LG, RADIUS_MD, RADIUS_PILL,
    RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette,
};
use crate::views::home::quick_connect::compute_grid_columns;

struct SnippetForm {
    name: Entity<InputState>,
    description: Entity<InputState>,
    command: Entity<TextareaState>,
    tags: Entity<InputState>,
    folder_id: Option<FolderId>,
    editing: Option<Snippet>,
}

struct PendingRun {
    snippet: Snippet,
    send_to_terminal: bool,
    inputs: Vec<(String, Entity<InputState>)>,
    _subs: Vec<Subscription>,
}

struct ServerResultCard {
    server_id: ServerId,
    status: BatchExecutionStatus,
    stdout: String,
    stderr: String,
    truncated: bool,
}

enum ViewEvent {
    Loaded(DomainResult<Vec<Snippet>>),
    Saved(DomainResult<()>),
    BatchStarted {
        run_id: u64,
        control: BatchSnippetControl,
    },
    BatchError {
        run_id: u64,
        message: String,
    },
    Batch {
        run_id: u64,
        event: BatchSnippetEvent,
    },
}

/// Manages saved snippets, single-pass placeholder previews, and concurrent batch exec runs.
pub struct SnippetsView {
    services: AppServices,
    i18n: I18n,
    servers: Vec<ServerProfile>,
    folders: Vec<Folder>,
    snippets: Vec<Snippet>,
    selected_targets: HashSet<ServerId>,
    folder_filter: Option<Option<FolderId>>,
    hovered_snippet: Option<SnippetId>,
    search: Entity<InputState>,
    _search_sub: Subscription,
    form: SnippetForm,
    form_open: bool,
    saving: bool,
    pending_run: Option<PendingRun>,
    active_run_id: u64,
    active_run_title: String,
    last_batch_command: Option<String>,
    failed_only_filter: bool,
    batch_modal_open: bool,
    control: Option<BatchSnippetControl>,
    results: Vec<ServerResultCard>,
    events: mpsc::UnboundedSender<ViewEvent>,
}

impl SnippetsView {
    /// Construct the Snippets view backed by `services.snippets` and `services.snippet_runner`.
    pub fn new(
        services: AppServices,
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

        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n.text("common", "search").to_string())
        });
        let search_sub = cx.subscribe(&search, |_view, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });

        let form = SnippetForm {
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("snippets", "name_optional").to_string())
            }),
            description: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("snippets", "description").to_string())
            }),
            command: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 8)
                    .placeholder(i18n.text("snippets", "command").to_string())
            }),
            tags: cx.new(|cx| {
                InputState::new(window, cx).placeholder(i18n.text("snippets", "tags").to_string())
            }),
            folder_id: None,
            editing: None,
        };
        let mut view = Self {
            services,
            i18n,
            servers: Vec::new(),
            folders: Vec::new(),
            snippets: Vec::new(),
            selected_targets: HashSet::new(),
            folder_filter: None,
            hovered_snippet: None,
            search,
            _search_sub: search_sub,
            form,
            form_open: false,
            saving: false,
            pending_run: None,
            active_run_id: 0,
            active_run_title: String::new(),
            last_batch_command: None,
            failed_only_filter: false,
            batch_modal_open: false,
            control: None,
            results: Vec::new(),
            events,
        };
        view.reload(cx);
        view
    }

    /// Synchronize server targets, folder list, and active locale from `ToriiApp`.
    pub fn set_context(
        &mut self,
        servers: &[ServerProfile],
        folders: &[Folder],
        i18n: &I18n,
        cx: &mut Context<Self>,
    ) {
        self.servers = servers.to_vec();
        self.folders = folders.to_vec();
        self.selected_targets
            .retain(|id| servers.iter().any(|server| server.id == *id));
        if let Some(Some(fid)) = self.folder_filter
            && !folders.iter().any(|folder| folder.id == fid)
        {
            self.folder_filter = None;
        }
        if self.i18n.text("snippets", "title") != i18n.text("snippets", "title") {
            self.i18n = i18n.clone();
        }
        cx.notify();
    }

    /// Trigger a fresh SQLite snippets reload (for example after quick creation from Terminal).
    pub fn reload_snippets(&mut self, cx: &mut Context<Self>) {
        self.reload(cx);
    }

    fn reload(&mut self, _cx: &mut Context<Self>) {
        let repo = self.services.snippets.clone();
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let result = repo.list().await;
            if events.send(ViewEvent::Loaded(result)).is_err() {
                tracing::debug!("snippets view closed before reload completed");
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
            tracing::debug!("UI channel closed before snippet status toast was delivered");
        }
    }

    fn handle_event(&mut self, event: ViewEvent, cx: &mut Context<Self>) {
        match event {
            ViewEvent::Loaded(Ok(mut snippets)) => {
                snippets.sort_by(|left, right| left.name.cmp(&right.name));
                self.snippets = snippets;
            }
            ViewEvent::Loaded(Err(err)) => {
                self.emit_toast(ToastTone::Error, err.to_string());
            }
            ViewEvent::Saved(Err(err)) => {
                self.saving = false;
                self.emit_toast(ToastTone::Error, err.to_string());
            }
            ViewEvent::Saved(Ok(())) => {
                self.saving = false;
                self.form_open = false;
                self.form.editing = None;
                self.reload(cx);
                if self.services.ui_tx.send(UiEvent::SnippetsChanged).is_err() {
                    tracing::debug!("UI channel closed before snippets sync notification");
                }
            }
            ViewEvent::BatchStarted { run_id, control } if run_id == self.active_run_id => {
                self.control = Some(control);
            }
            ViewEvent::BatchError { run_id, message } if run_id == self.active_run_id => {
                self.control = None;
                self.emit_toast(ToastTone::Error, message);
            }
            ViewEvent::Batch {
                run_id,
                event: batch_event,
            } if run_id == self.active_run_id => match batch_event {
                BatchSnippetEvent::Status { server_id, status } => {
                    self.result_card(server_id).status = status;
                }
                BatchSnippetEvent::Output {
                    server_id,
                    stream,
                    bytes,
                } => {
                    let chunk = String::from_utf8_lossy(&bytes);
                    let card = self.result_card(server_id);
                    match stream {
                        SnippetOutputStream::Stdout => card.stdout.push_str(&chunk),
                        SnippetOutputStream::Stderr => card.stderr.push_str(&chunk),
                    }
                }
                BatchSnippetEvent::Finished(result) => {
                    let card = self.result_card(result.server_id);
                    card.status = result.status;
                    card.stdout = String::from_utf8_lossy(&result.stdout).into_owned();
                    card.stderr = String::from_utf8_lossy(&result.stderr).into_owned();
                    card.truncated = result.truncated;
                }
            },
            ViewEvent::BatchStarted { .. }
            | ViewEvent::BatchError { .. }
            | ViewEvent::Batch { .. } => {}
        }
        cx.notify();
    }

    fn result_card(&mut self, server_id: ServerId) -> &mut ServerResultCard {
        if let Some(pos) = self
            .results
            .iter()
            .position(|card| card.server_id == server_id)
        {
            return &mut self.results[pos];
        }
        self.results.push(ServerResultCard {
            server_id,
            status: BatchExecutionStatus::Pending,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
        });
        let last = self.results.len() - 1;
        &mut self.results[last]
    }

    fn open_form(&mut self, snippet: Option<Snippet>, window: &mut Window, cx: &mut Context<Self>) {
        let name = snippet
            .as_ref()
            .map_or("", |item| item.name.as_str())
            .to_owned();
        let description = snippet
            .as_ref()
            .map_or("", |item| item.description.as_str())
            .to_owned();
        let command = snippet
            .as_ref()
            .map_or("", |item| item.command.as_str())
            .to_owned();
        let tags = snippet
            .as_ref()
            .map_or(String::new(), |item| item.tags.join(", "));
        self.form.folder_id = snippet.as_ref().and_then(|item| item.folder_id);
        self.form
            .name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        self.form
            .description
            .update(cx, |input, cx| input.set_value(description, window, cx));
        self.form
            .command
            .update(cx, |input, cx| input.set_value(command, window, cx));
        self.form
            .tags
            .update(cx, |input, cx| input.set_value(tags, window, cx));
        self.form.editing = snippet;
        self.form_open = true;
        cx.notify();
    }

    fn save_form(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let raw_name = self.form.name.read(cx).value().to_string();
        let description = self.form.description.read(cx).value().trim().to_owned();
        let command = self.form.command.read(cx).value().to_string();
        if command.trim().is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("snippets", "command_required").into(),
            );
            cx.notify();
            return;
        }
        let name = derive_snippet_name(&raw_name, &command);
        let tags: Vec<String> = self
            .form
            .tags
            .read(cx)
            .value()
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        let snippet = Snippet {
            id: self
                .form
                .editing
                .as_ref()
                .map_or_else(SnippetId::generate, |item| item.id),
            folder_id: self.form.folder_id,
            name,
            description,
            command,
            tags,
            created_at_ms: self
                .form
                .editing
                .as_ref()
                .map_or(now, |item| item.created_at_ms),
            updated_at_ms: now,
        };
        if let Err(err) = snippet.validate() {
            self.emit_toast(ToastTone::Error, err.to_string());
            cx.notify();
            return;
        }
        self.saving = true;
        let repo = self.services.snippets.clone();
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let result = repo.save(&snippet).await;
            if events.send(ViewEvent::Saved(result)).is_err() {
                tracing::debug!("snippets view closed before save finished");
            }
        });
        cx.notify();
    }

    fn delete_snippet(&mut self, id: SnippetId, cx: &mut Context<Self>) {
        let repo = self.services.snippets.clone();
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let result = repo.delete(id).await;
            if events.send(ViewEvent::Saved(result)).is_err() {
                tracing::debug!("snippets view closed before delete finished");
            }
        });
        cx.notify();
    }

    fn prepare_run(
        &mut self,
        snippet: Snippet,
        send_to_terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !validate_target_selection(send_to_terminal, self.selected_targets.len()) {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("snippets", "select_target").into(),
            );
            cx.notify();
            return;
        }
        let placeholders = match domain::model::snippet::extract_placeholders(&snippet.command) {
            Ok(list) => list,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
        let mut inputs = Vec::with_capacity(placeholders.len());
        let mut subs = Vec::with_capacity(placeholders.len());
        for name in &placeholders {
            let placeholder =
                self.i18n
                    .format("snippets", "variable_placeholder", &[("name", name)]);
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            subs.push(cx.subscribe(&entity, |_view, _input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
            inputs.push((name.clone(), entity));
        }
        self.pending_run = Some(PendingRun {
            snippet,
            send_to_terminal,
            inputs,
            _subs: subs,
        });
        cx.notify();
    }

    fn execute_pending(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_run.take() else {
            return;
        };
        let entries: Vec<(String, String)> = pending
            .inputs
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
            .collect();
        let rendered = match render_snippet_entries(&pending.snippet.command, &entries) {
            Ok(cmd) => cmd,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
        if pending.send_to_terminal {
            if self
                .services
                .ui_tx
                .send(UiEvent::SendSnippetToTerminal(rendered))
                .is_err()
            {
                tracing::debug!("UI channel closed before sending snippet to terminal");
            }
            cx.notify();
            return;
        }
        let targets: Vec<ServerId> = self.selected_targets.iter().copied().collect();
        if targets.is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("snippets", "select_target").into(),
            );
            cx.notify();
            return;
        }
        self.start_batch_run(pending.snippet.name, rendered, targets, false, cx);
    }

    fn retry_failed_targets(&mut self, cx: &mut Context<Self>) {
        let Some(rendered) = self.last_batch_command.clone() else {
            return;
        };
        let failed_targets = failed_batch_server_ids(&self.results, &self.servers);
        if failed_targets.is_empty() {
            return;
        }
        let title = self.active_run_title.clone();
        self.start_batch_run(title, rendered, failed_targets, true, cx);
    }

    fn start_batch_run(
        &mut self,
        title: String,
        rendered: String,
        targets: Vec<ServerId>,
        preserve_other_results: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(previous) = self.control.take() {
            previous.cancel_all();
        }
        self.active_run_id = self.active_run_id.saturating_add(1);
        self.active_run_title = title;
        self.last_batch_command = Some(rendered.clone());
        self.failed_only_filter = false;
        self.batch_modal_open = true;
        let run_id = self.active_run_id;
        if preserve_other_results {
            for target_id in &targets {
                let card = self.result_card(*target_id);
                card.status = BatchExecutionStatus::Pending;
                card.stdout.clear();
                card.stderr.clear();
                card.truncated = false;
            }
        } else {
            self.results.clear();
        }
        let runner = self.services.snippet_runner.clone();
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            match runner.run(rendered, targets) {
                Ok(mut run) => {
                    if events
                        .send(ViewEvent::BatchStarted {
                            run_id,
                            control: run.control,
                        })
                        .is_err()
                    {
                        return;
                    }
                    while let Some(event) = run.events.recv().await {
                        if events.send(ViewEvent::Batch { run_id, event }).is_err() {
                            break;
                        }
                    }
                }
                Err(err) => {
                    if events
                        .send(ViewEvent::BatchError {
                            run_id,
                            message: err.to_string(),
                        })
                        .is_err()
                    {
                        tracing::debug!("snippets view closed before batch error surfaced");
                    }
                }
            }
        });
        cx.notify();
    }
}

impl Render for SnippetsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let search_query = self.search.read(cx).value().trim().to_ascii_lowercase();
        let viewport_w = (f32::from(window.viewport_size().width) - 260.0).max(320.0);

        // 1. Top floating pill bar: [Last Batch Results] [+ Add Snippet] [Search]
        let mut top_bar = h_flex()
            .w_full()
            .h(px(TOP_BAR_HEIGHT_PX))
            .px(px(PAGE_PADDING_X_PX))
            .gap(px(10.0))
            .items_center()
            .justify_end()
            .flex_none();

        if !self.results.is_empty() {
            top_bar = top_bar.child(
                h_flex()
                    .id("snippet-open-batch-modal")
                    .h(px(FLOATING_PILL_HEIGHT_PX))
                    .px(px(12.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .shadow(palette.pill_shadow())
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_elevated))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.batch_modal_open = true;
                        cx.notify();
                    }))
                    .child(ui_icon(IconName::SquareTerminal, 13.0, palette.accent))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX - 0.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("snippets", "results").to_string()),
                    ),
            );
        }

        top_bar = top_bar
            .child(
                h_flex()
                    .id("snippet-add")
                    .h(px(FLOATING_PILL_HEIGHT_PX))
                    .px(px(14.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.accent)
                    .shadow(palette.pill_shadow())
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.accent_hover))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.open_form(None, window, cx);
                    }))
                    .child(ui_icon(IconName::Plus, 14.0, palette.on_accent))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX - 0.5))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.on_accent)
                            .whitespace_nowrap()
                            .child(self.i18n.text("snippets", "add_snippet").to_string()),
                    ),
            )
            .child(
                h_flex()
                    .w(px(210.0))
                    .h(px(FLOATING_PILL_HEIGHT_PX))
                    .px(px(12.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.control_fill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(ui_icon(IconName::Search, 14.0, palette.ink_tertiary))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&self.search).appearance(false)),
                    ),
            );

        // 2. Main scrollable body: title + targets selector + folder filter + 3-col snippet grid.
        let mut body = v_flex()
            .w_full()
            .px(px(PAGE_PADDING_X_PX))
            .pt(px(SPACE_XS))
            .pb(px(SPACE_XXL))
            .gap(px(SPACE_MD))
            .child(
                div()
                    .text_size(px(FONT_DISPLAY_PX))
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(palette.ink_primary)
                    .child(self.i18n.text("snippets", "title").to_string()),
            );

        // Compact target server chips.
        let mut target_row = h_flex().gap(px(6.0)).flex_wrap().items_center().child(
            div()
                .text_size(px(FONT_AXIS_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(self.i18n.text("snippets", "targets").to_uppercase()),
        );
        if self.servers.is_empty() {
            target_row = target_row.child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_tertiary)
                    .child(self.i18n.text("snippets", "no_servers").to_string()),
            );
        } else {
            for server in &self.servers {
                let sid = server.id;
                let selected = self.selected_targets.contains(&sid);
                target_row = target_row.child(
                    h_flex()
                        .id(ElementId::Name(format!("snippet-target-{sid}").into()))
                        .h(px(26.0))
                        .px(px(10.0))
                        .gap(px(5.0))
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(if selected {
                            palette.accent
                        } else {
                            palette.pill
                        })
                        .border(px(1.0))
                        .border_color(if selected {
                            palette.accent
                        } else {
                            palette.hairline
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            if selected {
                                s.bg(palette.accent_hover)
                            } else {
                                s.bg(palette.surface_elevated)
                                    .border_color(palette.accent.opacity(0.5))
                            }
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if !view.selected_targets.remove(&sid) {
                                view.selected_targets.insert(sid);
                            }
                            cx.notify();
                        }))
                        .child(if selected {
                            ui_icon(IconName::Check, 11.0, palette.on_accent)
                        } else {
                            div()
                                .w(px(11.0))
                                .h(px(11.0))
                                .rounded(px(RADIUS_PILL))
                                .border(px(1.2))
                                .border_color(palette.ink_tertiary)
                                .into_any_element()
                        })
                        .child(ui_icon(
                            IconName::Server,
                            11.0,
                            if selected {
                                palette.on_accent
                            } else {
                                palette.ink_secondary
                            },
                        ))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(if selected {
                                    palette.on_accent
                                } else {
                                    palette.ink_primary
                                })
                                .child(server.name.clone()),
                        ),
                );
            }
            if self.selected_targets.is_empty() {
                target_row = target_row.child(
                    div()
                        .pl(px(4.0))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_tertiary)
                        .child(self.i18n.text("snippets", "select_target").to_string()),
                );
            }
        }
        body = body.child(target_row);

        // Folder filter chips (shown when folders exist).
        if !self.folders.is_empty() {
            let mut filter_row = h_flex().gap(px(6.0)).flex_wrap().items_center().child(
                div()
                    .text_size(px(FONT_AXIS_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.ink_tertiary)
                    .child(self.i18n.text("snippets", "folder").to_uppercase()),
            );
            let all_active = self.folder_filter.is_none();
            filter_row = filter_row.child(
                ui_button("snippet-filter-all")
                    .label(self.i18n.text("snippets", "all_snippets"))
                    .when(all_active, ButtonVariants::primary)
                    .when(!all_active, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.folder_filter = None;
                        cx.notify();
                    })),
            );
            let ungrouped_active = self.folder_filter == Some(None);
            filter_row = filter_row.child(
                ui_button("snippet-filter-ungrouped")
                    .label(self.i18n.text("servers", "ungrouped"))
                    .when(ungrouped_active, ButtonVariants::primary)
                    .when(!ungrouped_active, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.folder_filter = Some(None);
                        cx.notify();
                    })),
            );
            for folder in &self.folders {
                let fid = folder.id;
                let active = self.folder_filter == Some(Some(fid));
                filter_row = filter_row.child(
                    ui_button(ElementId::Name(format!("snippet-filter-{fid}").into()))
                        .label(folder.name.clone())
                        .when(active, ButtonVariants::primary)
                        .when(!active, ButtonVariants::ghost)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.folder_filter = Some(Some(fid));
                            cx.notify();
                        })),
                );
            }
            body = body.child(filter_row);
        }

        let visible_snippets: Vec<&Snippet> = self
            .snippets
            .iter()
            .filter(|snippet| match self.folder_filter {
                None => true,
                Some(None) => snippet.folder_id.is_none(),
                Some(Some(fid)) => snippet.folder_id == Some(fid),
            })
            .filter(|snippet| {
                search_query.is_empty()
                    || snippet.name.to_ascii_lowercase().contains(&search_query)
                    || snippet
                        .description
                        .to_ascii_lowercase()
                        .contains(&search_query)
                    || snippet.command.to_ascii_lowercase().contains(&search_query)
                    || snippet
                        .tags
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&search_query))
            })
            .collect();

        if visible_snippets.is_empty() {
            body = body.child(
                v_flex()
                    .w_full()
                    .p(px(SPACE_XXL))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_CARD))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .shadow(palette.card_shadow())
                    .child(ui_icon(IconName::CodeXml, 28.0, palette.ink_tertiary))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_secondary)
                            .child(self.i18n.text("snippets", "empty").to_string()),
                    ),
            );
        } else {
            // 3-column responsive Snippet Card Grid (`minWidth = 260px`, `gap = 16px`).
            let cols = compute_grid_columns(viewport_w, 260.0, 16.0).min(3);
            let mut grid = v_flex().w_full().gap(px(16.0));
            for chunk in visible_snippets.chunks(cols) {
                let mut row = h_flex().w_full().gap(px(16.0));
                for snippet in chunk {
                    let id = snippet.id;
                    let run_item = (*snippet).clone();
                    let term_item = (*snippet).clone();
                    let edit_item = (*snippet).clone();
                    let folder_badge = snippet
                        .folder_id
                        .and_then(|fid| self.folders.iter().find(|folder| folder.id == fid))
                        .map(|folder| folder.name.clone());
                    let can_run = !self.selected_targets.is_empty();

                    let mut header = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_XS))
                        .child(
                            h_flex()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .gap(px(7.0))
                                .items_center()
                                .overflow_hidden()
                                .child(ui_icon(IconName::CodeXml, 15.0, palette.accent))
                                .child(
                                    div()
                                        .text_size(px(FONT_TITLE_PX + 1.0))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(palette.ink_primary)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(snippet.name.clone()),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .id(ElementId::Name(format!("snippet-edit-{id}").into()))
                                        .w(px(24.0))
                                        .h(px(24.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(RADIUS_SM))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(palette.control_fill))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.open_form(Some(edit_item.clone()), window, cx);
                                        }))
                                        .child(ui_icon(
                                            IconName::Pencil,
                                            12.0,
                                            palette.ink_secondary,
                                        )),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name(format!("snippet-del-{id}").into()))
                                        .w(px(24.0))
                                        .h(px(24.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(RADIUS_SM))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(palette.control_fill))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.delete_snippet(id, cx);
                                        }))
                                        .child(ui_icon(IconName::Trash, 12.0, palette.danger)),
                                ),
                        );

                    if let Some(folder_label) = folder_badge {
                        header = header.child(soft_badge(
                            folder_label,
                            palette.accent,
                            palette.accent_fill,
                        ));
                    }

                    let is_hovered = self.hovered_snippet == Some(id);
                    let hover_t =
                        hover_mix(format!("snippet-card-hover-{id}"), is_hovered, window, cx);
                    let card_bg = mix_hsla(palette.surface, palette.surface_elevated, hover_t);
                    let card_border =
                        mix_hsla(palette.hairline, palette.accent.opacity(0.42), hover_t);
                    let mut card = v_flex()
                        .id(ElementId::Name(format!("snippet-card-{id}").into()))
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .min_w(px(260.0))
                        .p(px(14.0))
                        .gap(px(10.0))
                        .rounded(px(RADIUS_CARD))
                        .bg(card_bg)
                        .border(px(1.0))
                        .border_color(card_border)
                        .shadow(if is_hovered {
                            palette.card_hover_shadow()
                        } else {
                            palette.card_shadow()
                        })
                        .on_hover(cx.listener(move |view, hovered, _, cx| {
                            if *hovered {
                                if view.hovered_snippet != Some(id) {
                                    view.hovered_snippet = Some(id);
                                    cx.notify();
                                }
                            } else if view.hovered_snippet == Some(id) {
                                view.hovered_snippet = None;
                                cx.notify();
                            }
                        }))
                        .child(header);

                    if !snippet.description.is_empty() {
                        card = card.child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .overflow_hidden()
                                .child(snippet.description.clone()),
                        );
                    }

                    // Dark monospace code preview block.
                    card = card
                        .child(
                            div()
                                .w_full()
                                .min_h(px(64.0))
                                .max_h(px(96.0))
                                .p(px(10.0))
                                .rounded(px(RADIUS_MD))
                                .bg(palette.terminal_bg)
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX - 0.5))
                                .text_color(palette.terminal_fg)
                                .overflow_hidden()
                                .child(snippet.command.clone()),
                        )
                        .child(inset_hairline(palette))
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(6.0))
                                .items_center()
                                .child(
                                    h_flex()
                                        .id(ElementId::Name(format!("snippet-run-{id}").into()))
                                        .h(px(28.0))
                                        .px(px(12.0))
                                        .gap(px(5.0))
                                        .items_center()
                                        .rounded(px(RADIUS_PILL))
                                        .bg(if can_run {
                                            palette.accent
                                        } else {
                                            palette.accent_muted
                                        })
                                        .cursor_pointer()
                                        .when(can_run, |el| {
                                            el.hover(move |s| s.bg(palette.accent_hover))
                                        })
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.prepare_run(run_item.clone(), false, window, cx);
                                        }))
                                        .child(ui_icon(IconName::Play, 12.0, palette.on_accent))
                                        .child(
                                            div()
                                                .text_size(px(FONT_HELP_PX + 0.5))
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(palette.on_accent)
                                                .child(
                                                    self.i18n.text("snippets", "run").to_string(),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .id(ElementId::Name(format!("snippet-term-{id}").into()))
                                        .h(px(28.0))
                                        .px(px(10.0))
                                        .gap(px(5.0))
                                        .items_center()
                                        .rounded(px(RADIUS_PILL))
                                        .bg(palette.control_fill)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(palette.sub_selected))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.prepare_run(term_item.clone(), true, window, cx);
                                        }))
                                        .child(ui_icon(
                                            IconName::SquareTerminal,
                                            12.0,
                                            palette.ink_secondary,
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(FONT_HELP_PX + 0.5))
                                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                                .text_color(palette.ink_primary)
                                                .child(
                                                    self.i18n
                                                        .text("snippets", "send_terminal")
                                                        .to_string(),
                                                ),
                                        ),
                                ),
                        );

                    row = row.child(card);
                }
                for _ in chunk.len()..cols {
                    row = row.child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0)),
                    );
                }
                grid = grid.child(row);
            }
            body = body.child(grid);
        }

        v_flex()
            .relative()
            .size_full()
            .bg(palette.window)
            .overflow_hidden()
            .child(top_bar)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .child(body)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }
}

impl SnippetsView {
    /// Dismiss the top-most open modal (`Esc` key) and return whether a modal was closed.
    pub fn dismiss_modals(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_run.take().is_some() {
            cx.notify();
            return true;
        }
        if self.form_open {
            self.form_open = false;
            self.form.editing = None;
            cx.notify();
            return true;
        }
        if self.batch_modal_open {
            self.batch_modal_open = false;
            cx.notify();
            return true;
        }
        false
    }

    /// Render any active Snippet modals (Add/Edit, Variable Preview, or Parallel Batch Output)
    /// so `ToriiApp` can mount them at the top-level window shell covering sidebar and banners.
    pub fn render_modals(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = UiPalette::of(cx);
        let mut layer: Option<AnyElement> = None;

        // 3. Floating Add / Edit Snippet Modal.
        if self.form_open {
            let mut folder_row = h_flex().gap(px(SPACE_XS)).flex_wrap().items_center().child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("snippets", "folder").to_string()),
            );
            let no_folder_active = self.form.folder_id.is_none();
            folder_row = folder_row.child(
                ui_button("snippet-folder-none")
                    .label(self.i18n.text("snippets", "no_folder"))
                    .when(no_folder_active, ButtonVariants::primary)
                    .when(!no_folder_active, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.form.folder_id = None;
                        cx.notify();
                    })),
            );
            for folder in &self.folders {
                let fid = folder.id;
                let active = self.form.folder_id == Some(fid);
                folder_row = folder_row.child(
                    ui_button(ElementId::Name(format!("snippet-folder-{fid}").into()))
                        .label(folder.name.clone())
                        .when(active, ButtonVariants::primary)
                        .when(!active, ButtonVariants::ghost)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.form.folder_id = Some(fid);
                            cx.notify();
                        })),
                );
            }
            let modal_title = self
                .i18n
                .text(
                    "snippets",
                    if self.form.editing.is_some() {
                        "edit_snippet"
                    } else {
                        "add_snippet"
                    },
                )
                .to_string();
            let modal_panel = v_flex()
                .id("snippet-form-modal-panel")
                .w_full()
                .max_w(px(560.0))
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
                                .child(modal_title),
                        )
                        .child(
                            div()
                                .id("snippet-form-close")
                                .w(px(28.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_PILL))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.form_open = false;
                                    view.form.editing = None;
                                    cx.notify();
                                }))
                                .child(ui_icon(IconName::X, 15.0, palette.ink_secondary)),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .p(px(SPACE_LG))
                        .gap(px(SPACE_MD))
                        .child(Input::new(&self.form.name))
                        .child(Input::new(&self.form.description))
                        .child(
                            v_flex()
                                .w_full()
                                .gap(px(SPACE_XS))
                                .child(
                                    h_flex()
                                        .gap(px(3.0))
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(FONT_HELP_PX))
                                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                                .text_color(palette.ink_secondary)
                                                .child(
                                                    self.i18n
                                                        .text("snippets", "command")
                                                        .to_string(),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(FONT_HELP_PX))
                                                .font_weight(gpui_kit::FontWeight::BOLD)
                                                .text_color(palette.danger)
                                                .child("*"),
                                        ),
                                )
                                .child(Textarea::new(&self.form.command)),
                        )
                        .child(Input::new(&self.form.tags))
                        .child(folder_row)
                        .child(
                            h_flex()
                                .justify_end()
                                .gap(px(SPACE_SM))
                                .child(
                                    ui_button("snippet-form-cancel")
                                        .ghost()
                                        .label(self.i18n.text("common", "cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.form_open = false;
                                            view.form.editing = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui_button_enabled("snippet-form-save", !self.saving)
                                        .primary()
                                        .label(self.i18n.text("common", "save"))
                                        .on_click(cx.listener(|view, _, _, cx| view.save_form(cx))),
                                ),
                        ),
                );
            layer = Some(
                div()
                    .id("snippet-form-scrim")
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .bg(palette.modal_scrim)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.form_open = false;
                            view.form.editing = None;
                            cx.notify();
                        }),
                    )
                    .child(modal_panel)
                    .into_any_element(),
            );
        }

        // 4. Floating Variable Preview Modal.
        if let Some(pending) = &self.pending_run {
            let entries: Vec<(String, String)> = pending
                .inputs
                .iter()
                .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
                .collect();
            let preview = render_snippet_entries(&pending.snippet.command, &entries)
                .unwrap_or_else(|_| pending.snippet.command.clone());

            let target_names: Vec<&str> = self
                .servers
                .iter()
                .filter(|server| self.selected_targets.contains(&server.id))
                .map(|server| server.name.as_str())
                .collect();
            let target_count = target_names.len();
            let target_summary = if pending.send_to_terminal {
                self.i18n
                    .text("snippets", "target_active_terminal")
                    .to_string()
            } else {
                let names_joined = target_names.join(", ");
                self.i18n.format(
                    "snippets",
                    "target_servers_summary",
                    &[
                        ("count", &target_count.to_string()),
                        ("servers", &names_joined),
                    ],
                )
            };
            let execute_label = if pending.send_to_terminal {
                self.i18n.text("snippets", "send_terminal").to_string()
            } else {
                self.i18n.format(
                    "snippets",
                    "execute_batch_count",
                    &[("count", &target_count.to_string())],
                )
            };

            let mut content = v_flex()
                .w_full()
                .p(px(SPACE_LG))
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(self.i18n.text("snippets", "preview_message").to_string()),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(RADIUS_MD))
                        .bg(palette.pill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_primary)
                        .child(target_summary),
                );
            for (name, input) in &pending.inputs {
                content = content.child(
                    v_flex()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .child(name.clone()),
                        )
                        .child(Input::new(input)),
                );
            }
            content = content
                .child(
                    div()
                        .p(px(SPACE_MD))
                        .rounded(px(RADIUS_MD))
                        .bg(palette.terminal_bg)
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_CODE_PX))
                        .text_color(palette.terminal_fg)
                        .child(preview),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap(px(SPACE_SM))
                        .child(
                            ui_button("snippet-preview-cancel")
                                .ghost()
                                .label(self.i18n.text("common", "cancel"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.pending_run = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            ui_button("snippet-preview-exec")
                                .primary()
                                .label(execute_label)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.execute_pending(cx);
                                })),
                        ),
                );

            let modal_panel = v_flex()
                .id("snippet-preview-panel")
                .w_full()
                .max_w(px(540.0))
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
                                .child(self.i18n.text("snippets", "preview_title").to_string()),
                        )
                        .child(
                            div()
                                .id("snippet-preview-close")
                                .w(px(28.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_PILL))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.pending_run = None;
                                    cx.notify();
                                }))
                                .child(ui_icon(IconName::X, 15.0, palette.ink_secondary)),
                        ),
                )
                .child(content);

            layer = Some(
                div()
                    .id("snippet-preview-scrim")
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .bg(palette.modal_scrim)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.pending_run = None;
                            cx.notify();
                        }),
                    )
                    .child(modal_panel)
                    .into_any_element(),
            );
        }

        // 5. Parallel Batch Execution Modal (side-by-side per-server streaming output columns).
        if self.batch_modal_open && !self.results.is_empty() {
            let total = self.results.len();
            let done_count = self
                .results
                .iter()
                .filter(|card| {
                    !matches!(
                        card.status,
                        BatchExecutionStatus::Pending | BatchExecutionStatus::Running
                    )
                })
                .count();
            let progress_ratio = if total > 0 {
                (done_count as f32 / total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let has_active = done_count < total;
            let can_cancel_all = self.control.is_some() && has_active;
            let failed_ids = failed_batch_server_ids(&self.results, &self.servers);
            let failed_count = self
                .results
                .iter()
                .filter(|card| is_failed_batch_status(&card.status))
                .count();
            let effective_failed_only = self.failed_only_filter && failed_count > 0;
            let can_retry_failed =
                !has_active && !failed_ids.is_empty() && self.last_batch_command.is_some();

            let summary_kind = classify_batch_summary(&self.results);
            let status_banner_text = match summary_kind {
                BatchSummaryKind::Running { done, total } => self.i18n.format(
                    "snippets",
                    "batch_running",
                    &[("done", &done.to_string()), ("total", &total.to_string())],
                ),
                BatchSummaryKind::Succeeded => {
                    self.i18n.text("snippets", "batch_complete").to_string()
                }
                BatchSummaryKind::AllFailed => {
                    self.i18n.text("snippets", "batch_failed").to_string()
                }
                BatchSummaryKind::PartialFailure { failed, total } => self.i18n.format(
                    "snippets",
                    "batch_partial_failure",
                    &[
                        ("failed", &failed.to_string()),
                        ("total", &total.to_string()),
                    ],
                ),
                BatchSummaryKind::AllCancelled => {
                    self.i18n.text("snippets", "batch_cancelled").to_string()
                }
            };
            let (badge_bg, badge_fg, progress_color) = match summary_kind {
                BatchSummaryKind::Running { .. } => {
                    (palette.accent_fill, palette.accent, palette.accent)
                }
                BatchSummaryKind::Succeeded => {
                    (palette.success_halo, palette.success, palette.success)
                }
                BatchSummaryKind::PartialFailure { .. } => (
                    palette.warning.opacity(0.16),
                    palette.warning,
                    palette.warning,
                ),
                BatchSummaryKind::AllFailed => {
                    (palette.danger.opacity(0.15), palette.danger, palette.danger)
                }
                BatchSummaryKind::AllCancelled => (
                    palette.control_fill,
                    palette.ink_secondary,
                    palette.ink_tertiary,
                ),
            };
            let badge_content: AnyElement = match summary_kind {
                BatchSummaryKind::Running { .. } => ui_icon(IconName::RefreshCw, 12.0, badge_fg),
                BatchSummaryKind::Succeeded => ui_icon(IconName::Check, 12.0, badge_fg),
                BatchSummaryKind::PartialFailure { .. } => div()
                    .text_size(px(12.0))
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(badge_fg)
                    .line_height(relative(1.0))
                    .child("!")
                    .into_any_element(),
                BatchSummaryKind::AllFailed | BatchSummaryKind::AllCancelled => {
                    ui_icon(IconName::X, 12.0, badge_fg)
                }
            };

            let mut columns = h_flex().gap(px(SPACE_MD)).items_stretch();
            for card in self
                .results
                .iter()
                .filter(|card| !effective_failed_only || is_failed_batch_status(&card.status))
            {
                let card_failed = is_failed_batch_status(&card.status);
                let server_name = self
                    .servers
                    .iter()
                    .find(|server| server.id == card.server_id)
                    .map_or_else(|| card.server_id.to_string(), |server| server.name.clone());
                let status_label = match &card.status {
                    BatchExecutionStatus::Pending => {
                        self.i18n.text("snippets", "pending").to_string()
                    }
                    BatchExecutionStatus::Running => {
                        self.i18n.text("snippets", "running").to_string()
                    }
                    BatchExecutionStatus::Completed { exit_code } => self.i18n.format(
                        "snippets",
                        "completed",
                        &[(
                            "code",
                            &exit_code.map_or_else(|| "?".into(), |code| code.to_string()),
                        )],
                    ),
                    BatchExecutionStatus::TimedOut => {
                        self.i18n.text("snippets", "timed_out").to_string()
                    }
                    BatchExecutionStatus::Cancelled => {
                        self.i18n.text("snippets", "cancelled").to_string()
                    }
                    BatchExecutionStatus::Failed { error } => {
                        self.i18n
                            .format("snippets", "failed", &[("error", &error.to_string())])
                    }
                };
                let sid = card.server_id;
                let can_cancel = matches!(
                    card.status,
                    BatchExecutionStatus::Pending | BatchExecutionStatus::Running
                );

                let mut output_body = v_flex()
                    .w_full()
                    .min_h(px(210.0))
                    .max_h(px(300.0))
                    .p(px(SPACE_MD))
                    .gap(px(6.0))
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_CODE_PX - 0.5));

                if !card.stdout.is_empty() {
                    output_body = output_body.child(
                        div()
                            .text_color(palette.ink_primary)
                            .child(card.stdout.clone()),
                    );
                }
                if !card.stderr.is_empty() {
                    output_body = output_body
                        .child(div().text_color(palette.danger).child(card.stderr.clone()));
                }
                if card.truncated {
                    output_body = output_body.child(
                        div()
                            .text_color(palette.warning)
                            .child(self.i18n.text("snippets", "truncated").to_string()),
                    );
                }
                output_body = output_body.child(
                    div()
                        .pt(px(4.0))
                        .text_color(palette.ink_tertiary)
                        .child(format!("[*] {status_label}")),
                );

                columns = columns.child(
                    v_flex()
                        .w(px(320.0))
                        .flex_none()
                        .rounded(px(RADIUS_LG))
                        .bg(palette.surface)
                        .border(px(1.0))
                        .border_color(if card_failed {
                            palette.danger.opacity(0.55)
                        } else {
                            palette.hairline
                        })
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .w_full()
                                .h(px(38.0))
                                .px(px(SPACE_MD))
                                .items_center()
                                .justify_between()
                                .border_b(px(1.0))
                                .border_color(palette.hairline)
                                .child(
                                    h_flex()
                                        .gap(px(6.0))
                                        .items_center()
                                        .child(ui_icon(IconName::ArrowRight, 13.0, palette.accent))
                                        .child(
                                            div()
                                                .text_size(px(FONT_BODY_PX))
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(palette.ink_primary)
                                                .child(server_name),
                                        ),
                                )
                                .when(can_cancel, |row| {
                                    row.child(
                                        div()
                                            .id(ElementId::Name(
                                                format!("snippet-cancel-{sid}").into(),
                                            ))
                                            .w(px(24.0))
                                            .h(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(RADIUS_PILL))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(palette.row_hover))
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if let Some(ctrl) = &view.control {
                                                    ctrl.cancel_server(sid);
                                                }
                                                cx.notify();
                                            }))
                                            .child(ui_icon(IconName::X, 13.0, palette.danger)),
                                    )
                                }),
                        )
                        .child(output_body.overflow_y_scrollbar()),
                );
            }

            let modal_title = if self.active_run_title.is_empty() {
                self.i18n.text("snippets", "results").to_string()
            } else {
                format!(
                    "{} — {}",
                    self.i18n.text("snippets", "title"),
                    self.active_run_title
                )
            };

            let batch_panel = v_flex()
                .id("snippet-batch-modal-panel")
                .w_full()
                .max_w(px(760.0))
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
                                .child(modal_title),
                        )
                        .child(
                            h_flex()
                                .gap(px(SPACE_SM))
                                .items_center()
                                .when(can_cancel_all, |row| {
                                    row.child(
                                        ui_button("snippet-cancel-all")
                                            .danger()
                                            .label(self.i18n.text("snippets", "cancel_all"))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                if let Some(ctrl) = &view.control {
                                                    ctrl.cancel_all();
                                                }
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("snippet-batch-close")
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(RADIUS_PILL))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(palette.row_hover))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.batch_modal_open = false;
                                            cx.notify();
                                        }))
                                        .child(ui_icon(IconName::X, 15.0, palette.ink_secondary)),
                                ),
                        ),
                )
                .child(
                    // Status summary banner + 3px Indigo progress bar.
                    v_flex()
                        .w_full()
                        .px(px(SPACE_LG))
                        .py(px(SPACE_MD))
                        .gap(px(8.0))
                        .bg(palette.surface)
                        .border_b(px(1.0))
                        .border_color(palette.hairline)
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(8.0))
                                .items_center()
                                .justify_between()
                                .flex_wrap()
                                .child(
                                    h_flex()
                                        .gap(px(8.0))
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(20.0))
                                                .h(px(20.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(RADIUS_PILL))
                                                .bg(badge_bg)
                                                .child(badge_content),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(FONT_BODY_PX))
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(palette.ink_primary)
                                                .child(status_banner_text),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(SPACE_XS))
                                        .items_center()
                                        .when(failed_count > 0 || self.failed_only_filter, |row| {
                                            let filter_label = if effective_failed_only {
                                                self.i18n.format(
                                                    "snippets",
                                                    "show_all_results",
                                                    &[("count", &total.to_string())],
                                                )
                                            } else {
                                                self.i18n.format(
                                                    "snippets",
                                                    "filter_failed",
                                                    &[("count", &failed_count.to_string())],
                                                )
                                            };
                                            row.child(
                                                ui_button("snippet-filter-failed")
                                                    .when(effective_failed_only, |btn| btn.danger())
                                                    .when(!effective_failed_only, |btn| btn.ghost())
                                                    .label(filter_label)
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        view.failed_only_filter =
                                                            !view.failed_only_filter;
                                                        cx.notify();
                                                    })),
                                            )
                                        })
                                        .when(can_retry_failed, |row| {
                                            let retry_label = self.i18n.format(
                                                "snippets",
                                                "retry_failed",
                                                &[("count", &failed_ids.len().to_string())],
                                            );
                                            row.child(
                                                ui_button("snippet-retry-failed")
                                                    .primary()
                                                    .label(retry_label)
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        view.retry_failed_targets(cx);
                                                    })),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(3.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(palette.control_fill)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(progress_ratio))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(progress_color),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .p(px(SPACE_LG))
                        .child(columns)
                        .overflow_x_scrollbar(),
                );

            layer = Some(
                div()
                    .id("snippet-batch-scrim")
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .bg(palette.modal_scrim)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.batch_modal_open = false;
                            cx.notify();
                        }),
                    )
                    .child(batch_panel)
                    .into_any_element(),
            );
        }

        layer
    }
}

/// High-level summary classification for a parallel batch snippet execution run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchSummaryKind {
    Running { done: usize, total: usize },
    Succeeded,
    PartialFailure { failed: usize, total: usize },
    AllFailed,
    AllCancelled,
}

/// Classify a parallel batch run into an accurate banner state so failed or cancelled runs
/// are never misleadingly presented as `"Execution Complete"`.
fn classify_batch_summary(results: &[ServerResultCard]) -> BatchSummaryKind {
    let total = results.len();
    let done = results
        .iter()
        .filter(|card| {
            !matches!(
                card.status,
                BatchExecutionStatus::Pending | BatchExecutionStatus::Running
            )
        })
        .count();
    if done < total {
        return BatchSummaryKind::Running { done, total };
    }
    if total > 0
        && results
            .iter()
            .all(|card| matches!(card.status, BatchExecutionStatus::Cancelled))
    {
        return BatchSummaryKind::AllCancelled;
    }
    let failed = results
        .iter()
        .filter(|card| is_failed_batch_status(&card.status))
        .count();
    if failed == 0 {
        BatchSummaryKind::Succeeded
    } else if failed == total {
        BatchSummaryKind::AllFailed
    } else {
        BatchSummaryKind::PartialFailure { failed, total }
    }
}

/// Return whether a batch execution status represents a failure eligible for failed-only
/// filtering and targeted retry.
pub fn is_failed_batch_status(status: &BatchExecutionStatus) -> bool {
    match status {
        BatchExecutionStatus::Pending | BatchExecutionStatus::Running => false,
        BatchExecutionStatus::Completed { exit_code: Some(0) } => false,
        BatchExecutionStatus::Completed { .. }
        | BatchExecutionStatus::TimedOut
        | BatchExecutionStatus::Cancelled
        | BatchExecutionStatus::Failed { .. } => true,
    }
}

/// Collect the deduplicated failed target server IDs from a batch run that still exist in
/// `known_servers`.
fn failed_batch_server_ids(
    results: &[ServerResultCard],
    known_servers: &[ServerProfile],
) -> Vec<ServerId> {
    let mut failed = Vec::new();
    for card in results {
        if is_failed_batch_status(&card.status)
            && known_servers.iter().any(|s| s.id == card.server_id)
            && !failed.contains(&card.server_id)
        {
            failed.push(card.server_id);
        }
    }
    failed
}

fn validate_target_selection(send_to_terminal: bool, target_count: usize) -> bool {
    send_to_terminal || target_count > 0
}

fn render_snippet_entries(template: &str, entries: &[(String, String)]) -> DomainResult<String> {
    let values: HashMap<String, String> = entries.iter().cloned().collect();
    render_template(template, &values)
}

#[cfg(test)]
mod tests {
    use domain::DomainError;
    use terminal::{PasteDecision, evaluate_paste};

    use super::*;

    #[test]
    fn placeholder_extraction_and_single_pass_preview_render_safely() {
        let template = "deploy --env {{env}} --note {{note}}";
        let placeholders = domain::model::snippet::extract_placeholders(template).unwrap();
        assert_eq!(placeholders, vec!["env", "note"]);

        let rendered = render_snippet_entries(
            template,
            &[
                ("env".into(), "{{note}}".into()),
                ("note".into(), "release".into()),
            ],
        )
        .unwrap();
        assert_eq!(rendered, "deploy --env {{note}} --note release");

        let missing = render_snippet_entries(template, &[("env".into(), "prod".into())]);
        assert!(matches!(
            missing,
            Err(DomainError::SnippetPlaceholderMissing(_))
        ));
        assert!(domain::model::snippet::extract_placeholders("echo {{bad").is_err());
    }

    #[test]
    fn target_selection_requires_servers_only_for_batch_execution() {
        assert!(!validate_target_selection(false, 0));
        assert!(validate_target_selection(false, 1));
        assert!(validate_target_selection(true, 0));
    }

    #[test]
    fn multiline_snippet_sent_to_terminal_triggers_paste_protection() {
        let rendered =
            render_snippet_entries("cd {{dir}}\nrm -rf tmp", &[("dir".into(), "/srv".into())])
                .unwrap();
        match evaluate_paste(&rendered, true) {
            PasteDecision::PromptRequired { line_count, .. } => assert_eq!(line_count, 2),
            other => panic!("expected paste prompt, got {other:?}"),
        }
        assert_eq!(evaluate_paste(&rendered, false), PasteDecision::Allow);
        assert_eq!(evaluate_paste("uptime", true), PasteDecision::Allow);
    }

    #[test]
    fn failed_batch_helpers_identify_retryable_failures_and_ignore_removed_servers() {
        use domain::model::{KeepalivePolicy, TransportKind};

        let ok_id = ServerId::generate();
        let exit_nonzero_id = ServerId::generate();
        let timeout_id = ServerId::generate();
        let removed_id = ServerId::generate();

        let make_server = |id: ServerId, name: &str| ServerProfile {
            id,
            folder_id: None,
            name: name.into(),
            host: "10.0.0.1".into(),
            port: 22,
            username: Some("ops".into()),
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let servers = vec![
            make_server(ok_id, "ok"),
            make_server(exit_nonzero_id, "exit1"),
            make_server(timeout_id, "timeout"),
        ];
        let results = vec![
            ServerResultCard {
                server_id: ok_id,
                status: BatchExecutionStatus::Completed { exit_code: Some(0) },
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
            },
            ServerResultCard {
                server_id: exit_nonzero_id,
                status: BatchExecutionStatus::Completed { exit_code: Some(1) },
                stdout: String::new(),
                stderr: "err".into(),
                truncated: false,
            },
            ServerResultCard {
                server_id: timeout_id,
                status: BatchExecutionStatus::TimedOut,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
            },
            ServerResultCard {
                server_id: removed_id,
                status: BatchExecutionStatus::Failed {
                    error: DomainError::Validation("auth failed".into()),
                },
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
            },
        ];

        assert!(!is_failed_batch_status(&BatchExecutionStatus::Pending));
        assert!(!is_failed_batch_status(&BatchExecutionStatus::Running));
        assert!(!is_failed_batch_status(&BatchExecutionStatus::Completed {
            exit_code: Some(0)
        }));
        assert!(is_failed_batch_status(&BatchExecutionStatus::Completed {
            exit_code: Some(2)
        }));
        assert!(is_failed_batch_status(&BatchExecutionStatus::TimedOut));
        assert!(is_failed_batch_status(&BatchExecutionStatus::Cancelled));

        assert_eq!(
            failed_batch_server_ids(&results, &servers),
            vec![exit_nonzero_id, timeout_id]
        );
    }

    #[test]
    fn batch_summary_classifies_running_succeeded_partial_failed_and_cancelled() {
        let card = |status| ServerResultCard {
            server_id: ServerId::generate(),
            status,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
        };

        assert_eq!(
            classify_batch_summary(&[
                card(BatchExecutionStatus::Completed { exit_code: Some(0) }),
                card(BatchExecutionStatus::Running),
            ]),
            BatchSummaryKind::Running { done: 1, total: 2 }
        );
        assert_eq!(
            classify_batch_summary(&[card(BatchExecutionStatus::Completed { exit_code: Some(0) })]),
            BatchSummaryKind::Succeeded
        );
        assert_eq!(
            classify_batch_summary(&[card(BatchExecutionStatus::Failed {
                error: DomainError::Validation("refused".into()),
            })]),
            BatchSummaryKind::AllFailed
        );
        assert_eq!(
            classify_batch_summary(&[
                card(BatchExecutionStatus::Completed { exit_code: Some(0) }),
                card(BatchExecutionStatus::TimedOut),
            ]),
            BatchSummaryKind::PartialFailure {
                failed: 1,
                total: 2,
            }
        );
        assert_eq!(
            classify_batch_summary(&[card(BatchExecutionStatus::Cancelled)]),
            BatchSummaryKind::AllCancelled
        );
    }
}

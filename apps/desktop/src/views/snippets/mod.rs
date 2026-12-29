//! Batch snippets management, `{{var}}` preview modal, and streaming exec result cards.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use domain::DomainResult;
use domain::model::{
    BatchExecutionStatus, Folder, FolderId, ServerId, ServerProfile, Snippet, SnippetId,
};
use domain::traits::SnippetRepository;
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Subscription, Window, div, px, relative, rems,
};
use ssh::snippet::{BatchSnippetControl, BatchSnippetEvent, SnippetOutputStream, render_template};
use tokio::sync::mpsc;

use crate::app::i18n::I18n;
use crate::app::{AppServices, UiEvent};
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX, FONT_LABEL_PX, FONT_TITLE_PX,
    RADIUS_CARD, RADIUS_LG, RADIUS_MD, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
    SPACE_XXL, UiPalette,
};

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
    form: SnippetForm,
    form_open: bool,
    saving: bool,
    pending_run: Option<PendingRun>,
    active_run_id: u64,
    control: Option<BatchSnippetControl>,
    results: Vec<ServerResultCard>,
    error: Option<String>,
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

        let form = SnippetForm {
            name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(i18n.text("snippets", "name").to_string())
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
            form,
            form_open: false,
            saving: false,
            pending_run: None,
            active_run_id: 0,
            control: None,
            results: Vec::new(),
            error: None,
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

    fn handle_event(&mut self, event: ViewEvent, cx: &mut Context<Self>) {
        match event {
            ViewEvent::Loaded(Ok(mut snippets)) => {
                snippets.sort_by(|left, right| left.name.cmp(&right.name));
                self.snippets = snippets;
                self.error = None;
            }
            ViewEvent::Loaded(Err(err)) => {
                self.error = Some(err.to_string());
            }
            ViewEvent::Saved(Err(err)) => {
                self.saving = false;
                self.error = Some(err.to_string());
            }
            ViewEvent::Saved(Ok(())) => {
                self.saving = false;
                self.form_open = false;
                self.form.editing = None;
                self.error = None;
                self.reload(cx);
            }
            ViewEvent::BatchStarted { run_id, control } if run_id == self.active_run_id => {
                self.control = Some(control);
                self.error = None;
            }
            ViewEvent::BatchError { run_id, message } if run_id == self.active_run_id => {
                self.control = None;
                self.error = Some(message);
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
        self.error = None;
        cx.notify();
    }

    fn save_form(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let name = self.form.name.read(cx).value().trim().to_owned();
        let description = self.form.description.read(cx).value().trim().to_owned();
        let command = self.form.command.read(cx).value().to_string();
        if name.is_empty() || command.trim().is_empty() {
            self.error = Some(self.i18n.text("snippets", "validation_required").into());
            cx.notify();
            return;
        }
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
            self.error = Some(err.to_string());
            cx.notify();
            return;
        }
        self.saving = true;
        self.error = None;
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
            self.error = Some(self.i18n.text("snippets", "select_target").into());
            cx.notify();
            return;
        }
        let placeholders = match domain::model::snippet::extract_placeholders(&snippet.command) {
            Ok(list) => list,
            Err(err) => {
                self.error = Some(err.to_string());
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
        self.error = None;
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
                self.error = Some(err.to_string());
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
            self.error = Some(self.i18n.text("snippets", "select_target").into());
            cx.notify();
            return;
        }
        if let Some(previous) = self.control.take() {
            previous.cancel_all();
        }
        self.active_run_id = self.active_run_id.saturating_add(1);
        let run_id = self.active_run_id;
        self.results.clear();
        self.error = None;
        let runner = self.services.snippet_runner.clone();
        let events = self.events.clone();
        // Start BatchSnippetRunner inside the shared Tokio runtime because GPUI click handlers
        // have no entered Tokio context.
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let theme = cx.theme();
        let mut root = v_flex()
            .size_full()
            .px(px(SPACE_XXL))
            .pt(px(SPACE_MD))
            .pb(px(SPACE_XXL))
            .gap(px(SPACE_MD))
            .bg(palette.window)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(FONT_DISPLAY_PX))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("snippets", "title").to_string()),
                    )
                    .child(
                        Button::new("snippet-add")
                            .primary()
                            .label(self.i18n.text("snippets", "add_snippet"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_form(None, window, cx);
                            })),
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
                    .child(error.clone()),
            );
        }

        // Preview & placeholder prompt modal shown before every batch/terminal run.
        if let Some(pending) = &self.pending_run {
            let entries: Vec<(String, String)> = pending
                .inputs
                .iter()
                .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
                .collect();
            let preview = render_snippet_entries(&pending.snippet.command, &entries)
                .unwrap_or_else(|_| pending.snippet.command.clone());
            let mut card = v_flex()
                .p(rems(1.0))
                .gap(rems(0.5))
                .rounded(px(8.0))
                .border(px(1.5))
                .border_color(palette.accent)
                .bg(palette.surface_elevated)
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .child(self.i18n.text("snippets", "preview_title").to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(self.i18n.text("snippets", "preview_message").to_string()),
                );
            for (name, input) in &pending.inputs {
                card = card.child(
                    v_flex()
                        .gap(px(2.0))
                        .child(div().text_xs().child(name.clone()))
                        .child(Input::new(input)),
                );
            }
            card = card
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(RADIUS_MD))
                        .bg(palette.terminal_bg)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_CODE_PX))
                        .text_color(palette.terminal_fg)
                        .child(preview),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap(rems(0.5))
                        .child(
                            Button::new("snippet-preview-cancel")
                                .ghost()
                                .label(self.i18n.text("common", "cancel"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.pending_run = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("snippet-preview-exec")
                                .primary()
                                .label(self.i18n.text("snippets", "execute"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.execute_pending(cx);
                                })),
                        ),
                );
            return root.child(card).overflow_y_scrollbar().into_any_element();
        }

        if self.form_open {
            let mut folder_row = h_flex().gap(rems(0.35)).flex_wrap().items_center().child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.i18n.text("snippets", "folder").to_string()),
            );
            let no_folder_active = self.form.folder_id.is_none();
            folder_row = folder_row.child(
                Button::new("snippet-folder-none")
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
                    Button::new(ElementId::Name(format!("snippet-folder-{fid}").into()))
                        .label(folder.name.clone())
                        .when(active, ButtonVariants::primary)
                        .when(!active, ButtonVariants::ghost)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.form.folder_id = Some(fid);
                            cx.notify();
                        })),
                );
            }
            root = root.child(
                v_flex()
                    .p(px(SPACE_LG))
                    .gap(px(SPACE_SM))
                    .rounded(px(RADIUS_CARD))
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .bg(palette.surface)
                    .child(
                        div()
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(
                                self.i18n
                                    .text(
                                        "snippets",
                                        if self.form.editing.is_some() {
                                            "edit_snippet"
                                        } else {
                                            "add_snippet"
                                        },
                                    )
                                    .to_uppercase(),
                            ),
                    )
                    .child(Input::new(&self.form.name))
                    .child(Input::new(&self.form.description))
                    .child(Textarea::new(&self.form.command))
                    .child(Input::new(&self.form.tags))
                    .child(folder_row)
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(rems(0.5))
                            .child(
                                Button::new("snippet-form-cancel")
                                    .ghost()
                                    .label(self.i18n.text("common", "cancel"))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.form_open = false;
                                        view.form.editing = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("snippet-form-save")
                                    .primary()
                                    .disabled(self.saving)
                                    .label(self.i18n.text("common", "save"))
                                    .on_click(cx.listener(|view, _, _, cx| view.save_form(cx))),
                            ),
                    ),
            );
        }

        // Target server picker.
        let mut target_row = h_flex().gap(rems(0.35)).flex_wrap().items_center().child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(self.i18n.text("snippets", "targets").to_string()),
        );
        if self.servers.is_empty() {
            target_row = target_row.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.i18n.text("snippets", "no_servers").to_string()),
            );
        } else {
            for server in &self.servers {
                let sid = server.id;
                let selected = self.selected_targets.contains(&sid);
                target_row = target_row.child(
                    Button::new(ElementId::Name(format!("snippet-target-{sid}").into()))
                        .label(server.name.clone())
                        .when(selected, ButtonVariants::primary)
                        .when(!selected, ButtonVariants::ghost)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if !view.selected_targets.remove(&sid) {
                                view.selected_targets.insert(sid);
                            }
                            cx.notify();
                        })),
                );
            }
        }
        root = root.child(target_row);

        // Folder filter row making saved folder assignments visible and filterable.
        let mut filter_row = h_flex().gap(rems(0.35)).flex_wrap().items_center().child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(self.i18n.text("snippets", "folder").to_string()),
        );
        let all_active = self.folder_filter.is_none();
        filter_row = filter_row.child(
            Button::new("snippet-filter-all")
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
            Button::new("snippet-filter-ungrouped")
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
                Button::new(ElementId::Name(format!("snippet-filter-{fid}").into()))
                    .label(folder.name.clone())
                    .when(active, ButtonVariants::primary)
                    .when(!active, ButtonVariants::ghost)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.folder_filter = Some(Some(fid));
                        cx.notify();
                    })),
            );
        }
        root = root.child(filter_row);

        let visible_snippets: Vec<&Snippet> = self
            .snippets
            .iter()
            .filter(|snippet| match self.folder_filter {
                None => true,
                Some(None) => snippet.folder_id.is_none(),
                Some(Some(fid)) => snippet.folder_id == Some(fid),
            })
            .collect();

        // Saved snippets list inside a stripe-free `r=10px` `surface` container with dark CodeBlocks.
        if visible_snippets.is_empty() {
            root = root.child(
                div()
                    .p(px(SPACE_LG))
                    .rounded(px(RADIUS_LG))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .text_size(px(FONT_BODY_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("snippets", "empty").to_string()),
            );
        } else {
            let mut list_card = v_flex()
                .w_full()
                .rounded(px(RADIUS_LG))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .overflow_hidden();
            for snippet in visible_snippets {
                let id = snippet.id;
                let run_item = snippet.clone();
                let term_item = snippet.clone();
                let edit_item = snippet.clone();
                let folder_badge = snippet
                    .folder_id
                    .and_then(|fid| self.folders.iter().find(|folder| folder.id == fid))
                    .map(|folder| folder.name.clone());
                let mut title_row = h_flex().gap(px(6.0)).items_center().child(
                    div()
                        .text_size(px(FONT_TITLE_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.ink_primary)
                        .child(snippet.name.clone()),
                );
                if let Some(label) = folder_badge {
                    title_row = title_row.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.accent_fill)
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.accent)
                            .child(label),
                    );
                }
                list_card = list_card.child(
                    h_flex()
                        .w_full()
                        .px(px(SPACE_LG))
                        .py(px(SPACE_MD))
                        .gap(px(SPACE_MD))
                        .items_center()
                        .justify_between()
                        .border_b(px(1.0))
                        .border_color(palette.hairline)
                        .hover(move |s| s.bg(palette.row_hover))
                        .child(
                            v_flex()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .gap(px(6.0))
                                .child(title_row)
                                .child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(px(RADIUS_MD))
                                        .bg(palette.terminal_bg)
                                        .font_family("JetBrains Mono")
                                        .text_size(px(FONT_CODE_PX))
                                        .text_color(palette.terminal_fg)
                                        .child(snippet.command.clone()),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap(px(SPACE_XS))
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("snippet-run-{id}").into(),
                                    ))
                                    .primary()
                                    .label(self.i18n.text("snippets", "run"))
                                    .disabled(self.selected_targets.is_empty())
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.prepare_run(run_item.clone(), false, window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("snippet-term-{id}").into(),
                                    ))
                                    .label(self.i18n.text("snippets", "send_terminal"))
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.prepare_run(term_item.clone(), true, window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("snippet-edit-{id}").into(),
                                    ))
                                    .ghost()
                                    .label(self.i18n.text("common", "edit"))
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.open_form(Some(edit_item.clone()), window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("snippet-del-{id}").into(),
                                    ))
                                    .danger()
                                    .label(self.i18n.text("common", "delete"))
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.delete_snippet(id, cx);
                                        },
                                    )),
                                ),
                        ),
                );
            }
            root = root.child(list_card);
        }

        if !self.results.is_empty() {
            let has_active_cards = self.results.iter().any(|card| {
                matches!(
                    card.status,
                    BatchExecutionStatus::Pending | BatchExecutionStatus::Running
                )
            });
            let can_cancel_all = self.control.is_some() && has_active_cards;
            let mut results_box = v_flex().gap(rems(0.5)).child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(self.i18n.text("snippets", "results").to_string()),
                    )
                    .child(
                        Button::new("snippet-cancel-all")
                            .danger()
                            .label(self.i18n.text("snippets", "cancel_all"))
                            .disabled(!can_cancel_all)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(ctrl) = &view.control {
                                    ctrl.cancel_all();
                                }
                                cx.notify();
                            })),
                    ),
            );
            for card in &self.results {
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
                let mut item = v_flex()
                    .p(rems(0.75))
                    .gap(rems(0.25))
                    .rounded(px(6.0))
                    .border(px(1.0))
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .child(format!("{server_name} · {status_label}")),
                            )
                            .child(
                                Button::new(ElementId::Name(
                                    format!("snippet-cancel-{sid}").into(),
                                ))
                                .ghost()
                                .label(self.i18n.text("common", "cancel"))
                                .disabled(!can_cancel)
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        if let Some(ctrl) = &view.control {
                                            ctrl.cancel_server(sid);
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                if card.truncated {
                    item = item.child(
                        div()
                            .text_xs()
                            .text_color(palette.warning)
                            .child(self.i18n.text("snippets", "truncated").to_string()),
                    );
                }
                if !card.stdout.is_empty() {
                    item = item.child(
                        div()
                            .max_h(px(180.0))
                            .text_xs()
                            .child(format!(
                                "{}: {}",
                                self.i18n.text("snippets", "stdout"),
                                card.stdout
                            ))
                            .overflow_y_scrollbar(),
                    );
                }
                if !card.stderr.is_empty() {
                    item = item.child(
                        div()
                            .max_h(px(180.0))
                            .text_xs()
                            .text_color(palette.danger)
                            .child(format!(
                                "{}: {}",
                                self.i18n.text("snippets", "stderr"),
                                card.stderr
                            ))
                            .overflow_y_scrollbar(),
                    );
                }
                results_box = results_box.child(item);
            }
            root = root.child(results_box);
        }

        root.overflow_y_scrollbar().into_any_element()
    }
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
}

//! Port forwarding rules (-L, -R, -D) management view.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::model::{
    DEFAULT_FORWARD_BIND_HOST, Folder, ForwardKind, PortForwardId, PortForwardRule, ServerId,
    ServerProfile,
};
use domain::traits::PortForwardRepository;
use domain::{DomainError, DomainResult};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Window, div, px, relative, rems,
};
use ssh::forward::ForwardRuntimeState;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::app::AppServices;
use crate::app::i18n::I18n;
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX, FONT_LABEL_PX, FONT_TITLE_PX,
    RADIUS_CARD, RADIUS_LG, RADIUS_MD, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL,
    TABLE_ROW_HEIGHT_PX, UiPalette,
};

struct RuleForm {
    name: Entity<InputState>,
    bind_host: Entity<InputState>,
    bind_port: Entity<InputState>,
    target_host: Entity<InputState>,
    target_port: Entity<InputState>,
    selected_server: Option<ServerId>,
    kind: ForwardKind,
    auto_start: bool,
    editing: Option<PortForwardRule>,
}

#[derive(Debug, Clone)]
enum ForwardAction {
    Save(PortForwardRule),
    Start(PortForwardRule),
    Restart(PortForwardRule),
    Stop(PortForwardId),
    Delete(PortForwardId),
}

impl ForwardAction {
    fn id(&self) -> PortForwardId {
        match self {
            Self::Save(rule) | Self::Start(rule) | Self::Restart(rule) => rule.id,
            Self::Stop(id) | Self::Delete(id) => *id,
        }
    }

    fn exposed_rule(&self) -> Option<&PortForwardRule> {
        match self {
            Self::Save(rule) | Self::Start(rule) | Self::Restart(rule)
                if rule.is_non_loopback_bind() =>
            {
                Some(rule)
            }
            _ => None,
        }
    }
}

enum ViewEvent {
    Loaded {
        generation: u64,
        result: DomainResult<Vec<PortForwardRule>>,
    },
    States(HashMap<PortForwardId, ForwardRuntimeState>),
    Finished {
        action: ForwardAction,
        result: DomainResult<()>,
    },
}

/// Owns the forwarding rules form, persisted rule list, and live manager state.
pub struct PortForwardView {
    services: AppServices,
    i18n: I18n,
    servers: Vec<ServerProfile>,
    rules: Vec<PortForwardRule>,
    states: HashMap<PortForwardId, ForwardRuntimeState>,
    busy: HashSet<PortForwardId>,
    form: RuleForm,
    form_open: bool,
    saving: bool,
    pending_warning: Option<ForwardAction>,
    error: Option<String>,
    generation: u64,
    events: mpsc::UnboundedSender<ViewEvent>,
    status_ids: watch::Sender<Vec<PortForwardId>>,
}

impl PortForwardView {
    pub fn new(
        services: AppServices,
        i18n: I18n,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, mut incoming) = mpsc::unbounded_channel();
        let (status_ids, status_rx) = watch::channel(Vec::new());
        let manager = services.forward_manager.clone();
        let status_events = events.clone();
        services.runtime.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            loop {
                tokio::select! {
                    _ = status_events.closed() => break,
                    _ = tick.tick() => {
                        let ids = status_rx.borrow().clone();
                        let mut states = HashMap::new();
                        for id in ids {
                            states.insert(id, manager.state(id).await);
                        }
                        if status_events.send(ViewEvent::States(states)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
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

        let form = RuleForm {
            name: cx.new(|cx| InputState::new(window, cx)),
            bind_host: cx
                .new(|cx| InputState::new(window, cx).default_value(DEFAULT_FORWARD_BIND_HOST)),
            bind_port: cx.new(|cx| InputState::new(window, cx)),
            target_host: cx.new(|cx| InputState::new(window, cx)),
            target_port: cx.new(|cx| InputState::new(window, cx)),
            selected_server: None,
            kind: ForwardKind::Local,
            auto_start: false,
            editing: None,
        };
        let mut view = Self {
            services,
            i18n,
            servers: Vec::new(),
            rules: Vec::new(),
            states: HashMap::new(),
            busy: HashSet::new(),
            form,
            form_open: false,
            saving: false,
            pending_warning: None,
            error: None,
            generation: 0,
            events,
            status_ids,
        };
        view.reload(cx);
        view
    }

    pub fn set_context(
        &mut self,
        servers: &[ServerProfile],
        _folders: &[Folder],
        i18n: &I18n,
        cx: &mut Context<Self>,
    ) {
        let servers_changed = self.servers != servers;
        let locale_changed =
            self.i18n.text("port_forward", "title") != i18n.text("port_forward", "title");
        if servers_changed {
            self.servers = servers.to_vec();
            if self
                .form
                .selected_server
                .is_none_or(|id| !servers.iter().any(|server| server.id == id))
            {
                self.form.selected_server = servers.first().map(|server| server.id);
            }
            self.reload(cx);
        }
        if locale_changed {
            self.i18n = i18n.clone();
            cx.notify();
        }
    }

    pub fn reload(&mut self, _cx: &mut Context<Self>) {
        self.generation = self.generation.saturating_add(1);
        let generation = self.generation;
        let repository = self.services.forwards.clone();
        let events = self.events.clone();
        self.services.runtime.spawn(async move {
            let result = repository.list().await;
            if events
                .send(ViewEvent::Loaded { generation, result })
                .is_err()
            {
                tracing::debug!("forwarding view closed before reload completed");
            }
        });
    }

    fn handle_event(&mut self, event: ViewEvent, cx: &mut Context<Self>) {
        match event {
            ViewEvent::Loaded { generation, result } if generation == self.generation => {
                match result {
                    Ok(mut rules) => {
                        rules.sort_by(|left, right| {
                            left.name
                                .cmp(&right.name)
                                .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
                        });
                        self.status_ids
                            .send_replace(rules.iter().map(|rule| rule.id).collect());
                        self.rules = rules;
                        cx.notify();
                    }
                    Err(error) => self.show_error(error, cx),
                }
            }
            ViewEvent::Loaded { .. } => {}
            ViewEvent::States(states) => {
                if self.states != states {
                    self.states = states;
                    cx.notify();
                }
            }
            ViewEvent::Finished { action, result } => {
                self.busy.remove(&action.id());
                if matches!(action, ForwardAction::Save(_)) {
                    self.saving = false;
                }
                match result {
                    Ok(()) => {
                        if matches!(action, ForwardAction::Save(_)) {
                            self.form_open = false;
                            self.form.editing = None;
                        }
                        self.reload(cx);
                    }
                    Err(error) => self.show_error(error, cx),
                }
                cx.notify();
            }
        }
    }

    fn show_error(&mut self, error: DomainError, cx: &mut Context<Self>) {
        self.error = Some(error.to_string());
        cx.notify();
    }

    fn open_form(
        &mut self,
        rule: Option<PortForwardRule>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving {
            return;
        }
        let server = rule
            .as_ref()
            .map(|rule| rule.server_id)
            .or_else(|| self.servers.first().map(|server| server.id));
        self.form.selected_server = server;
        self.form.kind = rule.as_ref().map_or(ForwardKind::Local, |rule| rule.kind);
        self.form.auto_start = rule.as_ref().is_some_and(|rule| rule.auto_start_on_connect);
        self.form.name.update(cx, |input, cx| {
            input.set_value(
                rule.as_ref().map_or("", |rule| rule.name.as_str()),
                window,
                cx,
            )
        });
        self.form.bind_host.update(cx, |input, cx| {
            input.set_value(
                rule.as_ref()
                    .map_or(DEFAULT_FORWARD_BIND_HOST, |rule| rule.bind_host.as_str()),
                window,
                cx,
            )
        });
        self.form.bind_port.update(cx, |input, cx| {
            input.set_value(
                rule.as_ref()
                    .map_or(String::new(), |rule| rule.bind_port.to_string()),
                window,
                cx,
            )
        });
        self.form.target_host.update(cx, |input, cx| {
            input.set_value(
                rule.as_ref()
                    .and_then(|rule| rule.target_host.as_deref())
                    .unwrap_or_default(),
                window,
                cx,
            )
        });
        self.form.target_port.update(cx, |input, cx| {
            input.set_value(
                rule.as_ref()
                    .and_then(|rule| rule.target_port)
                    .map_or(String::new(), |port| port.to_string()),
                window,
                cx,
            )
        });
        self.form.editing = rule;
        self.form_open = true;
        self.error = None;
        cx.notify();
    }

    fn submit_form(&mut self, cx: &mut Context<Self>) {
        let result = self.build_rule(cx);
        match result {
            Ok(rule) => self.request(ForwardAction::Save(rule), cx),
            Err(error) => self.show_error(error, cx),
        }
    }

    fn build_rule(&self, cx: &Context<Self>) -> DomainResult<PortForwardRule> {
        let server_id = self
            .form
            .selected_server
            .filter(|id| self.servers.iter().any(|server| server.id == *id))
            .ok_or_else(|| {
                DomainError::Validation(self.i18n.text("port_forward", "select_server").into())
            })?;
        let parse_port = |value: &str| -> DomainResult<u16> {
            value
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or_else(|| {
                    DomainError::Validation(self.i18n.text("port_forward", "invalid_port").into())
                })
        };
        let dynamic = self.form.kind == ForwardKind::DynamicSocks5;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        let rule = PortForwardRule {
            id: self
                .form
                .editing
                .as_ref()
                .map_or_else(PortForwardId::generate, |rule| rule.id),
            server_id,
            name: self.form.name.read(cx).value().trim().to_owned(),
            kind: self.form.kind,
            bind_host: self.form.bind_host.read(cx).value().trim().to_owned(),
            bind_port: parse_port(self.form.bind_port.read(cx).value().as_ref())?,
            target_host: if dynamic {
                None
            } else {
                Some(self.form.target_host.read(cx).value().trim().to_owned())
            },
            target_port: if dynamic {
                None
            } else {
                Some(parse_port(self.form.target_port.read(cx).value().as_ref())?)
            },
            auto_start_on_connect: self.form.auto_start,
            created_at_ms: self
                .form
                .editing
                .as_ref()
                .map_or(now, |rule| rule.created_at_ms),
            updated_at_ms: now,
        };
        rule.validate()?;
        Ok(rule)
    }

    fn request(&mut self, action: ForwardAction, cx: &mut Context<Self>) {
        if self.pending_warning.is_some() || self.busy.contains(&action.id()) {
            return;
        }
        self.error = None;
        if action.exposed_rule().is_some() {
            self.pending_warning = Some(action);
            cx.notify();
        } else {
            self.dispatch(action, false, cx);
        }
    }

    fn confirm_warning(&mut self, cx: &mut Context<Self>) {
        if let Some(action) = self.pending_warning.take() {
            self.dispatch(action, true, cx);
        }
    }

    fn dispatch(
        &mut self,
        action: ForwardAction,
        allow_non_loopback: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.busy.insert(action.id()) {
            return;
        }
        if matches!(action, ForwardAction::Save(_)) {
            self.saving = true;
        }
        let repository = self.services.forwards.clone();
        let manager = self.services.forward_manager.clone();
        let events = self.events.clone();
        self.services.runtime.spawn(async move {
            let result = async {
                match &action {
                    ForwardAction::Save(rule) => {
                        if rule.is_non_loopback_bind() && !allow_non_loopback {
                            return Err(DomainError::Validation(
                                "non-loopback bind requires confirmation".into(),
                            ));
                        }
                        // A running listener still represents the previous rule. Stop
                        // it before changing the persisted configuration.
                        if matches!(
                            manager.state(rule.id).await,
                            ForwardRuntimeState::Starting | ForwardRuntimeState::Active { .. }
                        ) {
                            manager.stop(rule.id).await?;
                        }
                        repository.save(rule).await
                    }
                    ForwardAction::Start(rule) => {
                        manager
                            .start(rule.clone(), allow_non_loopback, CancellationToken::new())
                            .await
                    }
                    ForwardAction::Restart(rule) => {
                        manager
                            .restart(rule.clone(), allow_non_loopback, CancellationToken::new())
                            .await
                    }
                    ForwardAction::Stop(id) => manager.stop(*id).await,
                    ForwardAction::Delete(id) => {
                        if matches!(
                            manager.state(*id).await,
                            ForwardRuntimeState::Starting | ForwardRuntimeState::Active { .. }
                        ) {
                            manager.stop(*id).await?;
                        }
                        repository.delete(*id).await
                    }
                }
            }
            .await;
            if events.send(ViewEvent::Finished { action, result }).is_err() {
                tracing::debug!("forwarding view closed before action completed");
            }
        });
        cx.notify();
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let mut server_options = h_flex().gap(rems(0.5)).flex_wrap();
        for server in &self.servers {
            let id = server.id;
            let button = Button::new(ElementId::Name(format!("forward-server-{id}").into()))
                .label(server.name.clone());
            let button = if self.form.selected_server == Some(id) {
                button.primary()
            } else {
                button.ghost()
            };
            server_options =
                server_options.child(button.on_click(cx.listener(move |view, _, _, cx| {
                    view.form.selected_server = Some(id);
                    cx.notify();
                })));
        }
        if self.servers.is_empty() {
            server_options = server_options.child(
                div()
                    .text_sm()
                    .text_color(muted_foreground)
                    .child(self.i18n.text("port_forward", "no_servers").to_owned()),
            );
        }
        let mut kinds = h_flex().gap(rems(0.5)).flex_wrap();
        for (kind, key) in [
            (ForwardKind::Local, "local"),
            (ForwardKind::Remote, "remote"),
            (ForwardKind::DynamicSocks5, "dynamic"),
        ] {
            let button = Button::new(ElementId::Name(
                format!("forward-kind-{}", kind.as_str()).into(),
            ))
            .label(self.i18n.text("port_forward", key));
            let button = if self.form.kind == kind {
                button.primary()
            } else {
                button.ghost()
            };
            kinds = kinds.child(button.on_click(cx.listener(move |view, _, _, cx| {
                view.form.kind = kind;
                cx.notify();
            })));
        }
        let palette = UiPalette::of(cx);
        let mut card = v_flex()
            .gap(px(SPACE_MD))
            .p(px(SPACE_LG))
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
                                "port_forward",
                                if self.form.editing.is_some() {
                                    "edit_rule"
                                } else {
                                    "add_rule"
                                },
                            )
                            .to_uppercase(),
                    ),
            )
            .child(input_field(
                self.i18n.text("port_forward", "name"),
                &self.form.name,
                cx,
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child(self.i18n.text("port_forward", "server").to_owned()),
            )
            .child(server_options)
            .child(kinds)
            .child(
                h_flex()
                    .gap(rems(0.75))
                    .child(input_field(
                        self.i18n.text("port_forward", "bind_host"),
                        &self.form.bind_host,
                        cx,
                    ))
                    .child(input_field(
                        self.i18n.text("port_forward", "bind_port"),
                        &self.form.bind_port,
                        cx,
                    )),
            );
        if self.form.kind != ForwardKind::DynamicSocks5 {
            card = card.child(
                h_flex()
                    .gap(rems(0.75))
                    .child(input_field(
                        self.i18n.text("port_forward", "target_host"),
                        &self.form.target_host,
                        cx,
                    ))
                    .child(input_field(
                        self.i18n.text("port_forward", "target_port"),
                        &self.form.target_port,
                        cx,
                    )),
            );
        }
        let auto_button =
            Button::new("forward-auto-start").label(self.i18n.text("port_forward", "auto_start"));
        let auto_button = if self.form.auto_start {
            auto_button.primary()
        } else {
            auto_button.ghost()
        };
        card.child(auto_button.on_click(cx.listener(|view, _, _, cx| {
            view.form.auto_start = !view.form.auto_start;
            cx.notify();
        })))
        .child(
            h_flex()
                .justify_end()
                .gap(rems(0.5))
                .child(
                    Button::new("forward-form-cancel")
                        .label(self.i18n.text("common", "cancel"))
                        .disabled(self.saving)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.form_open = false;
                            view.form.editing = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("forward-form-save")
                        .primary()
                        .label(self.i18n.text("common", "save"))
                        .disabled(self.saving || self.servers.is_empty())
                        .on_click(cx.listener(|view, _, _, cx| view.submit_form(cx))),
                ),
        )
    }

    fn render_rule(&self, rule: &PortForwardRule, cx: &mut Context<Self>) -> impl IntoElement {
        let id = rule.id;
        let busy = self.busy.contains(&id);
        let state = self
            .states
            .get(&id)
            .cloned()
            .unwrap_or(ForwardRuntimeState::Stopped);
        let (status, running) = match state {
            ForwardRuntimeState::Stopped => {
                (self.i18n.text("port_forward", "stopped").to_owned(), false)
            }
            ForwardRuntimeState::Starting => {
                (self.i18n.text("port_forward", "starting").to_owned(), true)
            }
            ForwardRuntimeState::Active { active_connections } => (
                self.i18n.format(
                    "port_forward",
                    "active",
                    &[("count", &active_connections.to_string())],
                ),
                true,
            ),
            ForwardRuntimeState::Disconnected { reason } => (
                self.i18n
                    .format("port_forward", "disconnected", &[("reason", &reason)]),
                false,
            ),
        };
        let kind = self.i18n.text(
            "port_forward",
            match rule.kind {
                ForwardKind::Local => "local",
                ForwardKind::Remote => "remote",
                ForwardKind::DynamicSocks5 => "dynamic",
            },
        );
        let destination = match (&rule.target_host, rule.target_port) {
            (Some(host), Some(port)) => format!(" → {host}:{port}"),
            _ => String::new(),
        };
        let palette = UiPalette::of(cx);
        let mut details = v_flex()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(FONT_TITLE_PX))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.ink_primary)
                    .child(rule.name.clone()),
            )
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_CODE_PX))
                    .text_color(palette.ink_secondary)
                    .child(format!(
                        "{kind} · {}:{}{destination}",
                        rule.bind_host, rule.bind_port
                    )),
            )
            .child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(if running {
                        palette.success
                    } else {
                        palette.ink_tertiary
                    })
                    .child(status),
            );
        if rule.is_non_loopback_bind() {
            details = details.child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.warning)
                    .child(self.i18n.text("port_forward", "exposed").to_owned()),
            );
        }
        if rule.auto_start_on_connect {
            details = details.child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_tertiary)
                    .child(self.i18n.text("port_forward", "auto_start").to_owned()),
            );
        }
        let start_rule = rule.clone();
        let restart_rule = rule.clone();
        let edit_rule = rule.clone();
        let actions = h_flex()
            .gap(rems(0.25))
            .flex_wrap()
            .child(
                Button::new(ElementId::Name(format!("forward-start-{id}").into()))
                    .primary()
                    .label(self.i18n.text("port_forward", "start"))
                    .disabled(busy || running)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.request(ForwardAction::Start(start_rule.clone()), cx)
                    })),
            )
            .child(
                Button::new(ElementId::Name(format!("forward-stop-{id}").into()))
                    .label(self.i18n.text("port_forward", "stop"))
                    .disabled(!running)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        // A start in progress can be cancelled by the explicit stop action.
                        if view.busy.contains(&id) {
                            let manager = view.services.forward_manager.clone();
                            let events = view.events.clone();
                            view.services.runtime.spawn(async move {
                                let result = manager.stop(id).await;
                                if events
                                    .send(ViewEvent::Finished {
                                        action: ForwardAction::Stop(id),
                                        result,
                                    })
                                    .is_err()
                                {
                                    tracing::debug!("forwarding view closed before stop completed");
                                }
                            });
                        } else {
                            view.request(ForwardAction::Stop(id), cx);
                        }
                    })),
            )
            .child(
                Button::new(ElementId::Name(format!("forward-restart-{id}").into()))
                    .label(self.i18n.text("port_forward", "restart"))
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.request(ForwardAction::Restart(restart_rule.clone()), cx)
                    })),
            )
            .child(
                Button::new(ElementId::Name(format!("forward-edit-{id}").into()))
                    .ghost()
                    .label(self.i18n.text("common", "edit"))
                    .disabled(busy || self.saving)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_form(Some(edit_rule.clone()), window, cx)
                    })),
            )
            .child(
                Button::new(ElementId::Name(format!("forward-delete-{id}").into()))
                    .danger()
                    .label(self.i18n.text("common", "delete"))
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.request(ForwardAction::Delete(id), cx)
                    })),
            );
        h_flex()
            .w_full()
            .min_h(px(TABLE_ROW_HEIGHT_PX + 16.0))
            .px(px(SPACE_LG))
            .py(px(SPACE_SM))
            .gap(px(SPACE_MD))
            .items_center()
            .justify_between()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .hover(move |s| s.bg(palette.row_hover))
            .child(details)
            .child(actions)
    }

    fn render_warning(&self, rule: &PortForwardRule, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        v_flex()
            .p(rems(1.0))
            .gap(rems(0.5))
            .border(px(2.0))
            .border_color(palette.warning)
            .rounded(px(8.0))
            .bg(palette.surface_elevated)
            .child(
                div()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .child(self.i18n.text("port_forward", "warning_title").to_owned()),
            )
            .child(div().text_sm().child(self.i18n.format(
                "port_forward",
                "warning_message",
                &[("address", &format!("{}:{}", rule.bind_host, rule.bind_port))],
            )))
            .child(
                h_flex()
                    .justify_end()
                    .gap(rems(0.5))
                    .child(
                        Button::new("forward-warning-cancel")
                            .label(self.i18n.text("common", "cancel"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.pending_warning = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("forward-warning-confirm")
                            .danger()
                            .label(self.i18n.text("port_forward", "confirm"))
                            .on_click(cx.listener(|view, _, _, cx| view.confirm_warning(cx))),
                    ),
            )
    }
}

fn input_field(
    label: &str,
    input: &Entity<InputState>,
    cx: &Context<PortForwardView>,
) -> impl IntoElement {
    v_flex()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .gap(rems(0.25))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.to_owned()),
        )
        .child(Input::new(input))
}

impl Render for PortForwardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let mut root = v_flex()
            .size_full()
            .px(px(SPACE_XXL))
            .pt(px(SPACE_MD))
            .pb(px(SPACE_XXL))
            .gap(px(SPACE_LG))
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
                            .child(self.i18n.text("port_forward", "title").to_owned()),
                    )
                    .child(
                        h_flex()
                            .gap(px(SPACE_SM))
                            .child(
                                Button::new("forward-refresh")
                                    .ghost()
                                    .label(self.i18n.text("port_forward", "refresh"))
                                    .on_click(cx.listener(|view, _, _, cx| view.reload(cx))),
                            )
                            .child(
                                Button::new("forward-add")
                                    .primary()
                                    .label(self.i18n.text("port_forward", "add_rule"))
                                    .disabled(self.servers.is_empty() || self.saving)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.open_form(None, window, cx)
                                    })),
                            ),
                    ),
            );
        if let Some(error) = &self.error {
            root = root.child(
                div()
                    .border(px(1.0))
                    .border_color(palette.danger)
                    .rounded(px(RADIUS_MD))
                    .bg(palette.surface)
                    .px(px(SPACE_MD))
                    .py(px(SPACE_SM))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.danger)
                    .child(error.clone()),
            );
        }
        if let Some(action) = &self.pending_warning
            && let Some(rule) = action.exposed_rule()
        {
            return root
                .child(self.render_warning(rule, cx))
                .overflow_y_scrollbar()
                .into_any_element();
        }
        if self.form_open {
            root = root.child(self.render_form(cx));
        }
        if self.rules.is_empty() {
            root = root.child(
                div()
                    .p(px(SPACE_LG))
                    .rounded(px(RADIUS_LG))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .text_size(px(FONT_BODY_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("port_forward", "empty").to_owned()),
            );
        }
        let mut server_ids: Vec<_> = self.rules.iter().map(|rule| rule.server_id).collect();
        server_ids.sort_by_key(|id| {
            self.servers
                .iter()
                .find(|server| server.id == *id)
                .map_or(String::new(), |server| server.name.clone())
        });
        let mut seen = HashSet::new();
        for id in server_ids.into_iter().filter(|id| seen.insert(*id)) {
            let name = self
                .servers
                .iter()
                .find(|server| server.id == id)
                .map_or_else(
                    || self.i18n.text("port_forward", "unknown_server").to_owned(),
                    |server| server.name.clone(),
                );
            let mut group_table = v_flex()
                .w_full()
                .rounded(px(RADIUS_LG))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .overflow_hidden();
            for rule in self.rules.iter().filter(|rule| rule.server_id == id) {
                group_table = group_table.child(self.render_rule(rule, cx));
            }
            root = root.child(
                v_flex()
                    .w_full()
                    .gap(px(SPACE_XS + 2.0))
                    .child(
                        div()
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(name.to_uppercase()),
                    )
                    .child(group_table),
            );
        }
        root.overflow_y_scrollbar().into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_is_required_for_every_exposed_save_start_or_restart() {
        let rule = PortForwardRule {
            id: PortForwardId::generate(),
            server_id: ServerId::generate(),
            name: "test".into(),
            kind: ForwardKind::DynamicSocks5,
            bind_host: "0.0.0.0".into(),
            bind_port: 1080,
            target_host: None,
            target_port: None,
            auto_start_on_connect: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        for action in [
            ForwardAction::Save(rule.clone()),
            ForwardAction::Start(rule.clone()),
            ForwardAction::Restart(rule.clone()),
        ] {
            assert!(action.exposed_rule().is_some());
        }
        assert!(ForwardAction::Stop(rule.id).exposed_rule().is_none());
        assert!(ForwardAction::Delete(rule.id).exposed_rule().is_none());
        let mut loopback = rule;
        loopback.bind_host = DEFAULT_FORWARD_BIND_HOST.into();
        assert!(ForwardAction::Start(loopback).exposed_rule().is_none());
    }
}

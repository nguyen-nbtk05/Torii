//! Port forwarding rules (-L, -R, -D) management view.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::model::{
    DEFAULT_FORWARD_BIND_HOST, Folder, ForwardKind, PortForwardId, PortForwardRule, ServerId,
    ServerProfile,
};
use domain::traits::PortForwardRepository;
use domain::{DomainError, DomainResult};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px,
    relative, rems,
};
use ssh::forward::ForwardRuntimeState;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::app::i18n::I18n;
use crate::app::state::ToastTone;
use crate::app::{AppServices, UiEvent};
use crate::components::ui::{inset_hairline, soft_badge, ui_icon};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX,
    FONT_LABEL_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_PILL, RADIUS_SM, SPACE_LG,
    SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette,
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
        let tone = match error {
            DomainError::Validation(_) => ToastTone::Warning,
            _ => ToastTone::Error,
        };
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast {
                tone,
                message: error.to_string(),
            })
            .is_err()
        {
            tracing::debug!("UI channel closed before port forward error toast was delivered");
        }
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

    fn render_form_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let mut server_options = h_flex().gap(px(SPACE_XS)).flex_wrap();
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
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("port_forward", "no_servers").to_owned()),
            );
        }
        let mut kinds = h_flex().gap(px(SPACE_XS)).flex_wrap();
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
        let title = self
            .i18n
            .text(
                "port_forward",
                if self.form.editing.is_some() {
                    "edit_rule"
                } else {
                    "add_rule"
                },
            )
            .to_owned();
        let mut body = v_flex()
            .w_full()
            .p(px(SPACE_LG))
            .gap(px(SPACE_MD))
            .child(input_field(
                self.i18n.text("port_forward", "name"),
                &self.form.name,
                cx,
            ))
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(self.i18n.text("port_forward", "server").to_owned()),
                    )
                    .child(server_options),
            )
            .child(kinds)
            .child(
                h_flex()
                    .gap(px(SPACE_SM))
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
            body = body.child(
                h_flex()
                    .gap(px(SPACE_SM))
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
        body = body
            .child(auto_button.on_click(cx.listener(|view, _, _, cx| {
                view.form.auto_start = !view.form.auto_start;
                cx.notify();
            })))
            .child(
                h_flex()
                    .pt(px(SPACE_XS))
                    .justify_end()
                    .gap(px(SPACE_SM))
                    .child(
                        Button::new("forward-form-cancel")
                            .ghost()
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
            );

        div()
            .id("forward-form-scrim")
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
                    if !view.saving {
                        view.form_open = false;
                        view.form.editing = None;
                        cx.notify();
                    }
                }),
            )
            .child(
                v_flex()
                    .id("forward-form-panel")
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
                                    .child(title),
                            )
                            .child(
                                div()
                                    .id("forward-form-close")
                                    .w(px(28.0))
                                    .h(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(RADIUS_PILL))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.row_hover))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        if !view.saving {
                                            view.form_open = false;
                                            view.form.editing = None;
                                            cx.notify();
                                        }
                                    }))
                                    .child(ui_icon(IconName::X, 15.0, palette.ink_secondary)),
                            ),
                    )
                    .child(body),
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
        let palette = UiPalette::of(cx);
        let (status, running, status_color) = match state {
            ForwardRuntimeState::Stopped => (
                self.i18n.text("port_forward", "stopped").to_owned(),
                false,
                palette.ink_tertiary,
            ),
            ForwardRuntimeState::Starting => (
                self.i18n.text("port_forward", "starting").to_owned(),
                true,
                palette.warning,
            ),
            ForwardRuntimeState::Active { active_connections } => (
                self.i18n.format(
                    "port_forward",
                    "active",
                    &[("count", &active_connections.to_string())],
                ),
                true,
                palette.success,
            ),
            ForwardRuntimeState::Disconnected { reason } => (
                self.i18n
                    .format("port_forward", "disconnected", &[("reason", &reason)]),
                false,
                palette.danger,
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
        let server_name = self
            .servers
            .iter()
            .find(|server| server.id == rule.server_id)
            .map_or_else(
                || self.i18n.text("port_forward", "unknown_server").to_owned(),
                |server| server.name.clone(),
            );
        let bind_addr = format!("{}:{}", rule.bind_host, rule.bind_port);
        let target_addr = match (&rule.target_host, rule.target_port) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            _ => String::new(),
        };
        let route_summary = match rule.kind {
            ForwardKind::Local => self.i18n.format(
                "port_forward",
                "route_local",
                &[
                    ("bind", &bind_addr),
                    ("server", &server_name),
                    ("target", &target_addr),
                ],
            ),
            ForwardKind::Remote => self.i18n.format(
                "port_forward",
                "route_remote",
                &[
                    ("server", &server_name),
                    ("bind", &bind_addr),
                    ("target", &target_addr),
                ],
            ),
            ForwardKind::DynamicSocks5 => self.i18n.format(
                "port_forward",
                "route_dynamic",
                &[("bind", &bind_addr), ("server", &server_name)],
            ),
        };
        let mut header_row = h_flex()
            .gap(px(8.0))
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(status_color),
            )
            .child(
                div()
                    .text_size(px(FONT_TITLE_PX + 0.5))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.ink_primary)
                    .child(rule.name.clone()),
            )
            .child(soft_badge(
                kind.to_string(),
                palette.accent,
                palette.accent_fill,
            ));
        if rule.is_non_loopback_bind() {
            header_row = header_row.child(soft_badge(
                self.i18n.text("port_forward", "exposed").to_owned(),
                palette.warning,
                palette.warning.opacity(0.16),
            ));
        }

        let mut details = v_flex()
            .gap(px(3.0))
            .child(header_row)
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_CODE_PX))
                    .text_color(palette.ink_secondary)
                    .child(route_summary),
            )
            .child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(status_color)
                    .child(status),
            );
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
            .gap(px(6.0))
            .items_center()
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
                    .ghost()
                    .label(self.i18n.text("port_forward", "stop"))
                    .disabled(!running)
                    .on_click(cx.listener(move |view, _, _, cx| {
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
                    .ghost()
                    .label(self.i18n.text("port_forward", "restart"))
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.request(ForwardAction::Restart(restart_rule.clone()), cx)
                    })),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("forward-edit-{id}").into()))
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.control_fill))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if !view.busy.contains(&id) && !view.saving {
                            view.open_form(Some(edit_rule.clone()), window, cx);
                        }
                    }))
                    .child(ui_icon(IconName::Pencil, 13.0, palette.ink_secondary)),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("forward-delete-{id}").into()))
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.control_fill))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.busy.contains(&id) {
                            view.request(ForwardAction::Delete(id), cx);
                        }
                    }))
                    .child(ui_icon(IconName::Trash, 13.0, palette.danger)),
            );
        h_flex()
            .w_full()
            .min_h(px(62.0))
            .px(px(18.0))
            .py(px(10.0))
            .gap(px(SPACE_MD))
            .items_center()
            .justify_between()
            .hover(move |s| s.bg(palette.row_hover))
            .child(details)
            .child(actions)
    }

    fn render_warning_modal(
        &self,
        rule: &PortForwardRule,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        div()
            .id("forward-warning-scrim")
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .bg(palette.modal_scrim)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(460.0))
                    .p(px(SPACE_LG))
                    .gap(px(SPACE_MD))
                    .rounded(px(RADIUS_CARD))
                    .bg(palette.surface_elevated)
                    .border(px(1.5))
                    .border_color(palette.warning)
                    .shadow(palette.modal_shadow())
                    .child(
                        div()
                            .text_size(px(FONT_TITLE_PX + 2.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("port_forward", "warning_title").to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_secondary)
                            .child(self.i18n.format(
                                "port_forward",
                                "warning_message",
                                &[("address", &format!("{}:{}", rule.bind_host, rule.bind_port))],
                            )),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(SPACE_SM))
                            .child(
                                Button::new("forward-warning-cancel")
                                    .ghost()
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
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.confirm_warning(cx);
                                    })),
                            ),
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
        let can_add = !self.servers.is_empty() && !self.saving;

        // 1. Top floating pill bar: [Refresh] [+ Add Rule]
        let top_bar = h_flex()
            .w_full()
            .h(px(TOP_BAR_HEIGHT_PX))
            .px(px(PAGE_PADDING_X_PX))
            .gap(px(10.0))
            .items_center()
            .justify_end()
            .flex_none()
            .child(
                h_flex()
                    .id("forward-refresh")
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
                    .on_click(cx.listener(|view, _, _, cx| view.reload(cx)))
                    .child(ui_icon(IconName::RefreshCw, 13.0, palette.ink_secondary))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX - 0.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("port_forward", "refresh").to_owned()),
                    ),
            )
            .child(
                h_flex()
                    .id("forward-add")
                    .h(px(FLOATING_PILL_HEIGHT_PX))
                    .px(px(14.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(if can_add {
                        palette.accent
                    } else {
                        palette.accent_muted
                    })
                    .shadow(palette.pill_shadow())
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| {
                        if !view.servers.is_empty() && !view.saving {
                            view.open_form(None, window, cx);
                        }
                    }))
                    .child(ui_icon(IconName::Plus, 14.0, palette.on_accent))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX - 0.5))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.on_accent)
                            .child(self.i18n.text("port_forward", "add_rule").to_owned()),
                    ),
            );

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
                    .child(self.i18n.text("port_forward", "title").to_owned()),
            );

        if self.rules.is_empty() {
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
                    .child(ui_icon(
                        IconName::ArrowLeftRight,
                        28.0,
                        palette.ink_tertiary,
                    ))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_secondary)
                            .child(self.i18n.text("port_forward", "empty").to_owned()),
                    ),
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
                .rounded(px(RADIUS_CARD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.card_shadow())
                .overflow_hidden();
            for (idx, rule) in self
                .rules
                .iter()
                .filter(|rule| rule.server_id == id)
                .enumerate()
            {
                if idx > 0 {
                    group_table = group_table.child(inset_hairline(palette));
                }
                group_table = group_table.child(self.render_rule(rule, cx));
            }
            body = body.child(
                v_flex()
                    .w_full()
                    .gap(px(6.0))
                    .child(
                        div()
                            .px(px(4.0))
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(name.to_uppercase()),
                    )
                    .child(group_table),
            );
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

impl PortForwardView {
    /// Dismiss any open Port Forward modal on `Esc` and return whether one was closed.
    pub fn dismiss_modals(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_warning.take().is_some() {
            cx.notify();
            return true;
        }
        if self.form_open && !self.saving {
            self.form_open = false;
            self.form.editing = None;
            cx.notify();
            return true;
        }
        false
    }

    /// Render any active Port Forward modal so `ToriiApp` mounts it across the full window shell.
    pub fn render_modals(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(action) = &self.pending_warning
            && let Some(rule) = action.exposed_rule()
        {
            return Some(self.render_warning_modal(rule, cx).into_any_element());
        }
        if self.form_open {
            return Some(self.render_form_modal(cx).into_any_element());
        }
        None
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

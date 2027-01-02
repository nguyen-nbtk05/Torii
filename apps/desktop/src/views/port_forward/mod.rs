//! Port forwarding rules (-L, -R, -D) management view.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::model::{
    DEFAULT_FORWARD_BIND_HOST, Folder, ForwardKind, Identity, PortForwardId, PortForwardRule,
    ServerId, ServerProfile,
};
use domain::traits::PortForwardRepository;
use domain::{DomainError, DomainResult};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, Context, ElementId, Entity, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px, relative, rems,
};
use ssh::forward::ForwardRuntimeState;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::app::i18n::I18n;
use crate::app::state::{NavSection, ToastTone};
use crate::app::{AppServices, UiEvent};
use crate::components::PrivacyRedactionLevel;
use crate::components::ui::{
    inset_hairline, primary_pill_button, soft_badge, ui_button, ui_button_enabled, ui_icon,
};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX,
    FONT_LABEL_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_MD, RADIUS_PILL,
    RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette,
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
    redaction: PrivacyRedactionLevel,
    servers: Vec<ServerProfile>,
    identities: Vec<Identity>,
    rules: Vec<PortForwardRule>,
    states: HashMap<PortForwardId, ForwardRuntimeState>,
    busy: HashSet<PortForwardId>,
    form: RuleForm,
    _form_subs: Vec<Subscription>,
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
        let form_subs = [
            &form.bind_host,
            &form.bind_port,
            &form.target_host,
            &form.target_port,
        ]
        .into_iter()
        .map(|input| {
            cx.subscribe(input, |_view, _entity, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
        })
        .collect();
        let mut view = Self {
            services,
            i18n,
            redaction: PrivacyRedactionLevel::Off,
            servers: Vec::new(),
            identities: Vec::new(),
            rules: Vec::new(),
            states: HashMap::new(),
            busy: HashSet::new(),
            form,
            _form_subs: form_subs,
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

    pub fn set_privacy_redaction(
        &mut self,
        redaction: PrivacyRedactionLevel,
        cx: &mut Context<Self>,
    ) {
        if self.redaction != redaction {
            self.redaction = redaction;
            cx.notify();
        }
    }

    pub fn set_context(
        &mut self,
        servers: &[ServerProfile],
        _folders: &[Folder],
        identities: &[Identity],
        redaction: PrivacyRedactionLevel,
        i18n: &I18n,
        cx: &mut Context<Self>,
    ) {
        let servers_changed = self.servers != servers;
        let identities_changed = self.identities != identities;
        let locale_changed =
            self.i18n.text("port_forward", "title") != i18n.text("port_forward", "title");
        let redaction_changed = self.redaction != redaction;
        self.redaction = redaction;
        if identities_changed {
            self.identities = identities.to_vec();
        }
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
        } else if redaction_changed || identities_changed {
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

    fn open_duplicate_form(
        &mut self,
        source: &PortForwardRule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving {
            return;
        }
        let copy_name = format_duplicated_rule_name(
            &source.name,
            self.i18n.text("port_forward", "copy_suffix"),
        );
        self.form.selected_server = Some(source.server_id);
        self.form.kind = source.kind;
        self.form.auto_start = source.auto_start_on_connect;
        self.form
            .name
            .update(cx, |input, cx| input.set_value(copy_name, window, cx));
        self.form.bind_host.update(cx, |input, cx| {
            input.set_value(source.bind_host.as_str(), window, cx)
        });
        self.form.bind_port.update(cx, |input, cx| {
            input.set_value(source.bind_port.to_string(), window, cx)
        });
        self.form.target_host.update(cx, |input, cx| {
            input.set_value(
                source.target_host.as_deref().unwrap_or_default(),
                window,
                cx,
            )
        });
        self.form.target_port.update(cx, |input, cx| {
            input.set_value(
                source
                    .target_port
                    .map_or(String::new(), |port| port.to_string()),
                window,
                cx,
            )
        });
        // Keep `editing = None` so submitting creates a brand-new persisted rule ID.
        self.form.editing = None;
        self.form_open = true;
        cx.notify();
    }

    fn copy_ssh_command(&self, command: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(command));
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast {
                tone: ToastTone::Success,
                message: self.i18n.text("port_forward", "copied_command").to_owned(),
            })
            .is_err()
        {
            tracing::debug!("UI channel closed before port forward copy toast was delivered");
        }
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
            let button = ui_button(ElementId::Name(format!("forward-server-{id}").into()))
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
            let button = ui_button(ElementId::Name(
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
            ui_button("forward-auto-start").label(self.i18n.text("port_forward", "auto_start"));
        let auto_button = if self.form.auto_start {
            auto_button.primary()
        } else {
            auto_button.ghost()
        };
        let selected_server = self
            .form
            .selected_server
            .and_then(|sid| self.servers.iter().find(|server| server.id == sid));
        let effective_user =
            selected_server.and_then(|srv| resolve_effective_ssh_username(srv, &self.identities));
        let bind_host_val = self.form.bind_host.read(cx).value().to_string();
        let bind_port_val = self.form.bind_port.read(cx).value().to_string();
        let target_host_val = self.form.target_host.read(cx).value().to_string();
        let target_port_val = self.form.target_port.read(cx).value().to_string();
        let preview_display = format_ssh_forward_command(
            self.form.kind,
            &bind_host_val,
            &bind_port_val,
            Some(&target_host_val),
            Some(&target_port_val),
            selected_server,
            effective_user.as_deref(),
            self.redaction.hides_addresses(),
        );
        let preview_copy = format_ssh_forward_command(
            self.form.kind,
            &bind_host_val,
            &bind_port_val,
            Some(&target_host_val),
            Some(&target_port_val),
            selected_server,
            effective_user.as_deref(),
            false,
        );

        body = body
            .child(auto_button.on_click(cx.listener(|view, _, _, cx| {
                view.form.auto_start = !view.form.auto_start;
                cx.notify();
            })))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(self.i18n.text("port_forward", "ssh_preview").to_owned()),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .gap(px(8.0))
                            .items_center()
                            .justify_between()
                            .rounded(px(RADIUS_MD))
                            .bg(palette.surface)
                            .border(px(1.0))
                            .border_color(palette.hairline)
                            .child(
                                div()
                                    .flex_grow(1.0)
                                    .flex_shrink(1.0)
                                    .flex_basis(relative(0.0))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_CODE_PX - 0.5))
                                    .text_color(palette.ink_primary)
                                    .overflow_hidden()
                                    .child(preview_display),
                            )
                            .child(
                                div()
                                    .id("forward-form-copy-cli")
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .rounded(px(RADIUS_SM))
                                    .cursor_pointer()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .hover(move |s| {
                                        s.bg(palette.row_hover).text_color(palette.ink_primary)
                                    })
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.copy_ssh_command(preview_copy.clone(), cx);
                                    }))
                                    .child(ui_icon(IconName::Copy, 12.0, palette.ink_secondary))
                                    .child(self.i18n.text("common", "copy").to_owned()),
                            ),
                    ),
            );

        let footer = h_flex()
            .w_full()
            .flex_none()
            .px(px(SPACE_LG))
            .py(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .items_center()
            .justify_end()
            .border_t(px(1.0))
            .border_color(palette.hairline)
            .bg(palette.surface_elevated)
            .child(
                ui_button_enabled("forward-form-cancel", !self.saving)
                    .ghost()
                    .label(self.i18n.text("common", "cancel"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.form_open = false;
                        view.form.editing = None;
                        cx.notify();
                    })),
            )
            .child(
                ui_button_enabled(
                    "forward-form-save",
                    !self.saving && !self.servers.is_empty(),
                )
                .primary()
                .label(self.i18n.text("common", "save"))
                .on_click(cx.listener(|view, _, _, cx| view.submit_form(cx))),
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
                                    .id("forward-form-scroll")
                                    .child(body),
                            ),
                    )
                    .child(footer),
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
        let server_profile = self
            .servers
            .iter()
            .find(|server| server.id == rule.server_id);
        let server_name = server_profile.map_or_else(
            || self.i18n.text("port_forward", "unknown_server").to_owned(),
            |server| server.name.clone(),
        );
        let bind_port_str = rule.bind_port.to_string();
        let effective_user =
            server_profile.and_then(|srv| resolve_effective_ssh_username(srv, &self.identities));
        let target_port_str = rule.target_port.map(|p| p.to_string());
        let ssh_cli_display = format_ssh_forward_command(
            rule.kind,
            &rule.bind_host,
            &bind_port_str,
            rule.target_host.as_deref(),
            target_port_str.as_deref(),
            server_profile,
            effective_user.as_deref(),
            self.redaction.hides_addresses(),
        );
        let ssh_cli_copy = format_ssh_forward_command(
            rule.kind,
            &rule.bind_host,
            &bind_port_str,
            rule.target_host.as_deref(),
            target_port_str.as_deref(),
            server_profile,
            effective_user.as_deref(),
            false,
        );
        let bind_addr = if self.redaction.hides_addresses() {
            format!("•••:{}", rule.bind_port)
        } else {
            format!("{}:{}", rule.bind_host, rule.bind_port)
        };
        let target_addr = match (&rule.target_host, rule.target_port) {
            (Some(host), Some(port)) => {
                if self.redaction.hides_addresses() {
                    format!("•••:{port}")
                } else {
                    format!("{host}:{port}")
                }
            }
            _ => String::new(),
        };
        let display_server_name = if self.redaction.hides_names() {
            "••••••".to_string()
        } else {
            server_name
        };
        let route_summary = match rule.kind {
            ForwardKind::Local => self.i18n.format(
                "port_forward",
                "route_local",
                &[
                    ("bind", &bind_addr),
                    ("server", &display_server_name),
                    ("target", &target_addr),
                ],
            ),
            ForwardKind::Remote => self.i18n.format(
                "port_forward",
                "route_remote",
                &[
                    ("server", &display_server_name),
                    ("bind", &bind_addr),
                    ("target", &target_addr),
                ],
            ),
            ForwardKind::DynamicSocks5 => self.i18n.format(
                "port_forward",
                "route_dynamic",
                &[("bind", &bind_addr), ("server", &display_server_name)],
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
            .gap(px(4.0))
            .child(header_row)
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_CODE_PX))
                    .text_color(palette.ink_secondary)
                    .child(route_summary),
            )
            .child(
                h_flex()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.control_fill)
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(ssh_cli_display),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(format!("forward-copy-cli-{id}").into()))
                            .w(px(22.0))
                            .h(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.control_fill))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.copy_ssh_command(ssh_cli_copy.clone(), cx);
                            }))
                            .child(ui_icon(IconName::Copy, 12.0, palette.ink_secondary)),
                    ),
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
        let duplicate_rule = rule.clone();
        let edit_rule = rule.clone();
        let actions = h_flex()
            .gap(px(6.0))
            .items_center()
            .flex_wrap()
            .child(
                ui_button_enabled(
                    ElementId::Name(format!("forward-start-{id}").into()),
                    !busy && !running,
                )
                .primary()
                .label(self.i18n.text("port_forward", "start"))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.request(ForwardAction::Start(start_rule.clone()), cx)
                })),
            )
            .child(
                ui_button_enabled(
                    ElementId::Name(format!("forward-stop-{id}").into()),
                    running,
                )
                .ghost()
                .label(self.i18n.text("port_forward", "stop"))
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
                ui_button_enabled(
                    ElementId::Name(format!("forward-restart-{id}").into()),
                    !busy,
                )
                .ghost()
                .label(self.i18n.text("port_forward", "restart"))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.request(ForwardAction::Restart(restart_rule.clone()), cx)
                })),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("forward-duplicate-{id}").into()))
                    .h(px(26.0))
                    .px(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .hover(move |s| s.bg(palette.control_fill).text_color(palette.ink_primary))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if !view.saving {
                            view.open_duplicate_form(&duplicate_rule, window, cx);
                        }
                    }))
                    .child(ui_icon(IconName::Copy, 12.0, palette.ink_secondary))
                    .child(self.i18n.text("common", "duplicate").to_owned()),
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
                                ui_button("forward-warning-cancel")
                                    .ghost()
                                    .label(self.i18n.text("common", "cancel"))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.pending_warning = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                ui_button("forward-warning-confirm")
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
            let empty_message = if self.servers.is_empty() {
                self.i18n.text("port_forward", "no_servers").to_owned()
            } else {
                self.i18n.text("port_forward", "empty").to_owned()
            };
            let empty_action: AnyElement = if self.servers.is_empty() {
                let ui_tx = self.services.ui_tx.clone();
                primary_pill_button(
                    "forward-empty-go-servers",
                    IconName::Server,
                    self.i18n.text("port_forward", "go_to_servers").to_owned(),
                    palette,
                    std::rc::Rc::new(move |_window, _cx| {
                        drop(ui_tx.send(UiEvent::NavigateTo(NavSection::Servers)));
                    }),
                )
            } else {
                h_flex()
                    .id("forward-empty-add")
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
                    )
                    .into_any_element()
            };
            body = body.child(
                v_flex()
                    .w_full()
                    .p(px(SPACE_XXL))
                    .gap(px(SPACE_MD))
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
                            .child(empty_message),
                    )
                    .child(empty_action),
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
            let name = if self.redaction.hides_names() {
                "••••••".to_string()
            } else {
                self.servers
                    .iter()
                    .find(|server| server.id == id)
                    .map_or_else(
                        || self.i18n.text("port_forward", "unknown_server").to_owned(),
                        |server| server.name.clone(),
                    )
            };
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

fn format_host_token(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return "<host>".to_string();
    }
    if trimmed.contains(':') && !trimmed.starts_with('[') && !trimmed.ends_with(']') {
        format!("[{trimmed}]")
    } else {
        trimmed.to_string()
    }
}

/// Format the pre-filled rule name when duplicating an existing forwarding rule.
pub fn format_duplicated_rule_name(source_name: &str, copy_suffix: &str) -> String {
    let trimmed = source_name.trim();
    if trimmed.is_empty() {
        copy_suffix.to_string()
    } else {
        format!("{trimmed} ({copy_suffix})")
    }
}

/// Resolve the effective SSH username for `server`, inheriting from its linked [`Identity`]
/// when `ServerProfile.username` is absent (matching `crates/ssh/src/auth/mod.rs`).
pub fn resolve_effective_ssh_username(
    server: &ServerProfile,
    identities: &[Identity],
) -> Option<String> {
    if let Some(user) = server
        .username
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Some(user.to_string());
    }
    server.identity_id.and_then(|identity_id| {
        identities
            .iter()
            .find(|id| id.id == identity_id)
            .map(|id| id.username.trim())
            .filter(|u| !u.is_empty())
            .map(ToString::to_string)
    })
}

fn quote_ssh_arg(arg: &str) -> String {
    let is_safe_bare = !arg.is_empty()
        && arg.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '.' | '_' | '-' | ':' | '@' | '[' | ']' | '/' | '+' | '•'
                )
        });
    if is_safe_bare {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Render the equivalent OpenSSH CLI command (`ssh -N -L/-R/-D ...`) for a forwarding rule.
#[allow(clippy::too_many_arguments)]
pub fn format_ssh_forward_command(
    kind: ForwardKind,
    bind_host: &str,
    bind_port: &str,
    target_host: Option<&str>,
    target_port: Option<&str>,
    server: Option<&ServerProfile>,
    effective_username: Option<&str>,
    redact_addresses: bool,
) -> String {
    let bind_h = if redact_addresses {
        "•••".to_string()
    } else {
        format_host_token(bind_host)
    };
    let bind_p = if bind_port.trim().is_empty() {
        "<port>"
    } else {
        bind_port.trim()
    };
    let flag_spec = match kind {
        ForwardKind::Local | ForwardKind::Remote => {
            let flag = if kind == ForwardKind::Local {
                "-L"
            } else {
                "-R"
            };
            let tgt_h = if redact_addresses {
                "•••".to_string()
            } else {
                format_host_token(target_host.unwrap_or(""))
            };
            let tgt_p = target_port
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or("<port>");
            let raw_spec = format!("{bind_h}:{bind_p}:{tgt_h}:{tgt_p}");
            let rendered_spec = if raw_spec.contains('<') {
                raw_spec
            } else {
                quote_ssh_arg(&raw_spec)
            };
            format!("{flag} {rendered_spec}")
        }
        ForwardKind::DynamicSocks5 => {
            let raw_spec = format!("{bind_h}:{bind_p}");
            let rendered_spec = if raw_spec.contains('<') {
                raw_spec
            } else {
                quote_ssh_arg(&raw_spec)
            };
            format!("-D {rendered_spec}")
        }
    };
    let mut parts = vec!["ssh".to_string(), "-N".to_string(), flag_spec];
    if let Some(srv) = server {
        if srv.port != 22 {
            parts.push(format!("-p {}", srv.port));
        }
        let dest_host = if redact_addresses {
            "•••.•••".to_string()
        } else {
            srv.host.clone()
        };
        let resolved_user = effective_username
            .or(srv.username.as_deref())
            .map(str::trim)
            .filter(|u| !u.is_empty());
        let destination = if let Some(user) = resolved_user {
            format!("{user}@{dest_host}")
        } else {
            dest_host
        };
        parts.push(quote_ssh_arg(&destination));
    } else {
        parts.push("<server>".to_string());
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use domain::model::{AuthMethod, IdentityId, KeepalivePolicy, TransportKind};

    use super::*;

    #[test]
    fn formats_equivalent_ssh_cli_commands_for_local_remote_dynamic_and_redaction() {
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Prod Bastion".into(),
            host: "bastion.example.com".into(),
            port: 2222,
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

        assert_eq!(
            format_ssh_forward_command(
                ForwardKind::Local,
                "127.0.0.1",
                "5432",
                Some("10.0.0.8"),
                Some("5432"),
                Some(&server),
                None,
                false,
            ),
            "ssh -N -L 127.0.0.1:5432:10.0.0.8:5432 -p 2222 ops@bastion.example.com"
        );
        assert_eq!(
            format_ssh_forward_command(
                ForwardKind::Remote,
                "0.0.0.0",
                "8080",
                Some("127.0.0.1"),
                Some("3000"),
                Some(&server),
                None,
                false,
            ),
            "ssh -N -R 0.0.0.0:8080:127.0.0.1:3000 -p 2222 ops@bastion.example.com"
        );
        assert_eq!(
            format_ssh_forward_command(
                ForwardKind::DynamicSocks5,
                "::1",
                "1080",
                None,
                None,
                Some(&server),
                None,
                false,
            ),
            "ssh -N -D [::1]:1080 -p 2222 ops@bastion.example.com"
        );
        // Redacted preview hides bind/target/server hostnames while keeping flag & ports readable.
        assert_eq!(
            format_ssh_forward_command(
                ForwardKind::Local,
                "127.0.0.1",
                "5432",
                Some("10.0.0.8"),
                Some("5432"),
                Some(&server),
                None,
                true,
            ),
            "ssh -N -L •••:5432:•••:5432 -p 2222 ops@•••.•••"
        );

        // Inherited identity username and POSIX shell quoting for backslash usernames.
        let identity = Identity {
            id: IdentityId::generate(),
            name: "Corp Domain".into(),
            username: r"ACME\alice".into(),
            auth_method: AuthMethod::Password,
            secret_ref: None,
            passphrase_ref: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let mut domain_server = server.clone();
        domain_server.username = None;
        domain_server.identity_id = Some(identity.id);
        let inherited = resolve_effective_ssh_username(&domain_server, &[identity]);
        assert_eq!(inherited.as_deref(), Some(r"ACME\alice"));
        assert_eq!(
            format_ssh_forward_command(
                ForwardKind::Local,
                "127.0.0.1",
                "5432",
                Some("10.0.0.8"),
                Some("5432"),
                Some(&domain_server),
                inherited.as_deref(),
                false,
            ),
            r"ssh -N -L 127.0.0.1:5432:10.0.0.8:5432 -p 2222 'ACME\alice@bastion.example.com'"
        );

        assert_eq!(
            format_duplicated_rule_name("Postgres", "Copy"),
            "Postgres (Copy)"
        );
    }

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

//! Settings UI forms and stateless renderers for Encrypted Backup/Restore,
//! Headless Local Secret Vault (`vault.enc`), and End-to-End Encrypted Sync.

use domain::model::{
    AppSettings, BackupRestoreMode, SecretKeyRef, SecretKind, SyncBackendKind, SyncConfig,
    SyncSettings,
};
use domain::{DomainError, DomainResult};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Window, div,
    px, relative, rems, rgb,
};

use crate::app::i18n::I18n;
use crate::app::state::{BackupUiState, SyncUiState};
use crate::app::vault_store::VaultUiStatus;
use crate::components::{ActionCallback, ValueCallback};

/// Form inputs for encrypted `.torii-backup` export and restore.
pub struct BackupForm {
    pub path: Entity<InputState>,
    pub passphrase: Entity<InputState>,
    pub confirm_passphrase: Entity<InputState>,
}

impl BackupForm {
    pub fn new(i18n: &I18n, window: &mut Window, cx: &mut App) -> Self {
        Self {
            path: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("backup", "file_placeholder").to_string())
            }),
            passphrase: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("backup", "passphrase").to_string())
            }),
            confirm_passphrase: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("backup", "confirm_passphrase").to_string())
            }),
        }
    }

    pub fn refresh_placeholders(&self, i18n: &I18n, window: &mut Window, cx: &mut App) {
        self.path.update(cx, |i, cx| {
            i.set_placeholder(
                i18n.text("backup", "file_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.passphrase.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("backup", "passphrase").to_string(), window, cx);
        });
        self.confirm_passphrase.update(cx, |i, cx| {
            i.set_placeholder(
                i18n.text("backup", "confirm_passphrase").to_string(),
                window,
                cx,
            );
        });
    }

    /// Wipe both masked backup passphrase fields immediately after starting export/restore.
    pub fn clear_passphrases<T>(&self, window: &mut Window, cx: &mut Context<T>) {
        self.passphrase
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.confirm_passphrase
            .update(cx, |i, cx| i.set_value("", window, cx));
    }
}

/// Form inputs for managing the opt-in encrypted local vault (`vault.enc`).
pub struct VaultForm {
    pub master_password: Entity<InputState>,
    pub confirm_password: Entity<InputState>,
    pub current_password: Entity<InputState>,
    pub new_password: Entity<InputState>,
    pub auto_lock_mins: Entity<InputState>,
}

impl VaultForm {
    pub fn new(i18n: &I18n, auto_lock_mins: u16, window: &mut Window, cx: &mut App) -> Self {
        Self {
            master_password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("vault", "master_password").to_string())
            }),
            confirm_password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("vault", "confirm_password").to_string())
            }),
            current_password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("vault", "current_password").to_string())
            }),
            new_password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("vault", "new_password").to_string())
            }),
            auto_lock_mins: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(auto_lock_mins.to_string())
                    .placeholder(i18n.text("vault", "auto_lock_mins").to_string())
            }),
        }
    }

    pub fn refresh_placeholders(&self, i18n: &I18n, window: &mut Window, cx: &mut App) {
        self.master_password.update(cx, |i, cx| {
            i.set_placeholder(
                i18n.text("vault", "master_password").to_string(),
                window,
                cx,
            );
        });
        self.confirm_password.update(cx, |i, cx| {
            i.set_placeholder(
                i18n.text("vault", "confirm_password").to_string(),
                window,
                cx,
            );
        });
        self.current_password.update(cx, |i, cx| {
            i.set_placeholder(
                i18n.text("vault", "current_password").to_string(),
                window,
                cx,
            );
        });
        self.new_password.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("vault", "new_password").to_string(), window, cx);
        });
        self.auto_lock_mins.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("vault", "auto_lock_mins").to_string(), window, cx);
        });
    }

    /// Clear all sensitive vault password inputs immediately after submission.
    pub fn clear_passwords<T>(&self, window: &mut Window, cx: &mut Context<T>) {
        self.master_password
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.confirm_password
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.current_password
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.new_password
            .update(cx, |i, cx| i.set_value("", window, cx));
    }
}

/// Form inputs and preserved secret pointers for device-local E2EE sync setup.
pub struct SyncForm {
    pub backend_kind: SyncBackendKind,
    pub endpoint: Entity<InputState>,
    pub username: Entity<InputState>,
    pub region: Entity<InputState>,
    pub bucket: Entity<InputState>,
    pub prefix: Entity<InputState>,
    pub path_style: bool,
    pub access_key_id: Entity<InputState>,
    pub remote_url: Entity<InputState>,
    pub branch: Entity<InputState>,
    pub local_directory: Entity<InputState>,
    pub backend_secret: Entity<InputState>,
    pub passphrase: Entity<InputState>,
    pub auto_interval_mins: Entity<InputState>,
}

impl SyncForm {
    pub fn new(i18n: &I18n, initial: &SyncSettings, window: &mut Window, cx: &mut App) -> Self {
        let (
            backend_kind,
            endpoint,
            username,
            region,
            bucket,
            prefix,
            path_style,
            access_key_id,
            remote_url,
            branch,
            local_directory,
        ) = match &initial.backend {
            Some(SyncConfig::WebDav {
                endpoint, username, ..
            }) => (
                SyncBackendKind::WebDav,
                endpoint.clone(),
                username.clone().unwrap_or_default(),
                String::new(),
                String::new(),
                String::new(),
                false,
                String::new(),
                String::new(),
                String::from("main"),
                String::new(),
            ),
            Some(SyncConfig::S3 {
                endpoint,
                region,
                bucket,
                prefix,
                path_style,
                access_key_id,
                ..
            }) => (
                SyncBackendKind::S3,
                endpoint.clone(),
                String::new(),
                region.clone(),
                bucket.clone(),
                prefix.clone().unwrap_or_default(),
                *path_style,
                access_key_id.clone(),
                String::new(),
                String::from("main"),
                String::new(),
            ),
            Some(SyncConfig::Git {
                remote_url,
                branch,
                local_directory,
                ..
            }) => (
                SyncBackendKind::Git,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                false,
                String::new(),
                remote_url.clone(),
                branch.clone(),
                local_directory.clone().unwrap_or_default(),
            ),
            None => (
                SyncBackendKind::WebDav,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                true,
                String::new(),
                String::new(),
                String::from("main"),
                String::new(),
            ),
        };
        let auto_interval = initial
            .auto_sync_interval_mins
            .map(|mins| mins.to_string())
            .unwrap_or_default();

        Self {
            backend_kind,
            endpoint: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(endpoint)
                    .placeholder(i18n.text("sync", "endpoint").to_string())
            }),
            username: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(username)
                    .placeholder(i18n.text("sync", "username").to_string())
            }),
            region: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(region)
                    .placeholder(i18n.text("sync", "region").to_string())
            }),
            bucket: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(bucket)
                    .placeholder(i18n.text("sync", "bucket").to_string())
            }),
            prefix: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(prefix)
                    .placeholder(i18n.text("sync", "prefix").to_string())
            }),
            path_style,
            access_key_id: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(access_key_id)
                    .placeholder(i18n.text("sync", "access_key_id").to_string())
            }),
            remote_url: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(remote_url)
                    .placeholder(i18n.text("sync", "remote_url").to_string())
            }),
            branch: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(branch)
                    .placeholder(i18n.text("sync", "branch").to_string())
            }),
            local_directory: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(local_directory)
                    .placeholder(i18n.text("sync", "local_directory").to_string())
            }),
            backend_secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("sync", "secret_label").to_string())
            }),
            passphrase: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("sync", "passphrase").to_string())
            }),
            auto_interval_mins: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(auto_interval)
                    .placeholder(i18n.text("sync", "auto_interval_mins").to_string())
            }),
        }
    }

    pub fn refresh_placeholders(&self, i18n: &I18n, window: &mut Window, cx: &mut App) {
        self.endpoint.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "endpoint").to_string(), window, cx);
        });
        self.username.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "username").to_string(), window, cx);
        });
        self.region.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "region").to_string(), window, cx);
        });
        self.bucket.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "bucket").to_string(), window, cx);
        });
        self.prefix.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "prefix").to_string(), window, cx);
        });
        self.access_key_id.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "access_key_id").to_string(), window, cx);
        });
        self.remote_url.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "remote_url").to_string(), window, cx);
        });
        self.branch.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "branch").to_string(), window, cx);
        });
        self.local_directory.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "local_directory").to_string(), window, cx);
        });
        self.backend_secret.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "secret_label").to_string(), window, cx);
        });
        self.passphrase.update(cx, |i, cx| {
            i.set_placeholder(i18n.text("sync", "passphrase").to_string(), window, cx);
        });
        self.auto_interval_mins.update(cx, |i, cx| {
            i.set_placeholder(
                i18n.text("sync", "auto_interval_mins").to_string(),
                window,
                cx,
            );
        });
    }

    /// Clear sensitive sync passphrase and backend credential inputs immediately after read.
    pub fn clear_secrets<T>(&self, window: &mut Window, cx: &mut Context<T>) {
        self.backend_secret
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.passphrase
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    /// Construct validated device-local [`SyncSettings`] plus any newly entered secrets to store.
    pub fn build_sync_settings(
        &self,
        existing: &SyncSettings,
        device_id: String,
        cx: &App,
    ) -> DomainResult<(SyncSettings, Vec<(SecretKeyRef, String)>)> {
        let entered_backend_secret = self.backend_secret.read(cx).value().to_string();
        let entered_passphrase = self.passphrase.read(cx).value().to_string();
        let mut secrets_to_save = Vec::new();

        let existing_backend_ref = existing
            .backend
            .as_ref()
            .and_then(|cfg| match cfg {
                SyncConfig::WebDav { secret_ref, .. } | SyncConfig::Git { secret_ref, .. } => {
                    secret_ref.clone()
                }
                SyncConfig::S3 { secret_ref, .. } => Some(secret_ref.clone()),
            })
            .filter(|r| r.kind() == SecretKind::SyncBackendSecret);

        let resolve_backend_ref = |required: bool| -> DomainResult<Option<SecretKeyRef>> {
            if !entered_backend_secret.is_empty() {
                let reference = existing_backend_ref
                    .clone()
                    .unwrap_or_else(|| SecretKeyRef::generate(SecretKind::SyncBackendSecret));
                Ok(Some(reference))
            } else if required && existing_backend_ref.is_none() {
                Err(DomainError::Validation(
                    "sync backend secret is required".into(),
                ))
            } else {
                Ok(existing_backend_ref.clone())
            }
        };

        let backend = match self.backend_kind {
            SyncBackendKind::WebDav => {
                let secret_ref = resolve_backend_ref(false)?;
                if let Some(reference) = &secret_ref
                    && !entered_backend_secret.is_empty()
                {
                    secrets_to_save.push((reference.clone(), entered_backend_secret.clone()));
                }
                SyncConfig::WebDav {
                    endpoint: self.endpoint.read(cx).value().trim().to_string(),
                    username: opt_trimmed(&self.username.read(cx).value()),
                    secret_ref,
                }
            }
            SyncBackendKind::S3 => {
                let secret_ref = resolve_backend_ref(true)?
                    .ok_or_else(|| DomainError::Validation("S3 secret key is required".into()))?;
                if !entered_backend_secret.is_empty() {
                    secrets_to_save.push((secret_ref.clone(), entered_backend_secret.clone()));
                }
                SyncConfig::S3 {
                    endpoint: self.endpoint.read(cx).value().trim().to_string(),
                    region: self.region.read(cx).value().trim().to_string(),
                    bucket: self.bucket.read(cx).value().trim().to_string(),
                    prefix: opt_trimmed(&self.prefix.read(cx).value()),
                    path_style: self.path_style,
                    access_key_id: self.access_key_id.read(cx).value().trim().to_string(),
                    secret_ref,
                }
            }
            SyncBackendKind::Git => {
                let secret_ref = resolve_backend_ref(false)?;
                if let Some(reference) = &secret_ref
                    && !entered_backend_secret.is_empty()
                {
                    secrets_to_save.push((reference.clone(), entered_backend_secret.clone()));
                }
                SyncConfig::Git {
                    remote_url: self.remote_url.read(cx).value().trim().to_string(),
                    branch: self.branch.read(cx).value().trim().to_string(),
                    local_directory: opt_trimmed(&self.local_directory.read(cx).value()),
                    secret_ref,
                }
            }
        };
        backend.validate()?;

        let passphrase_ref = if !entered_passphrase.is_empty() {
            let reference = existing
                .passphrase_ref
                .clone()
                .filter(|r| r.kind() == SecretKind::SyncPassphrase)
                .unwrap_or_else(|| SecretKeyRef::generate(SecretKind::SyncPassphrase));
            secrets_to_save.push((reference.clone(), entered_passphrase));
            Some(reference)
        } else {
            existing.passphrase_ref.clone()
        };

        let interval_raw = self.auto_interval_mins.read(cx).value().trim().to_string();
        let auto_sync_interval_mins = if interval_raw.is_empty() {
            None
        } else {
            let mins = interval_raw
                .parse::<u16>()
                .ok()
                .filter(|m| *m > 0)
                .ok_or_else(|| {
                    DomainError::Validation("auto-sync interval must be positive minutes".into())
                })?;
            Some(mins)
        };

        let settings = SyncSettings {
            enabled: existing.enabled,
            auto_sync_interval_mins,
            device_id: Some(device_id),
            backend: Some(backend),
            passphrase_ref,
        };
        settings.validate()?;
        Ok((settings, secrets_to_save))
    }
}

fn opt_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Callbacks for Backup/Restore, Headless Local Vault, and E2EE Sync cards inside Settings.
pub struct SecuritySyncCallbacks {
    pub on_toggle_backup_include_secrets: ActionCallback,
    pub on_set_backup_mode: ValueCallback<BackupRestoreMode>,
    pub on_export_backup: ActionCallback,
    pub on_import_backup: ActionCallback,
    pub on_toggle_use_local_vault: ActionCallback,
    pub on_save_vault_auto_lock: ActionCallback,
    pub on_vault_create: ActionCallback,
    pub on_vault_unlock: ActionCallback,
    pub on_vault_lock: ActionCallback,
    pub on_vault_rotate_password: ActionCallback,
    pub on_toggle_sync_enabled: ActionCallback,
    pub on_set_sync_backend_kind: ValueCallback<SyncBackendKind>,
    pub on_toggle_sync_path_style: ActionCallback,
    pub on_save_sync_config: ActionCallback,
    pub on_test_sync_connection: ActionCallback,
    pub on_sync_now: ActionCallback,
    pub on_rebootstrap_sync: ActionCallback,
}

/// Build the Backup, Headless Local Vault, and E2EE Sync Settings cards.
#[allow(clippy::too_many_arguments)]
pub fn render_security_sync_cards(
    settings: &AppSettings,
    backup_ui: &BackupUiState,
    vault_status: VaultUiStatus,
    sync_ui: &SyncUiState,
    backup_form: &BackupForm,
    vault_form: &VaultForm,
    sync_form: &SyncForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> Vec<AnyElement> {
    vec![
        render_backup_card(backup_ui, backup_form, i18n, callbacks, cx),
        render_vault_card(settings, vault_status, vault_form, i18n, callbacks, cx),
        render_sync_card(settings, sync_ui, sync_form, i18n, callbacks, cx),
    ]
}

fn render_backup_card(
    backup_ui: &BackupUiState,
    form: &BackupForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let toggle_sec = callbacks.on_toggle_backup_include_secrets.clone();
    let merge_cb = callbacks.on_set_backup_mode.clone();
    let replace_cb = callbacks.on_set_backup_mode.clone();
    let export_cb = callbacks.on_export_backup.clone();
    let import_cb = callbacks.on_import_backup.clone();

    let mut card = v_flex()
        .p(rems(1.0))
        .gap(rems(0.75))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(i18n.text("backup", "title").to_string()),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("backup", "description").to_string()),
        )
        .child(
            v_flex()
                .gap(rems(0.25))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("backup", "file_path").to_string()),
                )
                .child(Input::new(&form.path)),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.passphrase).mask_toggle()),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.confirm_passphrase).mask_toggle()),
                ),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .flex_wrap()
                .child(
                    Button::new("backup-include-secrets")
                        .label(i18n.text("backup", "include_secrets"))
                        .when(backup_ui.include_secrets, ButtonVariants::primary)
                        .when(!backup_ui.include_secrets, ButtonVariants::ghost)
                        .on_click(move |_e, w, cx| toggle_sec(w, cx)),
                )
                .child(
                    Button::new("backup-mode-merge")
                        .label(i18n.text("backup", "mode_merge"))
                        .when(
                            backup_ui.mode == BackupRestoreMode::Merge,
                            ButtonVariants::primary,
                        )
                        .when(
                            backup_ui.mode != BackupRestoreMode::Merge,
                            ButtonVariants::ghost,
                        )
                        .on_click(move |_e, w, cx| merge_cb(BackupRestoreMode::Merge, w, cx)),
                )
                .child(
                    Button::new("backup-mode-replace")
                        .label(i18n.text("backup", "mode_replace"))
                        .when(
                            backup_ui.mode == BackupRestoreMode::Replace,
                            ButtonVariants::danger,
                        )
                        .when(
                            backup_ui.mode != BackupRestoreMode::Replace,
                            ButtonVariants::ghost,
                        )
                        .on_click(move |_e, w, cx| replace_cb(BackupRestoreMode::Replace, w, cx)),
                ),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .justify_end()
                .child(
                    Button::new("backup-import-btn")
                        .ghost()
                        .disabled(backup_ui.in_progress)
                        .label(i18n.text("backup", "import_button"))
                        .on_click(move |_e, w, cx| import_cb(w, cx)),
                )
                .child(
                    Button::new("backup-export-btn")
                        .primary()
                        .disabled(backup_ui.in_progress)
                        .label(i18n.text("backup", "export_button"))
                        .on_click(move |_e, w, cx| export_cb(w, cx)),
                ),
        );

    if backup_ui.in_progress {
        card = card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("backup", "working").to_string()),
        );
    } else if let Some(err) = &backup_ui.last_error {
        card = card.child(div().text_xs().text_color(rgb(0xD42F1A)).child(err.clone()));
    } else if let Some(summary) = &backup_ui.last_summary {
        let s = summary.servers.to_string();
        let i = summary.identities.to_string();
        let rd = summary.remote_desktops.to_string();
        let sec = summary.secrets.to_string();
        card = card.child(div().text_xs().text_color(rgb(0x2E7D4F)).child(i18n.format(
            "backup",
            "restore_success",
            &[
                ("servers", &s),
                ("identities", &i),
                ("remote_desktops", &rd),
                ("secrets", &sec),
            ],
        )));
    }
    card.into_any_element()
}

fn render_vault_card(
    settings: &AppSettings,
    vault_status: VaultUiStatus,
    form: &VaultForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let toggle_cb = callbacks.on_toggle_use_local_vault.clone();
    let auto_lock_cb = callbacks.on_save_vault_auto_lock.clone();
    let create_cb = callbacks.on_vault_create.clone();
    let unlock_cb = callbacks.on_vault_unlock.clone();
    let lock_cb = callbacks.on_vault_lock.clone();
    let rotate_cb = callbacks.on_vault_rotate_password.clone();

    let status_key = match vault_status {
        VaultUiStatus::Disabled => "status_disabled",
        VaultUiStatus::Uninitialized => "status_not_initialized",
        VaultUiStatus::Locked => "status_locked",
        VaultUiStatus::Unlocked => "status_unlocked",
    };

    let mut card = v_flex()
        .p(rems(1.0))
        .gap(rems(0.75))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("vault", "title").to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("vault", status_key).to_string()),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("vault", "description").to_string()),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .items_center()
                .flex_wrap()
                .child(
                    Button::new("vault-enable-toggle")
                        .label(i18n.text("vault", "enable_toggle"))
                        .when(settings.use_local_vault, ButtonVariants::primary)
                        .when(!settings.use_local_vault, ButtonVariants::ghost)
                        .on_click(move |_e, w, cx| toggle_cb(w, cx)),
                )
                .child(div().w(px(180.0)).child(Input::new(&form.auto_lock_mins)))
                .child(
                    Button::new("vault-save-autolock")
                        .ghost()
                        .label(i18n.text("common", "save"))
                        .on_click(move |_e, w, cx| auto_lock_cb(w, cx)),
                ),
        );

    match vault_status {
        VaultUiStatus::Uninitialized => {
            card = card.child(
                h_flex()
                    .gap(rems(0.5))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.master_password).mask_toggle()),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.confirm_password).mask_toggle()),
                    )
                    .child(
                        Button::new("vault-create-btn")
                            .primary()
                            .label(i18n.text("vault", "create_button"))
                            .on_click(move |_e, w, cx| create_cb(w, cx)),
                    ),
            );
        }
        VaultUiStatus::Locked => {
            card = card.child(
                h_flex()
                    .gap(rems(0.5))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.master_password).mask_toggle()),
                    )
                    .child(
                        Button::new("vault-unlock-btn")
                            .primary()
                            .label(i18n.text("vault", "unlock_button"))
                            .on_click(move |_e, w, cx| unlock_cb(w, cx)),
                    ),
            );
        }
        VaultUiStatus::Unlocked => {
            card = card
                .child(
                    h_flex().justify_end().child(
                        Button::new("vault-lock-btn")
                            .danger()
                            .label(i18n.text("vault", "lock_button"))
                            .on_click(move |_e, w, cx| lock_cb(w, cx)),
                    ),
                )
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.current_password).mask_toggle()),
                        )
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.new_password).mask_toggle()),
                        )
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.confirm_password).mask_toggle()),
                        )
                        .child(
                            Button::new("vault-rotate-btn")
                                .ghost()
                                .label(i18n.text("vault", "rotate_button"))
                                .on_click(move |_e, w, cx| rotate_cb(w, cx)),
                        ),
                );
        }
        VaultUiStatus::Disabled => {}
    }

    card.into_any_element()
}

fn render_sync_card(
    settings: &AppSettings,
    sync_ui: &SyncUiState,
    form: &SyncForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let toggle_enabled = callbacks.on_toggle_sync_enabled.clone();
    let toggle_path_style = callbacks.on_toggle_sync_path_style.clone();
    let save_cb = callbacks.on_save_sync_config.clone();
    let test_cb = callbacks.on_test_sync_connection.clone();
    let sync_cb = callbacks.on_sync_now.clone();
    let rebootstrap_cb = callbacks.on_rebootstrap_sync.clone();

    let mut kind_row = h_flex().gap(rems(0.5));
    for (kind, id, key) in [
        (SyncBackendKind::WebDav, "sync-kind-webdav", "webdav"),
        (SyncBackendKind::S3, "sync-kind-s3", "s3"),
        (SyncBackendKind::Git, "sync-kind-git", "git"),
    ] {
        let cb = callbacks.on_set_sync_backend_kind.clone();
        let active = form.backend_kind == kind;
        kind_row = kind_row.child(
            Button::new(id)
                .label(i18n.text("sync", key))
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| cb(kind, w, cx)),
        );
    }

    let mut card = v_flex()
        .p(rems(1.0))
        .gap(rems(0.75))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("sync", "title").to_string()),
                )
                .child(
                    Button::new("sync-enabled-toggle")
                        .label(i18n.text("sync", "enabled_toggle"))
                        .when(settings.sync.enabled, ButtonVariants::primary)
                        .when(!settings.sync.enabled, ButtonVariants::ghost)
                        .on_click(move |_e, w, cx| toggle_enabled(w, cx)),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("sync", "description").to_string()),
        )
        .child(kind_row);

    match form.backend_kind {
        SyncBackendKind::WebDav => {
            card = card.child(
                h_flex()
                    .gap(rems(0.5))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.endpoint)),
                    )
                    .child(div().w(px(180.0)).child(Input::new(&form.username)))
                    .child(
                        div()
                            .w(px(220.0))
                            .child(Input::new(&form.backend_secret).mask_toggle()),
                    ),
            );
        }
        SyncBackendKind::S3 => {
            card = card
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.endpoint)),
                        )
                        .child(div().w(px(140.0)).child(Input::new(&form.region)))
                        .child(div().w(px(160.0)).child(Input::new(&form.bucket))),
                )
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .items_center()
                        .child(div().w(px(150.0)).child(Input::new(&form.prefix)))
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.access_key_id)),
                        )
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.backend_secret).mask_toggle()),
                        )
                        .child(
                            Button::new("sync-s3-path-style")
                                .label(i18n.text("sync", "path_style"))
                                .when(form.path_style, ButtonVariants::primary)
                                .when(!form.path_style, ButtonVariants::ghost)
                                .on_click(move |_e, w, cx| toggle_path_style(w, cx)),
                        ),
                );
        }
        SyncBackendKind::Git => {
            card = card.child(
                h_flex()
                    .gap(rems(0.5))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.remote_url)),
                    )
                    .child(div().w(px(120.0)).child(Input::new(&form.branch)))
                    .child(div().w(px(180.0)).child(Input::new(&form.local_directory)))
                    .child(
                        div()
                            .w(px(200.0))
                            .child(Input::new(&form.backend_secret).mask_toggle()),
                    ),
            );
        }
    }

    card = card
        .child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.passphrase).mask_toggle()),
                )
                .child(
                    div()
                        .w(px(220.0))
                        .child(Input::new(&form.auto_interval_mins)),
                ),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .justify_end()
                .flex_wrap()
                .child(
                    Button::new("sync-save-btn")
                        .ghost()
                        .disabled(sync_ui.in_progress)
                        .label(i18n.text("sync", "save_config"))
                        .on_click(move |_e, w, cx| save_cb(w, cx)),
                )
                .child(
                    Button::new("sync-test-btn")
                        .ghost()
                        .disabled(sync_ui.in_progress)
                        .label(i18n.text("sync", "test_connection"))
                        .on_click(move |_e, w, cx| test_cb(w, cx)),
                )
                .child(
                    Button::new("sync-rebootstrap-btn")
                        .danger()
                        .disabled(sync_ui.in_progress)
                        .label(i18n.text("sync", "rebootstrap"))
                        .on_click(move |_e, w, cx| rebootstrap_cb(w, cx)),
                )
                .child(
                    Button::new("sync-now-btn")
                        .primary()
                        .disabled(sync_ui.in_progress)
                        .label(i18n.text("sync", "sync_now"))
                        .on_click(move |_e, w, cx| sync_cb(w, cx)),
                ),
        );

    if sync_ui.in_progress {
        card = card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("sync", "status_syncing").to_string()),
        );
    } else if let Some(err) = &sync_ui.last_error {
        card = card.child(div().text_xs().text_color(rgb(0xD42F1A)).child(err.clone()));
    } else if let Some(report) = &sync_ui.last_report {
        let up = report.uploaded.to_string();
        let down = report.downloaded.to_string();
        let del = report.deleted.to_string();
        let conf = report.conflicts_resolved.to_string();
        let pr = report.pruned_tombstones.to_string();
        card = card.child(div().text_xs().text_color(rgb(0x2E7D4F)).child(i18n.format(
            "sync",
            "last_report",
            &[
                ("uploaded", &up),
                ("downloaded", &down),
                ("deleted", &del),
                ("conflicts", &conf),
                ("pruned", &pr),
            ],
        )));
    } else {
        card = card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("sync", "never_synced").to_string()),
        );
    }

    card.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_vault_sync_ui_reducers_enforce_state_invariants() {
        let backup = BackupUiState::default();
        assert_eq!(backup.mode, BackupRestoreMode::Merge);
        assert!(backup.include_secrets);
        assert!(!backup.in_progress);

        assert!(opt_trimmed("   ").is_none());
        assert_eq!(opt_trimmed("  abc  ").as_deref(), Some("abc"));

        let empty_sync = SyncSettings::default();
        assert!(empty_sync.validate().is_ok());

        let invalid_interval = SyncSettings {
            auto_sync_interval_mins: Some(0),
            ..SyncSettings::default()
        };
        assert!(invalid_interval.validate().is_err());
    }
}

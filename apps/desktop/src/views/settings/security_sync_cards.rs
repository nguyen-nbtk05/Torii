//! Settings UI forms and stateless renderers for Encrypted Backup/Restore,
//! Headless Local Secret Vault (`vault.enc`), and End-to-End Encrypted Sync.

use domain::model::{
    AppSettings, BackupRestoreMode, SecretKeyRef, SecretKind, SyncBackendKind, SyncConfig,
    SyncSettings,
};
use domain::{DomainError, DomainResult};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Window, div,
    px, relative, rems,
};

use super::{SettingsHelp, settings_help_button};
use crate::app::i18n::I18n;
use crate::app::state::{BackupUiState, SyncUiState};
use crate::app::vault_store::VaultUiStatus;
use crate::components::ui::{inset_hairline, ui_button, ui_button_enabled};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    FONT_BODY_PX, FONT_HELP_PX, FONT_LABEL_PX, RADIUS_CARD, RADIUS_SM, SPACE_LG, SPACE_MD,
    SPACE_SM, SPACE_TIGHT, SPACE_XS, SPACE_XXS, UiPalette,
};

fn labeled_field(
    label: &str,
    min_width_px: f32,
    input: AnyElement,
    palette: UiPalette,
) -> AnyElement {
    v_flex()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .min_w(px(min_width_px))
        .gap(px(SPACE_XS))
        .child(
            div()
                .w_full()
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
        .child(input)
        .into_any_element()
}

fn full_width_labeled_field(label: &str, input: AnyElement, palette: UiPalette) -> AnyElement {
    v_flex()
        .w_full()
        .min_w(px(0.0))
        .gap(px(SPACE_XS))
        .child(
            div()
                .w_full()
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
        .child(input)
        .into_any_element()
}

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

    /// Synchronize visible sync form fields with the saved [`SyncSettings`] state.
    pub fn reload_from_settings(
        &mut self,
        settings: &SyncSettings,
        window: &mut Window,
        cx: &mut App,
    ) {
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
        ) = sync_form_fields_from_settings(settings);
        let auto_interval = settings
            .auto_sync_interval_mins
            .map(|mins| mins.to_string())
            .unwrap_or_default();

        self.backend_kind = backend_kind;
        self.path_style = path_style;
        self.endpoint
            .update(cx, |i, cx| i.set_value(endpoint, window, cx));
        self.username
            .update(cx, |i, cx| i.set_value(username, window, cx));
        self.region
            .update(cx, |i, cx| i.set_value(region, window, cx));
        self.bucket
            .update(cx, |i, cx| i.set_value(bucket, window, cx));
        self.prefix
            .update(cx, |i, cx| i.set_value(prefix, window, cx));
        self.access_key_id
            .update(cx, |i, cx| i.set_value(access_key_id, window, cx));
        self.remote_url
            .update(cx, |i, cx| i.set_value(remote_url, window, cx));
        self.branch
            .update(cx, |i, cx| i.set_value(branch, window, cx));
        self.local_directory
            .update(cx, |i, cx| i.set_value(local_directory, window, cx));
        self.auto_interval_mins
            .update(cx, |i, cx| i.set_value(auto_interval, window, cx));
        self.clear_secrets(window, cx);
    }

    /// Clear sensitive sync passphrase and backend credential inputs immediately after read.
    pub fn clear_secrets(&self, window: &mut Window, cx: &mut App) {
        self.backend_secret
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.passphrase
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    /// Construct validated device-local [`SyncSettings`], freshly staged secrets, and refs superseded
    /// only after SQLite commit succeeds.
    pub fn build_sync_settings(
        &self,
        existing: &SyncSettings,
        device_id: String,
        i18n: &I18n,
        cx: &App,
    ) -> DomainResult<BuiltSyncSettings> {
        let draft = SyncFormDraft {
            backend_kind: self.backend_kind,
            endpoint: self.endpoint.read(cx).value().trim().to_string(),
            username: opt_trimmed(&self.username.read(cx).value()),
            region: self.region.read(cx).value().trim().to_string(),
            bucket: self.bucket.read(cx).value().trim().to_string(),
            prefix: opt_trimmed(&self.prefix.read(cx).value()),
            path_style: self.path_style,
            access_key_id: self.access_key_id.read(cx).value().trim().to_string(),
            remote_url: self.remote_url.read(cx).value().trim().to_string(),
            branch: self.branch.read(cx).value().trim().to_string(),
            local_directory: opt_trimmed(&self.local_directory.read(cx).value()),
            entered_backend_secret: self.backend_secret.read(cx).value().to_string(),
            entered_passphrase: self.passphrase.read(cx).value().to_string(),
            auto_interval_raw: self.auto_interval_mins.read(cx).value().trim().to_string(),
        };
        resolve_sync_settings(existing, device_id, draft, i18n)
    }
}

/// Validated sync settings plus newly staged secrets and old refs to delete only after DB save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltSyncSettings {
    pub settings: SyncSettings,
    pub staged_secrets: Vec<(SecretKeyRef, String)>,
    pub superseded_refs: Vec<SecretKeyRef>,
}

struct SyncFormDraft {
    backend_kind: SyncBackendKind,
    endpoint: String,
    username: Option<String>,
    region: String,
    bucket: String,
    prefix: Option<String>,
    path_style: bool,
    access_key_id: String,
    remote_url: String,
    branch: String,
    local_directory: Option<String>,
    entered_backend_secret: String,
    entered_passphrase: String,
    auto_interval_raw: String,
}

fn sync_form_fields_from_settings(
    initial: &SyncSettings,
) -> (
    SyncBackendKind,
    String,
    String,
    String,
    String,
    String,
    bool,
    String,
    String,
    String,
    String,
) {
    match &initial.backend {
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
    }
}

fn resolve_sync_settings(
    existing: &SyncSettings,
    device_id: String,
    draft: SyncFormDraft,
    i18n: &I18n,
) -> DomainResult<BuiltSyncSettings> {
    let mut staged_secrets = Vec::new();
    let mut superseded_refs = Vec::new();

    let previous_backend_ref = existing.backend.as_ref().and_then(|cfg| match cfg {
        SyncConfig::WebDav { secret_ref, .. } | SyncConfig::Git { secret_ref, .. } => {
            secret_ref.clone()
        }
        SyncConfig::S3 { secret_ref, .. } => Some(secret_ref.clone()),
    });

    // Only carry forward an existing backend credential when the target backend identity is unchanged.
    let scoped_existing_backend_ref = existing
        .backend
        .as_ref()
        .and_then(|cfg| match (draft.backend_kind, cfg) {
            (
                SyncBackendKind::WebDav,
                SyncConfig::WebDav {
                    endpoint,
                    username,
                    secret_ref,
                },
            ) if endpoint == &draft.endpoint && username == &draft.username => secret_ref.clone(),
            (
                SyncBackendKind::S3,
                SyncConfig::S3 {
                    endpoint,
                    region,
                    bucket,
                    access_key_id,
                    secret_ref,
                    ..
                },
            ) if endpoint == &draft.endpoint
                && region == &draft.region
                && bucket == &draft.bucket
                && access_key_id == &draft.access_key_id =>
            {
                Some(secret_ref.clone())
            }
            (
                SyncBackendKind::Git,
                SyncConfig::Git {
                    remote_url,
                    secret_ref,
                    ..
                },
            ) if remote_url == &draft.remote_url => secret_ref.clone(),
            _ => None,
        })
        .filter(|r| r.kind() == SecretKind::SyncBackendSecret);

    let backend_secret_ref = if !draft.entered_backend_secret.is_empty() {
        let fresh = SecretKeyRef::generate(SecretKind::SyncBackendSecret);
        staged_secrets.push((fresh.clone(), draft.entered_backend_secret));
        if let Some(prev) = previous_backend_ref {
            superseded_refs.push(prev);
        }
        Some(fresh)
    } else {
        if let Some(prev) = previous_backend_ref
            && scoped_existing_backend_ref.as_ref() != Some(&prev)
        {
            superseded_refs.push(prev);
        }
        scoped_existing_backend_ref
    };

    let backend = match draft.backend_kind {
        SyncBackendKind::WebDav => SyncConfig::WebDav {
            endpoint: draft.endpoint,
            username: draft.username,
            secret_ref: backend_secret_ref,
        },
        SyncBackendKind::S3 => {
            let secret_ref = backend_secret_ref.ok_or_else(|| {
                DomainError::Validation(i18n.text("sync", "s3_secret_required").into())
            })?;
            SyncConfig::S3 {
                endpoint: draft.endpoint,
                region: draft.region,
                bucket: draft.bucket,
                prefix: draft.prefix,
                path_style: draft.path_style,
                access_key_id: draft.access_key_id,
                secret_ref,
            }
        }
        SyncBackendKind::Git => SyncConfig::Git {
            remote_url: draft.remote_url,
            branch: draft.branch,
            local_directory: draft.local_directory,
            secret_ref: backend_secret_ref,
        },
    };
    backend.validate()?;

    let passphrase_ref = if !draft.entered_passphrase.is_empty() {
        let fresh = SecretKeyRef::generate(SecretKind::SyncPassphrase);
        staged_secrets.push((fresh.clone(), draft.entered_passphrase));
        if let Some(prev) = existing.passphrase_ref.clone() {
            superseded_refs.push(prev);
        }
        Some(fresh)
    } else {
        existing.passphrase_ref.clone()
    };

    let auto_sync_interval_mins = if draft.auto_interval_raw.is_empty() {
        None
    } else {
        let mins = draft
            .auto_interval_raw
            .parse::<u16>()
            .ok()
            .filter(|m| *m > 0)
            .ok_or_else(|| {
                DomainError::Validation(i18n.text("sync", "invalid_auto_interval").into())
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
    Ok(BuiltSyncSettings {
        settings,
        staged_secrets,
        superseded_refs,
    })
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

/// Render the Backup Settings card (`r=16px` `surface` card with `CapsLabel` eyebrow and `?` help).
pub fn render_backup_card(
    backup_ui: &BackupUiState,
    form: &BackupForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let theme = cx.theme();
    let toggle_sec = callbacks.on_toggle_backup_include_secrets.clone();
    let merge_cb = callbacks.on_set_backup_mode.clone();
    let replace_cb = callbacks.on_set_backup_mode.clone();
    let export_cb = callbacks.on_export_backup.clone();
    let import_cb = callbacks.on_import_backup.clone();

    let include_secrets_switch = Switch::new("backup-include-secrets")
        .cursor_pointer()
        .checked(backup_ui.include_secrets)
        .color(palette.accent)
        .on_click(move |_checked, w, cx| toggle_sec(w, cx));

    let mode_picker = h_flex()
        .gap(px(SPACE_XS))
        .items_center()
        .child(
            ui_button("backup-mode-merge")
                .compact()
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
            ui_button("backup-mode-replace")
                .compact()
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
        );

    let mut card = v_flex()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_SM))
                .child(
                    div()
                        .text_size(px(FONT_LABEL_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("backup", "title").to_uppercase()),
                )
                .child(settings_help_button(
                    i18n.text("backup", "title"),
                    SettingsHelp::from_section("backup-overview", "backup", "description", i18n),
                    palette,
                )),
        )
        .child(full_width_labeled_field(
            i18n.text("backup", "file_path"),
            Input::new(&form.path).into_any_element(),
            palette,
        ))
        .child(
            h_flex()
                .w_full()
                .gap(px(SPACE_MD))
                .flex_wrap()
                .child(labeled_field(
                    i18n.text("backup", "passphrase"),
                    180.0,
                    Input::new(&form.passphrase)
                        .mask_toggle()
                        .into_any_element(),
                    palette,
                ))
                .child(labeled_field(
                    i18n.text("backup", "confirm_passphrase"),
                    180.0,
                    Input::new(&form.confirm_passphrase)
                        .mask_toggle()
                        .into_any_element(),
                    palette,
                )),
        )
        .child(inset_hairline(palette))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_primary)
                        .child(i18n.text("backup", "include_secrets").to_string()),
                )
                .child(include_secrets_switch),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_primary)
                        .child(i18n.text("backup", "restore_mode").to_string()),
                )
                .child(mode_picker),
        )
        .child(inset_hairline(palette))
        .child(
            h_flex()
                .gap(px(SPACE_SM))
                .justify_end()
                .child(
                    ui_button_enabled("backup-import-btn", !backup_ui.in_progress)
                        .ghost()
                        .label(i18n.text("backup", "import_button"))
                        .on_click(move |_e, w, cx| import_cb(w, cx)),
                )
                .child(
                    ui_button_enabled("backup-export-btn", !backup_ui.in_progress)
                        .primary()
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
        let palette = UiPalette::of(cx);
        card = card.child(
            div()
                .text_xs()
                .text_color(palette.danger)
                .child(err.clone()),
        );
    } else if let Some(summary) = &backup_ui.last_summary {
        let palette = UiPalette::of(cx);
        let s = summary.servers.to_string();
        let i = summary.identities.to_string();
        let rd = summary.remote_desktops.to_string();
        let sec = summary.secrets.to_string();
        let key = if backup_ui.last_is_restore {
            "restore_success"
        } else {
            "export_success"
        };
        card = card.child(
            div()
                .text_xs()
                .text_color(palette.success)
                .child(i18n.format(
                    "backup",
                    key,
                    &[
                        ("servers", &s),
                        ("identities", &i),
                        ("remote_desktops", &rd),
                        ("secrets", &sec),
                    ],
                )),
        );
    }
    card.into_any_element()
}

fn vault_toggle_prerequisite_key(
    local_vault_initialized: bool,
    local_vault_unlocked: bool,
) -> Option<&'static str> {
    if !local_vault_initialized {
        Some("toggle_hint_initialize_first")
    } else if !local_vault_unlocked {
        Some("toggle_hint_unlock_first")
    } else {
        None
    }
}

/// Render the Headless Local Vault Settings card (`r=16px` `surface` card with `CapsLabel` eyebrow).
#[allow(clippy::too_many_arguments)]
pub fn render_vault_card(
    settings: &AppSettings,
    vault_status: VaultUiStatus,
    local_vault_initialized: bool,
    local_vault_unlocked: bool,
    form: &VaultForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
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

    let toggle_prereq_key =
        vault_toggle_prerequisite_key(local_vault_initialized, local_vault_unlocked);
    let can_toggle_vault = toggle_prereq_key.is_none();

    let use_vault_switch = Switch::new("vault-enable-toggle")
        .when(can_toggle_vault, |sw| sw.cursor_pointer())
        .checked(settings.use_local_vault)
        .disabled(!can_toggle_vault)
        .color(palette.accent)
        .on_click(move |_checked, w, cx| toggle_cb(w, cx));

    let mut card = v_flex()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap(px(SPACE_SM))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(SPACE_TIGHT))
                        .child(
                            div()
                                .text_size(px(FONT_LABEL_PX))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.ink_secondary)
                                .child(i18n.text("vault", "title").to_uppercase()),
                        )
                        .child(settings_help_button(
                            i18n.text("vault", "title"),
                            SettingsHelp::from_section(
                                "vault-overview",
                                "vault",
                                "description",
                                i18n,
                            ),
                            palette,
                        )),
                )
                .child(
                    div()
                        .px(px(SPACE_SM))
                        .py(px(SPACE_XXS))
                        .rounded(px(RADIUS_SM))
                        .bg(palette.pill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("vault", status_key).to_string()),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .child(
                    v_flex()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .gap(px(SPACE_XXS))
                        .child(
                            div()
                                .text_size(px(FONT_BODY_PX))
                                .text_color(palette.ink_primary)
                                .child(i18n.text("vault", "enable_toggle").to_string()),
                        )
                        .when_some(toggle_prereq_key, |col, hint_key| {
                            col.child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_tertiary)
                                    .child(i18n.text("vault", hint_key).to_string()),
                            )
                        }),
                )
                .child(use_vault_switch),
        )
        .child(inset_hairline(palette))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_primary)
                        .child(i18n.text("vault", "auto_lock_mins").to_string()),
                )
                .child(
                    h_flex()
                        .gap(px(SPACE_SM))
                        .items_center()
                        .child(div().w(px(88.0)).child(Input::new(&form.auto_lock_mins)))
                        .child(
                            ui_button("vault-save-autolock")
                                .ghost()
                                .label(i18n.text("common", "save"))
                                .on_click(move |_e, w, cx| auto_lock_cb(w, cx)),
                        ),
                ),
        )
        .child(inset_hairline(palette));

    if !local_vault_initialized {
        card = card
            .child(
                h_flex()
                    .w_full()
                    .gap(px(SPACE_MD))
                    .flex_wrap()
                    .child(labeled_field(
                        i18n.text("vault", "master_password"),
                        210.0,
                        Input::new(&form.master_password)
                            .mask_toggle()
                            .into_any_element(),
                        palette,
                    ))
                    .child(labeled_field(
                        i18n.text("vault", "confirm_password"),
                        210.0,
                        Input::new(&form.confirm_password)
                            .mask_toggle()
                            .into_any_element(),
                        palette,
                    )),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    ui_button("vault-create-btn")
                        .primary()
                        .label(i18n.text("vault", "create_button"))
                        .on_click(move |_e, w, cx| create_cb(w, cx)),
                ),
            );
    } else if !local_vault_unlocked {
        card = card.child(
            h_flex()
                .w_full()
                .gap(px(SPACE_SM))
                .items_end()
                .flex_wrap()
                .child(labeled_field(
                    i18n.text("vault", "master_password"),
                    210.0,
                    Input::new(&form.master_password)
                        .mask_toggle()
                        .into_any_element(),
                    palette,
                ))
                .child(
                    ui_button("vault-unlock-btn")
                        .primary()
                        .label(i18n.text("vault", "unlock_button"))
                        .on_click(move |_e, w, cx| unlock_cb(w, cx)),
                ),
        );
    } else {
        card = card
            .child(
                h_flex().justify_end().child(
                    ui_button("vault-lock-btn")
                        .danger()
                        .label(i18n.text("vault", "lock_button"))
                        .on_click(move |_e, w, cx| lock_cb(w, cx)),
                ),
            )
            .child(full_width_labeled_field(
                i18n.text("vault", "current_password"),
                Input::new(&form.current_password)
                    .mask_toggle()
                    .into_any_element(),
                palette,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(SPACE_MD))
                    .flex_wrap()
                    .child(labeled_field(
                        i18n.text("vault", "new_password"),
                        210.0,
                        Input::new(&form.new_password)
                            .mask_toggle()
                            .into_any_element(),
                        palette,
                    ))
                    .child(labeled_field(
                        i18n.text("vault", "confirm_password"),
                        210.0,
                        Input::new(&form.confirm_password)
                            .mask_toggle()
                            .into_any_element(),
                        palette,
                    )),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    ui_button("vault-rotate-btn")
                        .ghost()
                        .label(i18n.text("vault", "rotate_button"))
                        .on_click(move |_e, w, cx| rotate_cb(w, cx)),
                ),
            );
    }

    card.into_any_element()
}

/// Render the E2EE Sync Settings card (`r=16px` `surface` card with `CapsLabel` eyebrow).
pub fn render_sync_card(
    settings: &AppSettings,
    sync_ui: &SyncUiState,
    form: &SyncForm,
    i18n: &I18n,
    callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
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
            ui_button(id)
                .label(i18n.text("sync", key))
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| cb(kind, w, cx)),
        );
    }

    let mut card = v_flex()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_size(px(FONT_LABEL_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("sync", "title").to_uppercase()),
                )
                .child(
                    ui_button("sync-enabled-toggle")
                        .label(i18n.text("sync", "enabled_toggle"))
                        .when(settings.sync.enabled, ButtonVariants::primary)
                        .when(!settings.sync.enabled, ButtonVariants::ghost)
                        .on_click(move |_e, w, cx| toggle_enabled(w, cx)),
                ),
        )
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("sync", "description").to_string()),
        )
        .child(kind_row);

    match form.backend_kind {
        SyncBackendKind::WebDav => {
            card = card
                .child(full_width_labeled_field(
                    i18n.text("sync", "endpoint"),
                    Input::new(&form.endpoint).into_any_element(),
                    palette,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(SPACE_MD))
                        .flex_wrap()
                        .child(labeled_field(
                            i18n.text("sync", "username"),
                            210.0,
                            Input::new(&form.username).into_any_element(),
                            palette,
                        ))
                        .child(labeled_field(
                            i18n.text("sync", "secret_label"),
                            210.0,
                            Input::new(&form.backend_secret)
                                .mask_toggle()
                                .into_any_element(),
                            palette,
                        )),
                );
        }
        SyncBackendKind::S3 => {
            card = card
                .child(full_width_labeled_field(
                    i18n.text("sync", "endpoint"),
                    Input::new(&form.endpoint).into_any_element(),
                    palette,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(SPACE_MD))
                        .flex_wrap()
                        .child(labeled_field(
                            i18n.text("sync", "region"),
                            140.0,
                            Input::new(&form.region).into_any_element(),
                            palette,
                        ))
                        .child(labeled_field(
                            i18n.text("sync", "bucket"),
                            150.0,
                            Input::new(&form.bucket).into_any_element(),
                            palette,
                        ))
                        .child(labeled_field(
                            i18n.text("sync", "prefix"),
                            150.0,
                            Input::new(&form.prefix).into_any_element(),
                            palette,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(SPACE_MD))
                        .flex_wrap()
                        .child(labeled_field(
                            i18n.text("sync", "access_key_id"),
                            210.0,
                            Input::new(&form.access_key_id).into_any_element(),
                            palette,
                        ))
                        .child(labeled_field(
                            i18n.text("sync", "secret_label"),
                            210.0,
                            Input::new(&form.backend_secret)
                                .mask_toggle()
                                .into_any_element(),
                            palette,
                        )),
                )
                .child(
                    h_flex().w_full().items_center().child(
                        ui_button("sync-s3-path-style")
                            .label(i18n.text("sync", "path_style"))
                            .when(form.path_style, ButtonVariants::primary)
                            .when(!form.path_style, ButtonVariants::ghost)
                            .on_click(move |_e, w, cx| toggle_path_style(w, cx)),
                    ),
                );
        }
        SyncBackendKind::Git => {
            card = card
                .child(full_width_labeled_field(
                    i18n.text("sync", "remote_url"),
                    Input::new(&form.remote_url).into_any_element(),
                    palette,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(SPACE_MD))
                        .flex_wrap()
                        .child(labeled_field(
                            i18n.text("sync", "branch"),
                            150.0,
                            Input::new(&form.branch).into_any_element(),
                            palette,
                        ))
                        .child(labeled_field(
                            i18n.text("sync", "local_directory"),
                            230.0,
                            Input::new(&form.local_directory).into_any_element(),
                            palette,
                        )),
                )
                .child(full_width_labeled_field(
                    i18n.text("sync", "secret_label"),
                    Input::new(&form.backend_secret)
                        .mask_toggle()
                        .into_any_element(),
                    palette,
                ))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("sync", "git_credential_hint").to_string()),
                );
        }
    }

    card = card
        .child(
            h_flex()
                .w_full()
                .gap(px(SPACE_MD))
                .flex_wrap()
                .child(labeled_field(
                    i18n.text("sync", "passphrase"),
                    220.0,
                    Input::new(&form.passphrase)
                        .mask_toggle()
                        .into_any_element(),
                    palette,
                ))
                .child(labeled_field(
                    i18n.text("sync", "auto_interval_mins"),
                    220.0,
                    Input::new(&form.auto_interval_mins).into_any_element(),
                    palette,
                )),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .justify_end()
                .flex_wrap()
                .child(
                    ui_button_enabled("sync-save-btn", !sync_ui.in_progress)
                        .ghost()
                        .label(i18n.text("sync", "save_config"))
                        .on_click(move |_e, w, cx| save_cb(w, cx)),
                )
                .child(
                    ui_button_enabled("sync-test-btn", !sync_ui.in_progress)
                        .ghost()
                        .label(i18n.text("sync", "test_connection"))
                        .on_click(move |_e, w, cx| test_cb(w, cx)),
                )
                .child(
                    ui_button_enabled("sync-rebootstrap-btn", !sync_ui.in_progress)
                        .danger()
                        .label(i18n.text("sync", "rebootstrap"))
                        .on_click(move |_e, w, cx| rebootstrap_cb(w, cx)),
                )
                .child(
                    ui_button_enabled("sync-now-btn", !sync_ui.in_progress)
                        .primary()
                        .label(i18n.text("sync", "sync_now"))
                        .on_click(move |_e, w, cx| sync_cb(w, cx)),
                ),
        );

    if sync_ui.in_progress {
        card = card.child(
            div().text_xs().text_color(theme.muted_foreground).child(
                i18n.text(
                    "sync",
                    if sync_ui.testing {
                        "status_testing"
                    } else {
                        "status_syncing"
                    },
                )
                .to_string(),
            ),
        );
    } else if let Some(err) = &sync_ui.last_error {
        let palette = UiPalette::of(cx);
        card = card.child(
            div()
                .text_xs()
                .text_color(palette.danger)
                .child(err.clone()),
        );
    } else if let Some(report) = &sync_ui.last_report {
        let palette = UiPalette::of(cx);
        let up = report.uploaded.to_string();
        let down = report.downloaded.to_string();
        let del = report.deleted.to_string();
        let conf = report.conflicts_resolved.to_string();
        let pr = report.pruned_tombstones.to_string();
        card = card.child(
            div()
                .text_xs()
                .text_color(palette.success)
                .child(i18n.format(
                    "sync",
                    "last_report",
                    &[
                        ("uploaded", &up),
                        ("downloaded", &down),
                        ("deleted", &del),
                        ("conflicts", &conf),
                        ("pruned", &pr),
                    ],
                )),
        );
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
        assert!(!backup.last_is_restore);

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

    #[test]
    fn sync_form_scopes_existing_backend_secrets_and_stages_fresh_refs() {
        let old_backend_ref = SecretKeyRef::generate(SecretKind::SyncBackendSecret);
        let old_pass_ref = SecretKeyRef::generate(SecretKind::SyncPassphrase);
        let existing = SyncSettings {
            enabled: true,
            auto_sync_interval_mins: Some(15),
            device_id: Some("dev-1".into()),
            backend: Some(SyncConfig::S3 {
                endpoint: "https://s3.one.test".into(),
                region: "us-east-1".into(),
                bucket: "vault-a".into(),
                prefix: None,
                path_style: true,
                access_key_id: "AKIAOLD".into(),
                secret_ref: old_backend_ref.clone(),
            }),
            passphrase_ref: Some(old_pass_ref.clone()),
        };

        // Changing S3 bucket without entering a new backend secret rejects reusing old account ref.
        let switched_bucket = SyncFormDraft {
            backend_kind: SyncBackendKind::S3,
            endpoint: "https://s3.one.test".into(),
            username: None,
            region: "us-east-1".into(),
            bucket: "vault-b".into(),
            prefix: None,
            path_style: true,
            access_key_id: "AKIAOLD".into(),
            remote_url: String::new(),
            branch: "main".into(),
            local_directory: None,
            entered_backend_secret: String::new(),
            entered_passphrase: String::new(),
            auto_interval_raw: "15".into(),
        };
        assert!(matches!(
            resolve_sync_settings(&existing, "dev-1".into(), switched_bucket, &I18n::default()),
            Err(DomainError::Validation(_))
        ));

        // Same endpoint & replacing secrets stages fresh refs and preserves old refs as superseded.
        let replaced = SyncFormDraft {
            backend_kind: SyncBackendKind::S3,
            endpoint: "https://s3.one.test".into(),
            username: None,
            region: "us-east-1".into(),
            bucket: "vault-a".into(),
            prefix: None,
            path_style: true,
            access_key_id: "AKIAOLD".into(),
            remote_url: String::new(),
            branch: "main".into(),
            local_directory: None,
            entered_backend_secret: "new-s3-secret".into(),
            entered_passphrase: "new-sync-pass".into(),
            auto_interval_raw: "30".into(),
        };
        let built = resolve_sync_settings(&existing, "dev-1".into(), replaced, &I18n::default())
            .expect("valid replacement");
        assert_eq!(built.staged_secrets.len(), 2);
        assert_eq!(
            built.superseded_refs,
            vec![old_backend_ref.clone(), old_pass_ref.clone()]
        );
        assert_ne!(built.settings.passphrase_ref.as_ref(), Some(&old_pass_ref));
        let Some(SyncConfig::S3 { secret_ref, .. }) = &built.settings.backend else {
            panic!("expected S3 config");
        };
        assert_ne!(secret_ref, &old_backend_ref);

        // Switching WebDAV -> Git on another endpoint drops old WebDAV ref without reusing it.
        let switched_kind = SyncFormDraft {
            backend_kind: SyncBackendKind::Git,
            endpoint: String::new(),
            username: None,
            region: String::new(),
            bucket: String::new(),
            prefix: None,
            path_style: false,
            access_key_id: String::new(),
            remote_url: "ssh://git@git.two.test/vault.git".into(),
            branch: "main".into(),
            local_directory: None,
            entered_backend_secret: String::new(),
            entered_passphrase: String::new(),
            auto_interval_raw: String::new(),
        };
        let switched =
            resolve_sync_settings(&existing, "dev-1".into(), switched_kind, &I18n::default())
                .expect("git without token");
        assert_eq!(switched.superseded_refs, vec![old_backend_ref]);
        assert!(matches!(
            switched.settings.backend,
            Some(SyncConfig::Git {
                secret_ref: None,
                ..
            })
        ));
    }

    #[test]
    fn local_vault_toggle_requires_initialized_and_unlocked_vault() {
        assert_eq!(
            vault_toggle_prerequisite_key(false, false),
            Some("toggle_hint_initialize_first")
        );
        assert_eq!(
            vault_toggle_prerequisite_key(false, true),
            Some("toggle_hint_initialize_first")
        );
        assert_eq!(
            vault_toggle_prerequisite_key(true, false),
            Some("toggle_hint_unlock_first")
        );
        assert_eq!(vault_toggle_prerequisite_key(true, true), None);
    }
}

//! Action handlers and async task orchestration for Remote Desktop profiles,
//! Encrypted Backup/Restore, Headless Local Secret Vault, and E2EE Sync.

use std::path::PathBuf;

use domain::model::{
    BackupExportOptions, BackupRestoreMode, RemoteDesktopId, RemoteDesktopProtocol, SecretKeyRef,
    SharedFolderRule,
};
use domain::traits::{RemoteDesktopRepository, SecretStore, SettingsRepository};
use domain::{DomainError, SecretString};
use gpui_kit::{Context, Window};
use storage::{export_backup_to_file, restore_backup_from_file};
use tokio_util::sync::CancellationToken;

use super::sync_coordinator::{run_sync_cycle, test_sync_connection};
use super::vault_store::VaultUiStatus;
use super::{ToriiApp, UiEvent, current_epoch_ms};
use crate::app::state::{
    NavSection, PendingRebootstrapSyncDialog, PendingReplaceBackupDialog, TabStatus,
    WorkspaceTabTarget,
};
use crate::app::workspace::PaneTool;
use crate::views::remote_desktop::profile_panel::default_port_for_protocol;

impl ToriiApp {
    /// Open or focus a Remote Desktop workspace tab for `profile_id` and optionally auto-connect.
    pub(super) fn open_remote_desktop_tab(
        &mut self,
        profile_id: RemoteDesktopId,
        auto_connect: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .state
            .remote_desktops
            .iter()
            .find(|item| item.id == profile_id)
            .cloned()
        else {
            return;
        };

        let existing_workspace = self
            .state
            .workspace_tabs
            .iter()
            .find(|tab| tab.target == WorkspaceTabTarget::RemoteDesktop { profile_id })
            .map(|tab| tab.id);

        let workspace_id = if let Some(ws_id) = existing_workspace {
            self.state.active_tab_id = Some(ws_id);
            self.state.active_section = NavSection::Workspace;
            ws_id
        } else {
            self.state
                .open_remote_desktop_tab(profile_id, profile.name.clone())
        };

        self.ensure_pane(workspace_id, 1, PaneTool::RemoteDesktop, window, cx);
        self.sync_monitor_visibility(cx);

        if auto_connect
            && let Some(view) = self.remote_desktop_views.get(&(workspace_id, 1)).cloned()
        {
            view.update(cx, |v, view_cx| {
                v.connect_profile(profile_id, false, view_cx)
            });
        }
        cx.notify();
    }

    pub(super) fn set_remote_desktop_protocol(
        &mut self,
        protocol: RemoteDesktopProtocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev_default = default_port_for_protocol(self.remote_desktop_form.protocol);
        self.remote_desktop_form.protocol = protocol;
        let current_port = self
            .remote_desktop_form
            .port
            .read(cx)
            .value()
            .trim()
            .to_string();
        if current_port.is_empty() || current_port == prev_default.to_string() {
            let next_default = default_port_for_protocol(protocol).to_string();
            self.remote_desktop_form
                .port
                .update(cx, |i, cx| i.set_value(next_default, window, cx));
        }
        cx.notify();
    }

    pub(super) fn add_remote_desktop_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .remote_desktop_form
            .share_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        let local_path = self
            .remote_desktop_form
            .share_path
            .read(cx)
            .value()
            .trim()
            .to_string();
        let rule = SharedFolderRule {
            name,
            local_path,
            read_only: self.remote_desktop_form.share_read_only,
        };
        if let Err(err) = rule.validate() {
            self.state.toast_message = Some(err.to_string());
            cx.notify();
            return;
        }
        self.remote_desktop_form.shared_folders.push(rule);
        self.remote_desktop_form
            .share_name
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.remote_desktop_form
            .share_path
            .update(cx, |i, cx| i.set_value("", window, cx));
        cx.notify();
    }

    pub(super) fn handle_save_remote_desktop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now_ms = current_epoch_ms();
        let (profile, entered_password) = match self.remote_desktop_form.build_profile(now_ms, cx) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.state.toast_message = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        self.remote_desktop_form.clear_password(window, cx);

        let services = self.services.clone();
        let session_only = self.remote_desktop_form.session_only_password;
        let saved_msg = self.i18n.text("remote_desktop", "saved_toast").to_string();
        let keyring_notice = self
            .i18n
            .text("app", "keyring_unavailable_notice")
            .to_string();

        self.services.runtime.spawn(async move {
            let mut stored_new_ref: Option<SecretKeyRef> = None;
            if let (Some(secret_ref), Some(raw_pw)) = (&profile.secret_ref, entered_password) {
                let secret = SecretString::new(raw_pw);
                let result = if session_only {
                    services.secrets.set_session_only(secret_ref, secret)
                } else {
                    services.secrets.set_persistent(secret_ref, secret).await
                };
                match result {
                    Ok(()) => stored_new_ref = Some(secret_ref.clone()),
                    Err(DomainError::KeyringUnavailable) => {
                        drop(services.ui_tx.send(UiEvent::KeyringUnavailable(keyring_notice)));
                        return;
                    }
                    Err(err) => {
                        drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                        return;
                    }
                }
            }

            if let Err(err) = services.remote_desktops.save(&profile).await {
                if let Some(ref_to_delete) = stored_new_ref
                    && let Err(del_err) = services.secrets.delete(&ref_to_delete).await
                {
                    tracing::debug!(error = %del_err, "failed rollback of RDP secret after save error");
                }
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }

            let profiles = services.remote_desktops.list().await.unwrap_or_default();
            drop(services.ui_tx.send(UiEvent::RemoteDesktopProfilesUpdated(profiles)));
            drop(services.ui_tx.send(UiEvent::Toast(saved_msg)));
            Self::spawn_reload_data(services);
        });
        self.state.clear_remote_desktop_form = true;
        cx.notify();
    }

    pub(super) fn handle_delete_remote_desktop(
        &mut self,
        profile_id: RemoteDesktopId,
        cx: &mut Context<Self>,
    ) {
        let secret_ref = self
            .state
            .remote_desktops
            .iter()
            .find(|p| p.id == profile_id)
            .and_then(|p| p.secret_ref.clone());
        let deleted_msg = self
            .i18n
            .text("remote_desktop", "deleted_toast")
            .to_string();
        let services = self.services.clone();

        self.services.runtime.spawn(async move {
            if let Err(err) = services.remote_desktops.delete(profile_id).await {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            if let Some(reference) = secret_ref
                && let Err(err) = services.secrets.delete(&reference).await
            {
                tracing::debug!(error = %err, "failed deleting remote desktop password");
            }
            let profiles = services.remote_desktops.list().await.unwrap_or_default();
            drop(
                services
                    .ui_tx
                    .send(UiEvent::RemoteDesktopProfilesUpdated(profiles)),
            );
            drop(services.ui_tx.send(UiEvent::Toast(deleted_msg)));
        });
        if self.state.editing_remote_desktop_id == Some(profile_id) {
            self.state.editing_remote_desktop_id = None;
            self.state.clear_remote_desktop_form = true;
        }
        cx.notify();
    }

    pub(super) fn begin_edit_remote_desktop(
        &mut self,
        profile_id: RemoteDesktopId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .state
            .remote_desktops
            .iter()
            .find(|item| item.id == profile_id)
            .cloned()
        else {
            return;
        };
        self.state.editing_remote_desktop_id = Some(profile_id);
        self.remote_desktop_form.load_profile(&profile, window, cx);
        cx.notify();
    }

    pub(super) fn cancel_edit_remote_desktop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.editing_remote_desktop_id = None;
        self.remote_desktop_form.reset(None, window, cx);
        cx.notify();
    }

    pub(super) fn confirm_root_share_connect(&mut self, confirm: bool, cx: &mut Context<Self>) {
        let Some(dialog) = self.state.pending_root_shares.pop_front() else {
            return;
        };
        if confirm
            && let Some(view) = self
                .remote_desktop_views
                .get(&(dialog.workspace_id, dialog.pane_id))
                .cloned()
        {
            view.update(cx, |v, view_cx| {
                v.connect_profile(dialog.profile_id, true, view_cx);
            });
        }
        cx.notify();
    }

    pub(super) fn handle_tls_learned(
        &mut self,
        profile_id: RemoteDesktopId,
        fingerprint_sha256: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(profile) = self
            .state
            .remote_desktops
            .iter_mut()
            .find(|item| item.id == profile_id)
        {
            profile.tls_fingerprint_sha256 = Some(fingerprint_sha256);
            profile.updated_at_ms = current_epoch_ms();
            let updated = profile.clone();
            let services = self.services.clone();
            self.services.runtime.spawn(async move {
                if let Err(err) = services.remote_desktops.save(&updated).await {
                    tracing::warn!(error = %err, "failed persisting learned RDP TLS fingerprint");
                }
            });
            self.refresh_workflow_context(cx);
        }
        cx.notify();
    }

    pub(super) fn handle_remote_desktop_tab_status(
        &mut self,
        profile_id: RemoteDesktopId,
        status: TabStatus,
    ) {
        self.state.set_remote_desktop_tab_status(profile_id, status);
    }

    pub(super) fn handle_export_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path_raw = self
            .settings_form
            .backup
            .path
            .read(cx)
            .value()
            .trim()
            .to_string();
        let passphrase_raw = self
            .settings_form
            .backup
            .passphrase
            .read(cx)
            .value()
            .to_string();
        let confirm_raw = self
            .settings_form
            .backup
            .confirm_passphrase
            .read(cx)
            .value()
            .to_string();

        if path_raw.is_empty() {
            self.state.toast_message = Some(self.i18n.text("backup", "path_required").to_string());
            cx.notify();
            return;
        }
        if passphrase_raw.is_empty() {
            self.state.toast_message =
                Some(self.i18n.text("backup", "passphrase_required").to_string());
            cx.notify();
            return;
        }
        if passphrase_raw != confirm_raw {
            self.state.toast_message =
                Some(self.i18n.text("backup", "passphrase_mismatch").to_string());
            cx.notify();
            return;
        }
        self.settings_form.backup.clear_passphrases(window, cx);
        self.state.backup_ui.in_progress = true;
        self.state.backup_ui.last_error = None;
        cx.notify();

        let services = self.services.clone();
        let options = BackupExportOptions {
            include_secrets: self.state.backup_ui.include_secrets,
        };
        let passphrase = SecretString::new(passphrase_raw);
        let path = PathBuf::from(path_raw);

        self.services.runtime.spawn(async move {
            match export_backup_to_file(
                &services.storage,
                &services.secrets,
                &passphrase,
                options,
                &path,
            )
            .await
            {
                Ok(summary) => drop(services.ui_tx.send(UiEvent::BackupCompleted {
                    summary,
                    is_restore: false,
                })),
                Err(err) => drop(services.ui_tx.send(UiEvent::BackupFailed(err.to_string()))),
            }
        });
    }

    pub(super) fn handle_import_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path_raw = self
            .settings_form
            .backup
            .path
            .read(cx)
            .value()
            .trim()
            .to_string();
        let passphrase_raw = self
            .settings_form
            .backup
            .passphrase
            .read(cx)
            .value()
            .to_string();
        self.settings_form.backup.clear_passphrases(window, cx);

        if path_raw.is_empty() {
            self.state.toast_message = Some(self.i18n.text("backup", "path_required").to_string());
            cx.notify();
            return;
        }
        if passphrase_raw.is_empty() {
            self.state.toast_message =
                Some(self.i18n.text("backup", "passphrase_required").to_string());
            cx.notify();
            return;
        }

        let passphrase = SecretString::new(passphrase_raw);
        if self.state.backup_ui.mode == BackupRestoreMode::Replace {
            self.state.pending_replace_backup = Some(PendingReplaceBackupDialog {
                path: path_raw,
                passphrase,
            });
            cx.notify();
            return;
        }
        self.execute_backup_restore(path_raw, passphrase, BackupRestoreMode::Merge, cx);
    }

    pub(super) fn confirm_replace_backup(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.state.pending_replace_backup.take() else {
            return;
        };
        if confirmed {
            self.execute_backup_restore(
                pending.path,
                pending.passphrase,
                BackupRestoreMode::Replace,
                cx,
            );
        }
        cx.notify();
    }

    fn execute_backup_restore(
        &mut self,
        path_raw: String,
        passphrase: SecretString,
        mode: BackupRestoreMode,
        cx: &mut Context<Self>,
    ) {
        self.state.backup_ui.in_progress = true;
        self.state.backup_ui.last_error = None;
        let services = self.services.clone();
        let path = PathBuf::from(path_raw);
        self.services.runtime.spawn(async move {
            match restore_backup_from_file(
                &services.storage,
                &services.secrets,
                &passphrase,
                mode,
                &path,
            )
            .await
            {
                Ok(summary) => {
                    drop(services.ui_tx.send(UiEvent::BackupCompleted {
                        summary,
                        is_restore: true,
                    }));
                    Self::spawn_reload_data(services);
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::BackupFailed(err.to_string()))),
            }
        });
        cx.notify();
    }

    pub(super) fn handle_toggle_local_vault(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = !self.state.settings.use_local_vault;
        self.state.settings.use_local_vault = next;
        self.services.persistent_store.set_use_local_vault(next);
        self.save_settings(window, cx);
        self.refresh_vault_status_async();
    }

    pub(super) fn handle_save_vault_auto_lock(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self
            .settings_form
            .vault
            .auto_lock_mins
            .read(cx)
            .value()
            .trim()
            .to_string();
        let Ok(mins) = raw.parse::<u16>() else {
            self.state.toast_message =
                Some(self.i18n.text("vault", "invalid_auto_lock").to_string());
            cx.notify();
            return;
        };
        if mins > 10_080 {
            self.state.toast_message =
                Some(self.i18n.text("vault", "invalid_auto_lock").to_string());
            cx.notify();
            return;
        }
        self.state.settings.local_vault_auto_lock_mins = mins;
        self.services.persistent_store.set_auto_lock_mins(mins);
        self.save_settings(window, cx);
        self.refresh_vault_status_async();
    }

    pub(super) fn handle_vault_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pw = self
            .settings_form
            .vault
            .master_password
            .read(cx)
            .value()
            .to_string();
        let confirm = self
            .settings_form
            .vault
            .confirm_password
            .read(cx)
            .value()
            .to_string();
        self.settings_form.vault.clear_passwords(window, cx);
        if pw.is_empty() || pw != confirm {
            self.state.toast_message =
                Some(self.i18n.text("vault", "password_mismatch").to_string());
            cx.notify();
            return;
        }
        let services = self.services.clone();
        let ok_toast = self.i18n.text("vault", "created_toast").to_string();
        self.services.runtime.spawn(async move {
            match services
                .persistent_store
                .local_vault()
                .create(SecretString::new(pw))
                .await
            {
                Ok(()) => {
                    let status = services
                        .persistent_store
                        .status()
                        .await
                        .unwrap_or(VaultUiStatus::Unlocked);
                    drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                        status,
                        toast: Some(ok_toast),
                    }));
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
    }

    pub(super) fn handle_vault_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pw = self
            .settings_form
            .vault
            .master_password
            .read(cx)
            .value()
            .to_string();
        self.settings_form.vault.clear_passwords(window, cx);
        if pw.is_empty() {
            return;
        }
        let services = self.services.clone();
        let ok_toast = self.i18n.text("vault", "unlocked_toast").to_string();
        self.services.runtime.spawn(async move {
            match services
                .persistent_store
                .local_vault()
                .unlock(SecretString::new(pw))
                .await
            {
                Ok(()) => {
                    let status = services
                        .persistent_store
                        .status()
                        .await
                        .unwrap_or(VaultUiStatus::Unlocked);
                    drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                        status,
                        toast: Some(ok_toast),
                    }));
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
    }

    pub(super) fn handle_vault_lock(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        let services = self.services.clone();
        let ok_toast = self.i18n.text("vault", "locked_toast").to_string();
        self.services.runtime.spawn(async move {
            services.persistent_store.local_vault().lock().await;
            let status = services
                .persistent_store
                .status()
                .await
                .unwrap_or(VaultUiStatus::Locked);
            drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                status,
                toast: Some(ok_toast),
            }));
        });
    }

    pub(super) fn handle_vault_rotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .settings_form
            .vault
            .current_password
            .read(cx)
            .value()
            .to_string();
        let next = self
            .settings_form
            .vault
            .new_password
            .read(cx)
            .value()
            .to_string();
        let confirm = self
            .settings_form
            .vault
            .confirm_password
            .read(cx)
            .value()
            .to_string();
        self.settings_form.vault.clear_passwords(window, cx);
        if next.is_empty() || next != confirm {
            self.state.toast_message =
                Some(self.i18n.text("vault", "password_mismatch").to_string());
            cx.notify();
            return;
        }
        let services = self.services.clone();
        let ok_toast = self.i18n.text("vault", "rotated_toast").to_string();
        self.services.runtime.spawn(async move {
            match services
                .persistent_store
                .local_vault()
                .change_master_password(SecretString::new(current), SecretString::new(next))
                .await
            {
                Ok(()) => drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                    status: VaultUiStatus::Unlocked,
                    toast: Some(ok_toast),
                })),
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
    }

    pub(super) fn refresh_vault_status_async(&self) {
        let services = self.services.clone();
        self.services.runtime.spawn(async move {
            let status = services
                .persistent_store
                .status()
                .await
                .unwrap_or(VaultUiStatus::Disabled);
            drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                status,
                toast: None,
            }));
        });
    }

    pub(super) fn handle_sidebar_vault_action(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.state.vault_status {
            VaultUiStatus::Unlocked => self.handle_vault_lock(window, cx),
            VaultUiStatus::Locked | VaultUiStatus::Uninitialized => {
                self.state.active_section = NavSection::Settings;
                self.sync_monitor_visibility(cx);
                cx.notify();
            }
            VaultUiStatus::Disabled => {}
        }
    }

    pub(super) fn handle_toggle_sync_enabled(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.state.settings.sync.clone();
        next.enabled = !next.enabled;
        if let Err(err) = next.validate() {
            self.state.toast_message = Some(err.to_string());
            cx.notify();
            return;
        }
        self.state.settings.sync = next;
        self.save_settings(window, cx);
    }

    pub(super) fn handle_save_sync_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let device_id = self
            .state
            .settings
            .sync
            .device_id
            .clone()
            .unwrap_or_else(|| {
                format!(
                    "desktop-{}",
                    domain::model::FolderId::generate().as_canonical_string()
                )
            });

        let (next_sync, secrets_to_save) = match self.settings_form.sync.build_sync_settings(
            &self.state.settings.sync,
            device_id,
            cx,
        ) {
            Ok(built) => built,
            Err(err) => {
                self.state.toast_message = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        self.settings_form.sync.clear_secrets(window, cx);

        let mut candidate_settings = self.state.settings.clone();
        candidate_settings.sync = next_sync.clone();
        if let Err(err) = candidate_settings.validate() {
            self.state.toast_message = Some(err.to_string());
            cx.notify();
            return;
        }

        let services = self.services.clone();
        let ok_msg = self.i18n.text("sync", "config_saved").to_string();
        self.state.settings = candidate_settings.clone();

        self.services.runtime.spawn(async move {
            for (secret_ref, raw_val) in secrets_to_save {
                if let Err(err) = services
                    .secrets
                    .set_persistent(&secret_ref, SecretString::new(raw_val))
                    .await
                {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            }
            match services.settings.save(&candidate_settings).await {
                Ok(()) => {
                    services.sync_scheduler.reconfigure(
                        &services.runtime,
                        services.clone(),
                        services.persistent_store.clone(),
                        next_sync,
                    );
                    drop(services.ui_tx.send(UiEvent::Toast(ok_msg)));
                    Self::spawn_reload_data(services);
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
        cx.notify();
    }

    pub(super) fn handle_test_sync_connection(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.state.settings.sync.backend.clone() else {
            self.state.toast_message =
                Some(self.i18n.text("sync", "validation_required").to_string());
            cx.notify();
            return;
        };
        self.state.sync_ui.in_progress = true;
        self.state.sync_ui.last_error = None;
        let services = self.services.clone();
        self.services.runtime.spawn(async move {
            let outcome =
                test_sync_connection(&config, &services.secrets, CancellationToken::new()).await;
            drop(services.ui_tx.send(UiEvent::SyncTestFinished(outcome)));
        });
        cx.notify();
    }

    pub(super) fn handle_sync_now(&mut self, rebootstrap: bool, cx: &mut Context<Self>) {
        let sync_settings = self.state.settings.sync.clone();
        if let Err(err) = sync_settings.validate() {
            self.state.toast_message = Some(err.to_string());
            cx.notify();
            return;
        }
        if sync_settings.backend.is_none() || sync_settings.passphrase_ref.is_none() {
            self.state.toast_message =
                Some(self.i18n.text("sync", "validation_required").to_string());
            cx.notify();
            return;
        }

        self.state.sync_ui.in_progress = true;
        self.state.sync_ui.last_error = None;
        let services = self.services.clone();
        self.services.runtime.spawn(async move {
            match run_sync_cycle(
                &services,
                &sync_settings,
                rebootstrap,
                CancellationToken::new(),
            )
            .await
            {
                Ok(report) => {
                    drop(services.ui_tx.send(UiEvent::SyncCompleted {
                        report,
                        silent: false,
                    }));
                    Self::spawn_reload_data(services);
                }
                Err(error) => {
                    drop(services.ui_tx.send(UiEvent::SyncFailed {
                        error,
                        silent: false,
                    }));
                }
            }
        });
        cx.notify();
    }

    pub(super) fn handle_prompt_rebootstrap(&mut self, cx: &mut Context<Self>) {
        self.state.pending_rebootstrap_sync = Some(PendingRebootstrapSyncDialog {
            last_sync_at_ms: 0,
            tombstone_horizon_ms: 0,
        });
        cx.notify();
    }

    pub(super) fn confirm_rebootstrap_sync(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        let Some(_dialog) = self.state.pending_rebootstrap_sync.take() else {
            return;
        };
        if confirmed {
            self.handle_sync_now(true, cx);
        } else {
            cx.notify();
        }
    }
}

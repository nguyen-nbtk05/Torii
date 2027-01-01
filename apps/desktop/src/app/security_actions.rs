//! Action handlers and async task orchestration for Remote Desktop profiles,
//! Encrypted Backup/Restore, Headless Local Secret Vault, and E2EE Sync.

use std::collections::BTreeSet;
use std::path::PathBuf;

use domain::model::{
    BackupExportOptions, BackupRestoreMode, CloudflareAuthMode, RemoteDesktopId,
    RemoteDesktopProfile, RemoteDesktopProtocol, RemoteDesktopTransport, SecretKeyRef,
    SharedFolderRule, SyncConfig, SyncSettings, TransportKind,
};
use domain::traits::{
    IdentityRepository, RemoteDesktopRepository, SecretStore, ServerRepository, SettingsRepository,
};
use domain::{DomainError, DomainResult, SecretString};
use gpui_kit::{Context, Window};
use storage::{OsKeyringSecretStore, export_backup_to_file, restore_backup_from_file};

use super::sync_coordinator::{run_sync_cycle, test_sync_connection};
use super::vault_store::{SwitchablePersistentStore, VaultUiStatus};
use super::{AppServices, SettingsAckKind, ToriiApp, UiEvent, current_epoch_ms};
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

        // The first pane may have been closed while sibling panes remain; reuse an
        // existing Remote Desktop pane instead of recreating a hidden view at pane 1.
        let pane_id = self
            .state
            .workspace_layouts
            .get(&workspace_id)
            .map(|layout| {
                layout
                    .root
                    .first_tool(PaneTool::RemoteDesktop)
                    .unwrap_or(layout.active)
            })
            .unwrap_or(1);
        self.ensure_pane(workspace_id, pane_id, PaneTool::RemoteDesktop, window, cx);
        self.sync_monitor_visibility(cx);

        if auto_connect
            && let Some(view) = self
                .remote_desktop_views
                .get(&(workspace_id, pane_id))
                .cloned()
        {
            view.update(cx, |v, view_cx| v.connect_profile(profile_id, view_cx));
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
        connect_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now_ms = current_epoch_ms();
        let built = match self
            .remote_desktop_form
            .build_profile(now_ms, &self.i18n, cx)
        {
            Ok(parsed) => parsed,
            Err(err) => {
                self.state.toast_message = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        let profile = built.profile;
        let entered_password = built.entered_password;
        let superseded_ref = built.superseded_secret_ref;
        self.remote_desktop_form.clear_password(window, cx);

        let services = self.services.clone();
        let session_only = self.remote_desktop_form.session_only_password;
        let baseline_profile = self.remote_desktop_form.baseline_profile.clone();
        let saved_msg = self.i18n.text("remote_desktop", "saved_toast").to_string();
        let keyring_notice = self
            .i18n
            .text("app", "keyring_unavailable_notice")
            .to_string();

        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            // Reject stale form saves before touching secrets: a second save from the
            // same draft must not resurrect a superseded secret ref over a newer profile.
            let current_profile = match services.remote_desktops.get(profile.id).await {
                Ok(current) => current,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            if !remote_desktop_baseline_matches(
                baseline_profile.as_ref(),
                current_profile.as_ref(),
            ) {
                drop(services.ui_tx.send(UiEvent::Toast(
                    DomainError::SyncConflict(
                        "remote desktop profile changed since editing started; reopen it before saving"
                            .into(),
                    )
                    .to_string(),
                )));
                return;
            }
            let mut staged_new_ref: Option<SecretKeyRef> = None;
            if let (Some(secret_ref), Some(raw_pw)) = (&profile.secret_ref, entered_password) {
                let secret = SecretString::new(raw_pw);
                let result = if session_only {
                    services.secrets.set_session_only(secret_ref, secret)
                } else {
                    services.secrets.set_persistent(secret_ref, secret).await
                };
                match result {
                    Ok(()) => staged_new_ref = Some(secret_ref.clone()),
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
                if let Some(ref_to_delete) = staged_new_ref
                    && let Err(del_err) = services.secrets.delete(&ref_to_delete).await
                {
                    tracing::debug!(error = %del_err, "failed rollback of staged RDP secret after save error");
                }
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }

            if let Some(old_ref) = superseded_ref
                && let Err(del_err) = services.secrets.delete(&old_ref).await
                && !matches!(del_err, DomainError::SecretNotFound)
            {
                tracing::debug!(error = %del_err, "failed deleting superseded RDP password ref");
            }

            let profiles = services.remote_desktops.list().await.unwrap_or_default();
            drop(_settings_guard);
            drop(services.ui_tx.send(UiEvent::RemoteDesktopSaveSucceeded {
                profiles,
                saved_id: profile.id,
                toast: saved_msg,
                connect_after_save,
            }));
            Self::spawn_reload_data(services);
        });
        cx.notify();
    }

    pub(super) fn handle_delete_remote_desktop(
        &mut self,
        profile_id: RemoteDesktopId,
        cx: &mut Context<Self>,
    ) {
        let deleted_msg = self
            .i18n
            .text("remote_desktop", "deleted_toast")
            .to_string();
        let services = self.services.clone();

        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let secret_ref = match services.remote_desktops.get(profile_id).await {
                Ok(Some(profile)) => profile.secret_ref,
                Ok(None) => None,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            if let Err(err) = services.remote_desktops.delete(profile_id).await {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            if let Some(reference) = secret_ref
                && let Err(err) = services.secrets.delete(&reference).await
                && !matches!(err, DomainError::SecretNotFound)
            {
                tracing::debug!(error = %err, "failed deleting remote desktop password");
            }
            let profiles = services.remote_desktops.list().await.unwrap_or_default();
            drop(_settings_guard);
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
        self.state.remote_desktop_editor_open = true;
        self.remote_desktop_form.load_profile(&profile, window, cx);
        cx.notify();
    }

    pub(super) fn cancel_edit_remote_desktop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.editing_remote_desktop_id = None;
        self.state.remote_desktop_editor_open = false;
        self.remote_desktop_form.reset(None, window, cx);
        self.focus_active_terminal_if_workspace(window, cx);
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
            let approved_profile = dialog.approved_profile;
            view.update(cx, |v, view_cx| {
                v.confirm_approved_share_connect(approved_profile, view_cx);
            });
        }
        cx.notify();
    }

    pub(super) fn handle_tls_learned(
        &mut self,
        profile_id: RemoteDesktopId,
        host: String,
        port: u16,
        transport: RemoteDesktopTransport,
        fingerprint_sha256: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(profile) = self.state.remote_desktops.iter_mut().find(|item| {
            item.id == profile_id
                && item.protocol == RemoteDesktopProtocol::Rdp
                && item.host == host
                && item.port == port
                && item.transport == transport
                && item.tls_fingerprint_sha256.is_none()
        }) {
            profile.tls_fingerprint_sha256 = Some(fingerprint_sha256.clone());
            profile.updated_at_ms = current_epoch_ms().max(profile.updated_at_ms.saturating_add(1));
            let services = self.services.clone();
            self.services.runtime.spawn(async move {
                let _settings_guard = services.settings_lock.lock().await;
                let mut current = match services.remote_desktops.get(profile_id).await {
                    Ok(Some(item)) => item,
                    Ok(None) => {
                        tracing::debug!("skipped TLS fingerprint persistence for missing profile");
                        return;
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "skipped TLS fingerprint persistence after load error");
                        return;
                    }
                };
                if current.protocol != RemoteDesktopProtocol::Rdp
                    || current.host != host
                    || current.port != port
                    || current.transport != transport
                    || current.tls_fingerprint_sha256.is_some()
                {
                    tracing::debug!("skipped TLS fingerprint persistence after profile endpoint changed");
                    return;
                }
                current.tls_fingerprint_sha256 = Some(fingerprint_sha256);
                current.updated_at_ms = current_epoch_ms().max(current.updated_at_ms.saturating_add(1));
                match services.remote_desktops.save(&current).await {
                    Ok(()) => {
                        // Publish the persisted profiles so the UI copy tracks what
                        // is actually stored, not only the optimistic local update.
                        match services.remote_desktops.list().await {
                            Ok(profiles) => {
                                drop(services.ui_tx.send(UiEvent::RemoteDesktopProfilesUpdated(
                                    profiles,
                                )));
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "failed reloading remote desktop profiles after TLS fingerprint save");
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed persisting learned RDP TLS fingerprint");
                    }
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
            let _settings_guard = services.settings_lock.lock().await;
            match export_backup_to_file(
                &services.storage,
                services.secrets.persistent().as_ref(),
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
            let _settings_guard = services.settings_lock.lock().await;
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
                    drop(_settings_guard);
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let services = self.services.clone();
        let msg_requires_unlocked = self
            .i18n
            .text("vault", "enable_requires_unlocked")
            .to_string();
        let msg_unlock_first = self.i18n.text("vault", "unlock_before_switch").to_string();
        let msg_keyring_unavail = self.i18n.text("vault", "keyring_unavailable").to_string();
        let i18n = self.i18n.clone();

        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let mut latest = match services.settings.load().await {
                Ok(cfg) => cfg,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            let next_use_local = !latest.use_local_vault;
            let (initialized, unlocked) = match services.persistent_store.local_vault_flags().await
            {
                Ok(flags) => flags,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };

            if next_use_local {
                if !initialized || !unlocked {
                    drop(services.ui_tx.send(UiEvent::Toast(msg_requires_unlocked)));
                    return;
                }
            } else {
                let keyring_ok = tokio::task::spawn_blocking(OsKeyringSecretStore::is_available)
                    .await
                    .unwrap_or(false);
                if !keyring_ok {
                    drop(services.ui_tx.send(UiEvent::Toast(msg_keyring_unavail)));
                    return;
                }
                if initialized && !unlocked {
                    drop(services.ui_tx.send(UiEvent::Toast(msg_unlock_first)));
                    return;
                }
            }

            let active_refs = match collect_active_secret_refs(&services, &latest).await {
                Ok(refs) => refs,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };

            let (source, destination): (&dyn SecretStore, &dyn SecretStore) = if next_use_local {
                (
                    services.persistent_store.os_keyring(),
                    services.persistent_store.local_vault(),
                )
            } else {
                (
                    services.persistent_store.local_vault(),
                    services.persistent_store.os_keyring(),
                )
            };

            let (migrated_count, rollback_entries) =
                match migrate_active_secrets(source, destination, &active_refs).await {
                    Ok(res) => res,
                    Err(err) => {
                        let detail = err.to_string();
                        drop(services.ui_tx.send(UiEvent::Toast(i18n.format(
                            "vault",
                            "switch_failed_migration",
                            &[("error", &detail)],
                        ))));
                        return;
                    }
                };

            latest.use_local_vault = next_use_local;
            if let Err(err) = latest.validate() {
                rollback_migrated_secrets(destination, &rollback_entries).await;
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            if let Err(err) = services.settings.save(&latest).await {
                rollback_migrated_secrets(destination, &rollback_entries).await;
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }

            services
                .persistent_store
                .set_use_local_vault(next_use_local);
            let status = services
                .persistent_store
                .status()
                .await
                .unwrap_or(VaultUiStatus::Disabled);
            let (final_init, final_unlocked) = services
                .persistent_store
                .local_vault_flags()
                .await
                .unwrap_or((initialized, unlocked));
            let migrated_text = migrated_count.to_string();
            let toast = i18n.format("vault", "switched_toast", &[("migrated", &migrated_text)]);
            drop(services.ui_tx.send(UiEvent::VaultSwitchSucceeded {
                settings: latest,
                status,
                initialized: final_init,
                unlocked: final_unlocked,
                toast,
            }));
            drop(_settings_guard);
            Self::spawn_reload_data(services);
        });
        cx.notify();
    }

    pub(super) fn handle_save_vault_auto_lock(
        &mut self,
        _window: &mut Window,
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
        self.vault_autolock_save_seq = self.vault_autolock_save_seq.wrapping_add(1);
        let save_seq = self.vault_autolock_save_seq;
        let services = self.services.clone();
        let saved_msg = self.i18n.text("settings", "saved_toast").to_string();
        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let mut latest = match services.settings.load().await {
                Ok(cfg) => cfg,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            latest.local_vault_auto_lock_mins = mins;
            if let Err(err) = latest.validate() {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            if let Err(err) = services.settings.save(&latest).await {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            services.persistent_store.set_auto_lock_mins(mins);
            drop(services.ui_tx.send(UiEvent::SettingsSaved {
                kind: SettingsAckKind::VaultAutoLock(save_seq),
                settings: latest,
            }));
            drop(services.ui_tx.send(UiEvent::Toast(saved_msg)));
            drop(_settings_guard);
            Self::spawn_reload_data(services);
        });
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
                    let (status, initialized, unlocked) =
                        query_vault_snapshot(&services.persistent_store).await;
                    drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                        status,
                        initialized,
                        unlocked,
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
                    let (status, initialized, unlocked) =
                        query_vault_snapshot(&services.persistent_store).await;
                    drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                        status,
                        initialized,
                        unlocked,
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
            // Serialize against settings commits (vault switch, sync config) so a
            // lock cannot interleave with a routing flip; release before querying.
            let settings_guard = services.settings_lock.lock().await;
            services.persistent_store.local_vault().lock().await;
            drop(settings_guard);
            let (status, initialized, unlocked) =
                query_vault_snapshot(&services.persistent_store).await;
            drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                status,
                initialized,
                unlocked,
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
                Ok(()) => {
                    let (status, initialized, unlocked) =
                        query_vault_snapshot(&services.persistent_store).await;
                    drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                        status,
                        initialized,
                        unlocked,
                        toast: Some(ok_toast),
                    }));
                }
                Err(err) => drop(services.ui_tx.send(UiEvent::Toast(err.to_string()))),
            }
        });
    }

    pub(super) fn refresh_vault_status_async(&self) {
        let services = self.services.clone();
        self.services.runtime.spawn(async move {
            let (status, initialized, unlocked) =
                query_vault_snapshot(&services.persistent_store).await;
            drop(services.ui_tx.send(UiEvent::VaultStatusChanged {
                status,
                initialized,
                unlocked,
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut candidate = self.state.settings.sync.clone();
        candidate.enabled = !candidate.enabled;
        if let Err(err) = candidate.validate() {
            self.state.toast_message = Some(err.to_string());
            cx.notify();
            return;
        }
        let target_enabled = candidate.enabled;
        let services = self.services.clone();
        let saved_msg = self.i18n.text("settings", "saved_toast").to_string();

        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let mut latest = match services.settings.load().await {
                Ok(cfg) => cfg,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            latest.sync.enabled = target_enabled;
            if let Err(err) = latest.validate() {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            if let Err(err) = services.settings.save(&latest).await {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }
            let updated_sync = latest.sync;
            services.sync_scheduler.reconfigure(
                &services.runtime,
                services.clone(),
                services.persistent_store.clone(),
                updated_sync.clone(),
            );
            drop(services.ui_tx.send(UiEvent::SyncConfigSaved {
                sync: updated_sync,
                refresh_form: false,
                toast: saved_msg,
            }));
            drop(_settings_guard);
            Self::spawn_reload_data(services);
        });
        cx.notify();
    }

    pub(super) fn handle_save_sync_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expected_base_sync = self.state.settings.sync.clone();
        let device_id = expected_base_sync.device_id.clone().unwrap_or_else(|| {
            format!(
                "desktop-{}",
                domain::model::FolderId::generate().as_canonical_string()
            )
        });

        let built = match self.settings_form.sync.build_sync_settings(
            &expected_base_sync,
            device_id,
            &self.i18n,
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

        let services = self.services.clone();
        let ok_msg = self.i18n.text("sync", "config_saved").to_string();
        let stale_msg = self.i18n.text("sync", "stale_draft_conflict").to_string();

        self.services.runtime.spawn(async move {
            let _settings_guard = services.settings_lock.lock().await;
            let mut latest = match services.settings.load().await {
                Ok(cfg) => cfg,
                Err(err) => {
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            };
            if !is_sync_draft_fresh(&latest.sync, &expected_base_sync) {
                drop(services.ui_tx.send(UiEvent::Toast(stale_msg)));
                drop(_settings_guard);
                Self::spawn_reload_data(services);
                return;
            }
            latest.sync = built.settings;
            if let Err(err) = latest.validate() {
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }

            let persistent = services.secrets.persistent().as_ref();
            let mut written_staged = Vec::with_capacity(built.staged_secrets.len());
            for (secret_ref, raw_val) in built.staged_secrets {
                written_staged.push(secret_ref.clone());
                if let Err(err) = persistent
                    .set(&secret_ref, SecretString::new(raw_val))
                    .await
                {
                    rollback_copied_secrets(persistent, &written_staged).await;
                    drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                    return;
                }
            }

            if let Err(err) = services.settings.save(&latest).await {
                rollback_copied_secrets(persistent, &written_staged).await;
                drop(services.ui_tx.send(UiEvent::Toast(err.to_string())));
                return;
            }

            for old_ref in built.superseded_refs {
                if let Err(del_err) = persistent.delete(&old_ref).await
                    && !matches!(del_err, DomainError::SecretNotFound)
                {
                    tracing::debug!(error = %del_err, "failed removing superseded sync credential ref");
                }
            }

            let saved_sync = latest.sync;
            services.sync_scheduler.reconfigure(
                &services.runtime,
                services.clone(),
                services.persistent_store.clone(),
                saved_sync.clone(),
            );
            drop(services.ui_tx.send(UiEvent::SyncConfigSaved {
                sync: saved_sync,
                refresh_form: true,
                toast: ok_msg,
            }));
            drop(_settings_guard);
            Self::spawn_reload_data(services);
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
        self.state.sync_ui.testing = true;
        self.state.sync_ui.last_error = None;
        let services = self.services.clone();
        let cancel = services.manual_sync_cancel.child_token();
        let tasks = services.manual_sync_tasks.clone();
        self.services.runtime.spawn(tasks.track_future(async move {
            let outcome = test_sync_connection(&config, &services.secrets, cancel).await;
            drop(services.ui_tx.send(UiEvent::SyncTestFinished(outcome)));
        }));
        cx.notify();
    }

    pub(super) fn handle_sync_now(&mut self, rebootstrap: bool, cx: &mut Context<Self>) {
        self.state.sync_ui.in_progress = true;
        self.state.sync_ui.testing = false;
        self.state.sync_ui.last_error = None;
        let services = self.services.clone();
        let validation_required_msg = self.i18n.text("sync", "validation_required").to_string();
        let cancel = services.manual_sync_cancel.child_token();
        let tasks = services.manual_sync_tasks.clone();
        self.services.runtime.spawn(tasks.track_future(async move {
            let sync_settings = {
                let _settings_guard = services.settings_lock.lock().await;
                match services.settings.load().await {
                    Ok(cfg) => cfg.sync,
                    Err(error) => {
                        drop(services.ui_tx.send(UiEvent::SyncFailed {
                            error,
                            silent: false,
                        }));
                        return;
                    }
                }
            };
            if let Err(error) = sync_settings.validate() {
                drop(services.ui_tx.send(UiEvent::SyncFailed {
                    error,
                    silent: false,
                }));
                return;
            }
            if sync_settings.backend.is_none() || sync_settings.passphrase_ref.is_none() {
                drop(services.ui_tx.send(UiEvent::SyncFailed {
                    error: DomainError::Validation(validation_required_msg),
                    silent: false,
                }));
                return;
            }

            match run_sync_cycle(&services, &sync_settings, rebootstrap, cancel).await {
                Ok(report) => {
                    drop(services.ui_tx.send(UiEvent::SyncCompleted {
                        report,
                        silent: false,
                    }));
                }
                Err(error) => {
                    drop(services.ui_tx.send(UiEvent::SyncFailed {
                        error,
                        silent: false,
                    }));
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn handle_prompt_rebootstrap(&mut self, cx: &mut Context<Self>) {
        self.state.pending_rebootstrap_sync = Some(PendingRebootstrapSyncDialog {
            stale_history: None,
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

async fn query_vault_snapshot(store: &SwitchablePersistentStore) -> (VaultUiStatus, bool, bool) {
    let status = store.status().await.unwrap_or(VaultUiStatus::Disabled);
    let (initialized, unlocked) = store.local_vault_flags().await.unwrap_or((false, false));
    (status, initialized, unlocked)
}

async fn collect_active_secret_refs(
    services: &AppServices,
    settings: &domain::model::AppSettings,
) -> DomainResult<Vec<SecretKeyRef>> {
    let mut refs = BTreeSet::new();
    for identity in services.identities.list().await? {
        if let Some(r) = identity.secret_ref {
            refs.insert(r);
        }
        if let Some(r) = identity.passphrase_ref {
            refs.insert(r);
        }
    }
    for server in services.servers.list().await? {
        if let Some(r) = server.secret_ref {
            refs.insert(r);
        }
        if let Some(r) = server.passphrase_ref {
            refs.insert(r);
        }
        if let TransportKind::CloudflareAccessWs { auth, .. } = server.transport {
            match auth {
                CloudflareAuthMode::ServiceToken { secret_ref, .. } => {
                    refs.insert(secret_ref);
                }
                CloudflareAuthMode::InteractiveSso { jwt_ref, .. } => {
                    if let Some(r) = jwt_ref {
                        refs.insert(r);
                    }
                }
            }
        }
    }
    for profile in services.remote_desktops.list().await? {
        if let Some(r) = profile.secret_ref {
            refs.insert(r);
        }
    }
    if let Some(backend) = &settings.sync.backend {
        match backend {
            SyncConfig::WebDav { secret_ref, .. } | SyncConfig::Git { secret_ref, .. } => {
                if let Some(r) = secret_ref {
                    refs.insert(r.clone());
                }
            }
            SyncConfig::S3 { secret_ref, .. } => {
                refs.insert(secret_ref.clone());
            }
        }
    }
    if let Some(r) = &settings.sync.passphrase_ref {
        refs.insert(r.clone());
    }
    Ok(refs.into_iter().collect())
}

fn is_sync_draft_fresh(latest: &SyncSettings, expected_base: &SyncSettings) -> bool {
    latest == expected_base
}

/// A create-save is fresh only when no profile with the new ID exists yet; an
/// edit-save is fresh only when the stored profile still equals the loaded baseline.
fn remote_desktop_baseline_matches(
    baseline: Option<&RemoteDesktopProfile>,
    current: Option<&RemoteDesktopProfile>,
) -> bool {
    match (baseline, current) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

async fn migrate_active_secrets(
    source: &dyn SecretStore,
    destination: &dyn SecretStore,
    refs: &[SecretKeyRef],
) -> DomainResult<(usize, Vec<(SecretKeyRef, Option<SecretString>)>)> {
    let mut migrated = Vec::new();
    for secret_ref in refs {
        let source_secret = match source.get(secret_ref).await {
            Ok(secret) => secret,
            Err(DomainError::SecretNotFound) => continue,
            Err(err) => {
                rollback_migrated_secrets(destination, &migrated).await;
                return Err(err);
            }
        };
        let previous_dest = match destination.get(secret_ref).await {
            Ok(existing) => {
                if existing.expose_secret() == source_secret.expose_secret() {
                    continue;
                }
                Some(existing)
            }
            Err(DomainError::SecretNotFound) => None,
            Err(err) => {
                rollback_migrated_secrets(destination, &migrated).await;
                return Err(err);
            }
        };
        // Record before writing so a durability failure after the destination
        // persisted the value still rolls this key back.
        migrated.push((secret_ref.clone(), previous_dest));
        if let Err(err) = destination.set(secret_ref, source_secret).await {
            rollback_migrated_secrets(destination, &migrated).await;
            return Err(err);
        }
    }
    Ok((migrated.len(), migrated))
}

async fn rollback_migrated_secrets(
    destination: &dyn SecretStore,
    entries: &[(SecretKeyRef, Option<SecretString>)],
) {
    for (secret_ref, previous) in entries.iter().rev() {
        match previous {
            Some(old_value) => {
                if let Err(err) = destination.set(secret_ref, old_value.clone()).await {
                    tracing::debug!(error = %err, "failed restoring prior destination secret during rollback");
                }
            }
            None => {
                if let Err(err) = destination.delete(secret_ref).await
                    && !matches!(err, DomainError::SecretNotFound)
                {
                    tracing::debug!(error = %err, "failed removing migrated secret during rollback");
                }
            }
        }
    }
}

async fn rollback_copied_secrets(destination: &dyn SecretStore, refs: &[SecretKeyRef]) {
    for secret_ref in refs.iter().rev() {
        if let Err(err) = destination.delete(secret_ref).await
            && !matches!(err, DomainError::SecretNotFound)
        {
            tracing::debug!(error = %err, "failed removing copied secret during rollback");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    use domain::model::SecretKind;
    use domain::traits::BoxFuture;

    use super::*;

    #[derive(Default)]
    struct FaultyDestStore {
        entries: StdMutex<HashMap<SecretKeyRef, String>>,
        fail_on_nth_set: StdMutex<Option<usize>>,
    }

    impl SecretStore for FaultyDestStore {
        fn get<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
        ) -> BoxFuture<'a, DomainResult<SecretString>> {
            let res = {
                let guard = self.entries.lock().expect("lock");
                guard
                    .get(reference)
                    .map(|s| SecretString::new(s.clone()))
                    .ok_or(DomainError::SecretNotFound)
            };
            Box::pin(async move { res })
        }

        fn set<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
            value: SecretString,
        ) -> BoxFuture<'a, DomainResult<()>> {
            let mut n_guard = self.fail_on_nth_set.lock().expect("lock");
            if let Some(remaining) = *n_guard {
                if remaining == 0 {
                    *n_guard = None;
                    return Box::pin(async { Err(DomainError::KeyringUnavailable) });
                }
                *n_guard = Some(remaining - 1);
            }
            self.entries
                .lock()
                .expect("lock")
                .insert(reference.clone(), value.expose_secret().to_string());
            Box::pin(async { Ok(()) })
        }

        fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
            let removed = self.entries.lock().expect("lock").remove(reference);
            Box::pin(async move {
                if removed.is_some() {
                    Ok(())
                } else {
                    Err(DomainError::SecretNotFound)
                }
            })
        }

        fn is_persistent(&self) -> bool {
            true
        }
    }

    #[test]
    fn baseline_match_rejects_stale_form_saves() {
        let make = |updated_at_ms| RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: None,
            name: "lab".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "localhost".into(),
            port: 3389,
            username: None,
            domain: None,
            secret_ref: Some(SecretKeyRef::generate(SecretKind::RemoteDesktopPassword)),
            transport: RemoteDesktopTransport::DirectTcp,
            options: Default::default(),
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms,
        };
        let baseline = make(10);
        let unchanged = baseline.clone();
        let mut changed = baseline.clone();
        changed.updated_at_ms = 20;
        assert!(remote_desktop_baseline_matches(
            Some(&baseline),
            Some(&unchanged)
        ));
        assert!(!remote_desktop_baseline_matches(
            Some(&baseline),
            Some(&changed)
        ));
        assert!(!remote_desktop_baseline_matches(Some(&baseline), None));
        assert!(remote_desktop_baseline_matches(None, None));
        assert!(!remote_desktop_baseline_matches(None, Some(&baseline)));
    }

    #[tokio::test]
    async fn migrate_active_secrets_overwrites_stale_values_and_rolls_back_all_writes_on_error() {
        let src = storage::SessionSecretCache::new();
        let unchanged_ref = SecretKeyRef::generate(SecretKind::Password);
        let stale_dst_ref = SecretKeyRef::generate(SecretKind::Password);
        let first_new_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        let second_new_ref = SecretKeyRef::generate(SecretKind::SyncPassphrase);

        src.set(&unchanged_ref, SecretString::new("same-val"))
            .await
            .unwrap();
        src.set(&stale_dst_ref, SecretString::new("fresh-active"))
            .await
            .unwrap();
        src.set(&first_new_ref, SecretString::new("rdp-pw"))
            .await
            .unwrap();
        src.set(&second_new_ref, SecretString::new("sync-pass"))
            .await
            .unwrap();

        let dst = FaultyDestStore {
            entries: StdMutex::new(HashMap::from([
                (unchanged_ref.clone(), "same-val".to_string()),
                (stale_dst_ref.clone(), "stale-old-dest".to_string()),
            ])),
            // Write 0 updates `stale_dst_ref`, Write 1 writes `first_new_ref`, Write 2 fails.
            fail_on_nth_set: StdMutex::new(Some(2)),
        };

        let refs = vec![
            unchanged_ref.clone(),
            stale_dst_ref.clone(),
            first_new_ref.clone(),
            second_new_ref.clone(),
        ];
        let err = migrate_active_secrets(&src, &dst, &refs)
            .await
            .expect_err("third write should fail and trigger rollback");
        assert!(matches!(err, DomainError::KeyringUnavailable));

        // Stale destination value was restored to its pre-migration secret; newly added ref was removed.
        assert_eq!(
            dst.get(&unchanged_ref).await.unwrap().expose_secret(),
            "same-val"
        );
        assert_eq!(
            dst.get(&stale_dst_ref).await.unwrap().expose_secret(),
            "stale-old-dest"
        );
        assert!(matches!(
            dst.get(&first_new_ref).await,
            Err(DomainError::SecretNotFound)
        ));

        // Clean migration overwrites stale entry + copies missing ones while skipping unchanged ref.
        *dst.fail_on_nth_set.lock().unwrap() = None;
        let (count, rollback) = migrate_active_secrets(&src, &dst, &refs).await.unwrap();
        assert_eq!(count, 3);
        assert_eq!(rollback.len(), 3);
        assert_eq!(
            dst.get(&stale_dst_ref).await.unwrap().expose_secret(),
            "fresh-active"
        );
        assert_eq!(
            dst.get(&first_new_ref).await.unwrap().expose_secret(),
            "rdp-pw"
        );
        assert_eq!(
            dst.get(&second_new_ref).await.unwrap().expose_secret(),
            "sync-pass"
        );

        // Simulated SQLite save failure rolls back destination back to pre-migration values.
        rollback_migrated_secrets(&dst, &rollback).await;
        assert_eq!(
            dst.get(&stale_dst_ref).await.unwrap().expose_secret(),
            "stale-old-dest"
        );
        assert!(matches!(
            dst.get(&first_new_ref).await,
            Err(DomainError::SecretNotFound)
        ));
    }

    #[test]
    fn stale_sync_draft_check_rejects_concurrent_changes() {
        let base = SyncSettings {
            enabled: false,
            auto_sync_interval_mins: Some(15),
            ..SyncSettings::default()
        };
        assert!(is_sync_draft_fresh(&base, &base));

        let toggled = SyncSettings {
            enabled: true,
            ..base.clone()
        };
        assert!(!is_sync_draft_fresh(&toggled, &base));
    }
}

//! Native GPU desktop application composition root (GPUI + `gpui-kit`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use {editor as _, monitor as _, remote as _, sync as _};

mod app;
mod components;
mod platform;
mod theme;
mod views;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::traits::SettingsRepository;
use gpui_kit::{AppContext, Bounds, Size, TaskExt, WindowBounds, WindowOptions, px, size};
use storage::{SqliteSettingsRepository, StorageHandle};

use crate::app::runtime::AsyncRuntime;
use crate::app::{AppServices, ToriiApp};
use crate::platform::database_path;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    platform::register_restart_for_updates();

    let runtime = match AsyncRuntime::new() {
        Ok(rt) => rt,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize Tokio runtime");
            return;
        }
    };

    let db_path = database_path();
    let (storage, recovery_notice) = match StorageHandle::open(&db_path) {
        Ok(result) => result,
        Err(err) => {
            tracing::error!(error = %err, "failed to open Torii SQLite database");
            return;
        }
    };

    if let Some(notice) = &recovery_notice {
        tracing::warn!(
            quarantine = %notice.quarantine_path.display(),
            "corrupted SQLite database quarantined and recreated"
        );
    }

    let settings_repo = SqliteSettingsRepository::new(storage.clone());
    let initial_settings = match runtime.block_on(settings_repo.load()) {
        Ok(settings) => settings,
        Err(err) => {
            // Never activate secret operations on assumed-default settings: the
            // vault routing in a failed load is unknown, not "disabled". Defaults
            // are only reached via Ok when the repository reports no settings row.
            tracing::error!(
                error = %err,
                "failed to load initial settings; refusing to start with unknown vault routing"
            );
            return;
        }
    };
    let (services, ui_rx) =
        AppServices::build(runtime.clone(), storage, &initial_settings, recovery_notice);

    let shutdown_drain = Arc::new({
        let completed = AtomicBool::new(false);
        let shutdown_runtime = runtime.clone();
        let shutdown_pool = services.pool.clone();
        let shutdown_forwards = services.forward_manager.clone();
        let shutdown_ptys = services.local_ptys.clone();
        let shutdown_remote_desktops = services.remote_desktops_registry.clone();
        let shutdown_sync = services.sync_scheduler.clone();
        let shutdown_manual_sync = services.manual_sync_cancel.clone();
        let shutdown_manual_tasks = services.manual_sync_tasks.clone();
        let shutdown_vault = services.persistent_store.local_vault().clone();
        let shutdown_cycle_lock = services.sync_cycle_lock.clone();
        let shutdown_settings_lock = services.settings_lock.clone();
        move || {
            if completed.swap(true, Ordering::AcqRel) {
                return;
            }
            shutdown_runtime.block_on(async {
                shutdown_manual_sync.cancel();
                shutdown_manual_tasks.close();
                shutdown_sync
                    .shutdown(std::time::Duration::from_secs(3))
                    .await;
                if tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    shutdown_manual_tasks.wait(),
                )
                .await
                .is_err()
                {
                    tracing::warn!("manual sync tasks exceeded the graceful shutdown window");
                }
                // Locking the vault mid-apply would fail secret writes and leave SQLite and
                // the secret store diverged, so wait out any in-flight apply/rollback first.
                // Lock order matches run_sync_cycle (cycle lock, then settings lock).
                {
                    let _cycle_guard = shutdown_cycle_lock.lock().await;
                    let _settings_guard = shutdown_settings_lock.lock().await;
                    shutdown_vault.lock().await;
                }
                shutdown_remote_desktops
                    .shutdown(std::time::Duration::from_secs(3))
                    .await;
                shutdown_pool.begin_shutdown();
                shutdown_ptys
                    .shutdown(std::time::Duration::from_secs(3))
                    .await;
                match tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    shutdown_forwards.shutdown(),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(error = %err, "port forwarding shutdown failed")
                    }
                    Err(_) => {
                        tracing::warn!(
                            "port forwarding shutdown timed out; continuing pool shutdown"
                        )
                    }
                }
                shutdown_pool.shutdown().await;
            });
        }
    });
    let quit_shutdown_drain = Arc::clone(&shutdown_drain);

    gpui_kit::application()
        .with_assets(components::ui::ToriiAssets)
        .run(move |cx| {
            theme::register_bundled_fonts(cx);
            gpui_kit::init(cx);

            // Run the graceful shutdown drain synchronously inside `on_app_quit`
            // (before returning the future) so Windows `WM_ENDSESSION` upgrades
            // (`/CLOSEAPPLICATIONS`) finish any active sync apply/rollback before
            // GPUI's Windows backend invokes `std::process::exit(0)` and without
            // being truncated by GPUI's 200 ms async quit-observer timeout.
            let on_quit_drain = Arc::clone(&quit_shutdown_drain);
            cx.on_app_quit(move |_cx| {
                on_quit_drain();
                async {}
            })
            .detach();

            let bounds = Bounds::centered(
                None,
                size(
                    px(theme::WINDOW_DEFAULT_WIDTH_PX),
                    px(theme::WINDOW_DEFAULT_HEIGHT_PX),
                ),
                cx,
            );
            let options = WindowOptions {
                titlebar: Some(gpui_kit::TitlebarOptions {
                    title: Some("Torii".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(Size::new(
                    px(theme::WINDOW_MIN_WIDTH_PX),
                    px(theme::WINDOW_MIN_HEIGHT_PX),
                )),
                ..Default::default()
            };

            let app_services = services.clone();
            let app_settings = initial_settings.clone();
            let mut receiver_slot = Some(ui_rx);
            gpui_kit::open_window(options, cx, move |window, cx| {
                let ui_rx = receiver_slot.take().unwrap_or_else(|| {
                    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    rx
                });
                cx.new(|cx| ToriiApp::new(app_services, ui_rx, app_settings, window, cx))
            })
            .detach_and_log_err(cx);
        });

    // Fallback when the platform event loop exits without firing `on_app_quit`.
    shutdown_drain();
}

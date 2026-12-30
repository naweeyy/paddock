//! Menu bar icon: the PC's servers, to deploy, set the deploy mode, start or stop them without
//! opening the window.

use std::path::{Path, PathBuf};

use tauri::image::Image;
use tauri::menu::{CheckMenuItemBuilder, Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_notification::NotificationExt;

use paddock_client::home::client_name;
use paddock_client::{Project, conn};
use paddock_core::proto::RunState;
use std::sync::atomic::Ordering;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::commands::show_main;
use crate::deploy;
use crate::state::{AppState, DeployMode};
use crate::update::UpdateStatus;

const TRAY_ID: &str = "paddock";

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let icon = Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(icon)
        .tooltip("Paddock")
        .menu(&menu(app)?)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .build(app)?;
    Ok(())
}

/// Rebuild the menu after projects, watches or pairings changed.
pub fn rebuild(app: &AppHandle) {
    if let Some(tray) = app.tray_by_id(TRAY_ID)
        && let Ok(m) = menu(app)
    {
        let _ = tray.set_menu(Some(m));
    }
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let state = app.state::<AppState>();
    let projects = state.projects.lock().unwrap().clone();
    let paired = state.home().paired().ok().flatten().is_some();
    let connected = state.pc_connected.load(Ordering::Relaxed);
    let servers = state.servers.lock().unwrap().clone();
    // Each project's server id, by index in the projects list.
    let linked: Vec<Option<String>> = projects
        .iter()
        .map(|p| Project::load(p).ok().map(|p| p.config.remote.server))
        .collect();
    let mut m = MenuBuilder::new(app);
    if !paired {
        m = m.item(
            &MenuItemBuilder::new("Aucun PC appairé")
                .enabled(false)
                .build(app)?,
        );
    } else if servers.is_empty() && projects.is_empty() {
        m = m.item(
            &MenuItemBuilder::new("Aucun serveur")
                .enabled(false)
                .build(app)?,
        );
    }
    let mut shown = vec![false; projects.len()];
    // The PC's servers first, each with its folder on this Mac if it has one.
    for srv in &servers {
        let idx = linked
            .iter()
            .position(|l| l.as_deref() == Some(srv.id.as_str()));
        if let Some(i) = idx {
            shown[i] = true;
        }
        let state_line = match srv.run {
            RunState::Stopped => "Arrêté".to_string(),
            RunState::Starting => "Démarre…".to_string(),
            RunState::Stopping => "S'arrête…".to_string(),
            RunState::Running => match srv.txadmin_port {
                Some(p) => format!("En marche, txAdmin :{p}"),
                None => "En marche".to_string(),
            },
        };
        let mut sub = SubmenuBuilder::new(app, &srv.name)
            .item(&MenuItemBuilder::new(state_line).enabled(false).build(app)?)
            .separator();
        match idx {
            Some(i) => sub = project_items(app, sub, i, state.mode(&projects[i]))?,
            None => {
                sub = sub.item(
                    &MenuItemBuilder::new("Pas de clone local")
                        .enabled(false)
                        .build(app)?,
                )
            }
        }
        let (id, label) = if srv.run == RunState::Stopped {
            (format!("start:{}", srv.id), "Démarrer")
        } else {
            (format!("stop:{}", srv.id), "Arrêter…")
        };
        let busy = matches!(srv.run, RunState::Starting | RunState::Stopping);
        sub = sub.separator().item(
            &MenuItemBuilder::with_id(id, label)
                .enabled(connected && !busy && (srv.run != RunState::Stopped || srv.can_start))
                .build(app)?,
        );
        m = m.item(&sub.build()?);
    }
    // Folders whose server the PC does not list (offline, or removed there).
    for (i, path) in projects.iter().enumerate() {
        if shown[i] {
            continue;
        }
        let what = match &linked[i] {
            None => ".paddock.toml illisible".to_string(),
            Some(id) if connected => format!("{id} : inconnu du PC"),
            Some(id) => format!("{id} : PC hors ligne"),
        };
        let sub = SubmenuBuilder::new(app, display_name(path))
            .item(&MenuItemBuilder::new(what).enabled(false).build(app)?)
            .separator();
        m = m.item(&project_items(app, sub, i, state.mode(path))?.build()?);
    }
    let (update_label, update_enabled) = match app.state::<crate::update::Updates>().get() {
        UpdateStatus::Off => (format!("Paddock {}", env!("CARGO_PKG_VERSION")), false),
        UpdateStatus::Checking => ("Recherche de mise à jour…".to_string(), false),
        UpdateStatus::Installing { version } => (format!("Installation de {version}…"), false),
        UpdateStatus::Ready { version } => (format!("Redémarrer pour passer à {version}"), true),
        UpdateStatus::Idle | UpdateStatus::Failed { .. } => (
            format!("Rechercher une mise à jour ({})", env!("CARGO_PKG_VERSION")),
            true,
        ),
    };
    m.separator()
        .item(
            &MenuItemBuilder::with_id("update", update_label)
                .enabled(update_enabled)
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("open", "Ouvrir Paddock").build(app)?)
        .item(&MenuItemBuilder::with_id("quit", "Quitter Paddock").build(app)?)
        .build()
}

/// Deploy, restart and the deploy mode for the folder at index `i`.
fn project_items<'a>(
    app: &'a AppHandle,
    sub: SubmenuBuilder<'a, Wry, AppHandle>,
    i: usize,
    mode: DeployMode,
) -> tauri::Result<SubmenuBuilder<'a, Wry, AppHandle>> {
    let check = |id: &str, label: &str, m: DeployMode| {
        CheckMenuItemBuilder::with_id(format!("{id}:{i}"), label)
            .checked(mode == m)
            .build(app)
    };
    Ok(sub
        .item(&MenuItemBuilder::with_id(format!("push:{i}"), "Déployer").build(app)?)
        .item(
            &MenuItemBuilder::with_id(format!("restart:{i}"), "Redémarrer les ressources")
                .build(app)?,
        )
        .separator()
        .item(&check(
            "mode-commit",
            "Déployer au commit",
            DeployMode::Commit,
        )?)
        .item(&check(
            "mode-save",
            "Déployer à la sauvegarde",
            DeployMode::Save,
        )?)
        .item(&check("mode-manual", "Manuel", DeployMode::Manual)?))
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "open" => show_main(app),
        "quit" => app.exit(0),
        "update" => {
            if matches!(
                app.state::<crate::update::Updates>().get(),
                UpdateStatus::Ready { .. }
            ) {
                app.restart();
            }
            let app = app.clone();
            tauri::async_runtime::spawn(
                async move { crate::update::check_and_install(&app).await },
            );
        }
        _ => {
            let Some((action, idx)) = id.split_once(':') else {
                return;
            };
            if action == "start" || action == "stop" {
                server_action(app, action, idx.to_string());
                return;
            }
            let Ok(idx) = idx.parse::<usize>() else {
                return;
            };
            let path: Option<PathBuf> = app
                .state::<AppState>()
                .projects
                .lock()
                .unwrap()
                .get(idx)
                .cloned();
            let Some(path) = path else { return };
            let app = app.clone();
            match action {
                "push" => {
                    tauri::async_runtime::spawn(async move {
                        let ok = deploy::push(&app, &path, false, "push").await;
                        notify(&app, &path, ok, "Déployé", "Échec du déploiement");
                    });
                }
                "restart" => {
                    tauri::async_runtime::spawn(async move {
                        let ok = deploy::restart(&app, &path).await;
                        notify(
                            &app,
                            &path,
                            ok,
                            "Ressources redémarrées",
                            "Échec du redémarrage",
                        );
                    });
                }
                "mode-commit" | "mode-save" | "mode-manual" => {
                    let mode = match action {
                        "mode-commit" => DeployMode::Commit,
                        "mode-save" => DeployMode::Save,
                        _ => DeployMode::Manual,
                    };
                    if let Err(e) = deploy::set_mode(&app, &path, mode) {
                        let _ = app
                            .notification()
                            .builder()
                            .title(display_name(&path))
                            .body(format!("{e:#}"))
                            .show();
                    }
                    rebuild(&app);
                }
                _ => {}
            }
        }
    }
}

/// Start or stop a server; a stop asks first (players are disconnected).
fn server_action(app: &AppHandle, action: &str, server: String) {
    let name = app
        .state::<AppState>()
        .servers
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.id == server)
        .map(|s| s.name.clone())
        .unwrap_or_else(|| server.clone());
    let run = {
        let app = app.clone();
        let name = name.clone();
        move |action: conn::ServerAction| {
            tauri::async_runtime::spawn(async move {
                let result = match app.state::<AppState>().home().pc() {
                    Ok(e) => conn::server_action(&e, &client_name(), action, &server).await,
                    Err(e) => Err(e),
                };
                crate::console::poll_pc(&app).await;
                let body = match (result, action) {
                    (Ok(_), conn::ServerAction::Start) => "Démarrage lancé".to_string(),
                    (Ok(_), _) => "Serveur arrêté".to_string(),
                    (Err(e), _) => crate::dto::UiError::from(e).message,
                };
                let _ = app.notification().builder().title(&name).body(body).show();
            });
        }
    };
    if action == "start" {
        run(conn::ServerAction::Start);
        return;
    }
    app.dialog()
        .message("Les joueurs connectés sont déconnectés.")
        .title(format!("Arrêter {name} ?"))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Arrêter".into(),
            "Annuler".into(),
        ))
        .show(move |ok| {
            if ok {
                run(conn::ServerAction::Stop);
            }
        });
}

fn notify(app: &AppHandle, path: &Path, ok: bool, done: &str, failed: &str) {
    let body = if ok {
        done.to_string()
    } else {
        format!("{failed} (détails dans Paddock)")
    };
    let _ = app
        .notification()
        .builder()
        .title(display_name(path))
        .body(body)
        .show();
}

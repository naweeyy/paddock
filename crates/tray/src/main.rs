//! paddock-tray: the agent without a console window, with an icon in the
//! notification area to see whether the Mac is paired, start and stop the
//! servers, open the log, and start it all when the user logs on.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tokio::sync::{Notify, mpsc};
use tracing::{error, info, warn};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use paddock_agent::{autostart, config, service, update};
use paddock_core::proto::{RunState, ServerInfo};

/// What the agent thread reports to the icon.
#[derive(Clone, PartialEq, Default)]
struct Snapshot {
    /// Port the agent listens on, once bound.
    port: Option<u16>,
    /// Why the agent does not run.
    failed: Option<String>,
    paired: Option<String>,
    pin: Option<String>,
    servers: Vec<ServerInfo>,
    /// The last start or stop asked from the menu, when it failed.
    last_error: Option<String>,
    update: Upd,
}

/// Where the agent's own update stands.
#[derive(Clone, PartialEq, Default)]
enum Upd {
    /// Not a release build: no update.
    #[default]
    Off,
    Idle,
    Checking,
    Failed(String),
}

enum UserEvent {
    Snapshot(Snapshot),
    Menu(MenuEvent),
    /// A new version is installed: start it and quit.
    Updated(String),
    /// The configuration changed: start again to use it.
    Restart,
    /// Paddock is being uninstalled.
    Quit,
}

enum Action {
    Start(String),
    Stop(String),
    CheckUpdate,
}

const UPDATE_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Started by an update: the previous instance may still hold the port.
const AFTER_UPDATE: &str = "--after-update";

fn main() {
    let config_dir = config::default_config_dir().unwrap_or_else(|_| PathBuf::from("."));
    let log_path = config::default_data_dir(&config_dir).join("agent.log");
    init_logging(&log_path);
    std::panic::set_hook(Box::new(|p| error!("crash: {p}")));
    info!("paddock-tray {} starting", env!("CARGO_PKG_VERSION"));
    // Taken now: an update moves the running file aside, then puts the new one here.
    let exe = std::env::current_exe().ok();
    if let Some(dir) = exe.as_deref().and_then(Path::parent) {
        update::cleanup(dir);
    }
    let after_update = std::env::args().any(|a| a == AFTER_UPDATE);

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        // No Dock icon: like on Windows, only the icon in the menu bar.
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
    let proxy = event_loop.create_proxy();
    let ui = proxy.clone();
    {
        let proxy = Mutex::new(proxy.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let _ = proxy.lock().unwrap().send_event(UserEvent::Menu(e));
        })));
    }
    let (actions, rx) = mpsc::unbounded_channel();
    {
        let config_dir = config_dir.clone();
        std::thread::spawn(move || run_agent(config_dir, proxy, rx, after_update));
    }

    let mut tray: Option<TrayIcon> = None;
    let mut snap = Snapshot::default();
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                let mut b = TrayIconBuilder::new()
                    .with_tooltip(tooltip(&snap))
                    .with_menu(Box::new(menu(&snap)));
                if let Some(icon) = icon() {
                    b = b.with_icon(icon);
                }
                match b.build() {
                    Ok(t) => tray = Some(t),
                    Err(e) => error!("cannot show the notification-area icon: {e}"),
                }
            }
            Event::UserEvent(UserEvent::Restart) => match &exe {
                Some(exe) => match Process::new(exe).arg(AFTER_UPDATE).spawn() {
                    Ok(_) => {
                        info!("configuration changed: restarting (the servers keep running)");
                        *flow = ControlFlow::Exit;
                    }
                    Err(e) => error!("cannot restart: {e} (restart paddock-tray)"),
                },
                None => error!("configuration changed: restart paddock-tray"),
            },
            Event::UserEvent(UserEvent::Quit) => {
                info!("uninstalled (the servers keep running)");
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Updated(version)) => match &exe {
                Some(exe) => match Process::new(exe).arg(AFTER_UPDATE).spawn() {
                    Ok(_) => {
                        info!("updated to {version}: restarting (the servers keep running)");
                        *flow = ControlFlow::Exit;
                    }
                    Err(e) => error!(
                        "updated to {version}, but cannot start it: {e} (restart paddock-tray)"
                    ),
                },
                None => error!("updated to {version}: restart paddock-tray"),
            },
            Event::UserEvent(UserEvent::Snapshot(s)) => {
                snap = s;
                show(&tray, &snap);
            }
            Event::UserEvent(UserEvent::Menu(e)) => match e.id.0.as_str() {
                "quit" => {
                    info!("quitting (the servers keep running)");
                    *flow = ControlFlow::Exit;
                }
                "log" => open(&log_path),
                "config" => open(&config_dir),
                "update" => {
                    let _ = actions.send(Action::CheckUpdate);
                }
                "autostart" => {
                    toggle_autostart();
                    show(&tray, &snap);
                }
                "add_folder" => {
                    let (exe, ui) = (exe.clone(), ui.clone());
                    std::thread::spawn(move || add_folder(exe.as_deref(), &ui));
                }
                "uninstall" => {
                    let (exe, ui, config_dir) = (exe.clone(), ui.clone(), config_dir.clone());
                    std::thread::spawn(move || uninstall(exe.as_deref(), &config_dir, &ui));
                }
                id => {
                    let action = if let Some(s) = id.strip_prefix("start:") {
                        Action::Start(s.to_string())
                    } else if let Some(s) = id.strip_prefix("stop:") {
                        Action::Stop(s.to_string())
                    } else {
                        return;
                    };
                    let _ = actions.send(action);
                }
            },
            _ => {}
        }
    });
}

/// Runs the agent and reports its state every 2 s, or right after an action.
fn run_agent(
    config_dir: PathBuf,
    proxy: EventLoopProxy<UserEvent>,
    mut actions: mpsc::UnboundedReceiver<Action>,
    after_update: bool,
) {
    let send = |s: Snapshot| {
        let _ = proxy.send_event(UserEvent::Snapshot(s));
    };
    let proxy = Arc::new(Mutex::new(proxy.clone()));
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            error!("cannot start: {e}");
            send(Snapshot {
                failed: Some(e.to_string()),
                ..Default::default()
            });
            return;
        }
    };
    rt.block_on(async {
        let mut bound = service::bind(&config_dir).await;
        // After an update, the previous instance takes a moment to let go of the port.
        for _ in 0..30 {
            if !after_update || bound.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            bound = service::bind(&config_dir).await;
        }
        let svc = match bound {
            Ok(s) => s,
            Err(e) => {
                error!("{e:#}");
                send(Snapshot {
                    failed: Some(explain(&e, &config_dir)),
                    ..Default::default()
                });
                return;
            }
        };
        let port = svc.local_addr().port();
        let handle = svc.handle();
        let mut ended = tokio::spawn(svc.run());
        let last_error: Arc<Mutex<Option<String>>> = Arc::default();
        let refresh = Arc::new(Notify::new());
        let upd = Arc::new(Mutex::new(if update::REPO.is_some() { Upd::Idle } else { Upd::Off }));
        let check_now = Arc::new(Notify::new());
        if let Some(repo) = update::REPO {
            tokio::spawn(auto_update(repo, upd.clone(), check_now.clone(), refresh.clone(), proxy.clone()));
        }
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut prev: Option<Snapshot> = None;
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = refresh.notified() => {}
                Some(action) = actions.recv() => {
                    if let Action::CheckUpdate = action {
                        check_now.notify_one();
                        continue;
                    }
                    let (h, last_error, refresh) = (handle.clone(), last_error.clone(), refresh.clone());
                    *last_error.lock().unwrap() = None;
                    tokio::spawn(async move {
                        let (id, result) = match action {
                            Action::Start(id) => { info!("starting {id} (asked from the icon)"); let r = h.start_server(&id).await; (id, r) }
                            Action::Stop(id) => { info!("stopping {id} (asked from the icon)"); let r = h.stop_server(&id).await; (id, r) }
                            Action::CheckUpdate => return,
                        };
                        if let Err(e) = result {
                            warn!("{id}: {}", e.message);
                            *last_error.lock().unwrap() = Some(format!("{id} : {}", e.message));
                        }
                        refresh.notify_one();
                    });
                    // Show "starting…" / "stopping…" right away.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                r = &mut ended => {
                    let why = match r {
                        Ok(Ok(())) => "l'agent s'est arrêté".to_string(),
                        Ok(Err(e)) => format!("{e:#}"),
                        Err(e) => e.to_string(),
                    };
                    error!("agent stopped: {why}");
                    send(Snapshot { failed: Some(why), ..Default::default() });
                    return;
                }
            }
            let snap = Snapshot {
                port: Some(port),
                failed: None,
                paired: handle.paired(),
                pin: handle.pin(),
                servers: handle.servers().await,
                last_error: last_error.lock().unwrap().clone(),
                update: upd.lock().unwrap().clone(),
            };
            if prev.as_ref() != Some(&snap) {
                send(snap.clone());
                prev = Some(snap);
            }
        }
    });
}

/// Check a minute after start, then every few hours or when asked from the
/// menu; install a newer release and hand over to it.
async fn auto_update(
    repo: &'static str,
    upd: Arc<Mutex<Upd>>,
    check_now: Arc<Notify>,
    refresh: Arc<Notify>,
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
) {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
        _ = check_now.notified() => {}
    }
    loop {
        *upd.lock().unwrap() = Upd::Checking;
        refresh.notify_one();
        let result = tokio::task::spawn_blocking(move || update::update_now(repo)).await;
        let next = match result {
            Ok(Ok(Some(version))) => {
                let _ = proxy
                    .lock()
                    .unwrap()
                    .send_event(UserEvent::Updated(version));
                return;
            }
            Ok(Ok(None)) => Upd::Idle,
            Ok(Err(e)) => {
                warn!("update: {e:#}");
                Upd::Failed(format!("{e:#}"))
            }
            Err(e) => Upd::Failed(e.to_string()),
        };
        *upd.lock().unwrap() = next;
        refresh.notify_one();
        tokio::select! {
            _ = tokio::time::sleep(UPDATE_EVERY) => {}
            _ = check_now.notified() => {}
        }
    }
}

/// A failure to start, in words the user can act on.
fn explain(e: &anyhow::Error, config_dir: &Path) -> String {
    if !config_dir.join(config::CONFIG_FILE).exists() {
        return "Pas encore configuré : lance « paddock-agent init » dans PowerShell".into();
    }
    let text = format!("{e:#}");
    if text.contains("cannot listen on") {
        return "Port déjà utilisé : un autre agent tourne sans doute (fenêtre « paddock-agent serve » ou autre icône paddock)".into();
    }
    text
}

fn show(tray: &Option<TrayIcon>, snap: &Snapshot) {
    if let Some(t) = tray {
        t.set_menu(Some(Box::new(menu(snap))));
        let _ = t.set_tooltip(Some(tooltip(snap)));
    }
}

fn tooltip(s: &Snapshot) -> String {
    if s.failed.is_some() {
        return "Paddock : l'agent ne tourne pas".into();
    }
    if s.port.is_none() {
        return "Paddock : démarrage…".into();
    }
    if s.paired.is_none() {
        return match &s.pin {
            Some(pin) => format!("Paddock : PIN d'appairage {}", spaced(pin)),
            None => "Paddock : en attente d'appairage".into(),
        };
    }
    match s
        .servers
        .iter()
        .filter(|v| v.run == RunState::Running)
        .count()
    {
        0 => "Paddock : prêt, aucun serveur en marche".into(),
        1 => "Paddock : prêt, 1 serveur en marche".into(),
        n => format!("Paddock : prêt, {n} serveurs en marche"),
    }
}

fn menu(s: &Snapshot) -> Menu {
    let m = Menu::new();
    let line = |text: &str| MenuItem::new(text, false, None);
    let head = match (&s.failed, s.port) {
        (Some(_), _) => "Paddock : l'agent ne tourne pas".to_string(),
        (None, Some(p)) => format!("Paddock : en écoute sur le port {p}"),
        (None, None) => "Paddock : démarrage…".into(),
    };
    let _ = m.append(&line(&head));
    if let Some(why) = &s.failed {
        let _ = m.append(&line(why));
    } else if s.port.is_some() {
        let pairing = match (&s.paired, &s.pin) {
            (Some(mac), _) => format!("Appairé avec {mac}"),
            (None, Some(pin)) => format!("PIN d'appairage : {}", spaced(pin)),
            (None, None) => "En attente d'appairage".into(),
        };
        let _ = m.append(&line(&pairing));
        let _ = m.append(&PredefinedMenuItem::separator());
        if s.servers.is_empty() {
            let _ = m.append(&line("Aucun serveur : lance « paddock-agent detect »"));
        }
        for srv in &s.servers {
            let _ = m.append(&server_menu(srv));
        }
        if let Some(e) = &s.last_error {
            let _ = m.append(&line(&format!("Échec : {e}")));
        }
    }
    let _ = m.append(&PredefinedMenuItem::separator());
    let _ = m.append(&MenuItem::with_id(
        "add_folder",
        "Ajouter un dossier de serveurs…",
        true,
        None,
    ));
    let _ = m.append(&MenuItem::with_id("log", "Ouvrir le journal", true, None));
    let _ = m.append(&MenuItem::with_id(
        "config",
        "Ouvrir le dossier de configuration",
        true,
        None,
    ));
    if cfg!(windows) {
        let on = autostart::current().ok().flatten().is_some();
        let _ = m.append(&CheckMenuItem::with_id(
            "autostart",
            "Lancer Paddock à l'ouverture de session",
            true,
            on,
            None,
        ));
    }
    let _ = m.append(&PredefinedMenuItem::separator());
    let version = update::VERSION;
    match &s.update {
        Upd::Off => {
            let _ = m.append(&line(&format!("Paddock {version}")));
        }
        Upd::Checking => {
            let _ = m.append(&line("Recherche de mise à jour…"));
        }
        Upd::Idle | Upd::Failed(_) => {
            if let Upd::Failed(e) = &s.update {
                let _ = m.append(&line(&format!("Mise à jour impossible : {}", short(e))));
            }
            let _ = m.append(&MenuItem::with_id(
                "update",
                format!("Rechercher une mise à jour ({version})"),
                true,
                None,
            ));
        }
    }
    let _ = m.append(&MenuItem::with_id(
        "uninstall",
        "Désinstaller Paddock…",
        true,
        None,
    ));
    let _ = m.append(&MenuItem::with_id(
        "quit",
        "Quitter Paddock (les serveurs continuent)",
        true,
        None,
    ));
    m
}

fn server_menu(srv: &ServerInfo) -> Submenu {
    let state = match srv.run {
        RunState::Stopped => "arrêté",
        RunState::Starting => "démarre…",
        RunState::Stopping => "s'arrête…",
        RunState::Running => "en marche",
    };
    let sub = Submenu::new(format!("{} : {state}", srv.name), true);
    let line = |text: &str| MenuItem::new(text, false, None);
    if let Some(p) = &srv.problem {
        let _ = sub.append(&line(p));
    }
    if srv.run == RunState::Running {
        if let Some(port) = srv.txadmin_port {
            let _ = sub.append(&line(&format!("txAdmin sur le port {port}")));
        }
        if !srv.managed {
            let _ = sub.append(&line("Démarré à la main"));
        }
    }
    if srv.run == RunState::Stopped {
        if !srv.can_start {
            let _ = sub.append(&line(
                "FXServer.exe introuvable : voir « paddock-agent servers »",
            ));
        }
        let _ = sub.append(&MenuItem::with_id(
            format!("start:{}", srv.id),
            "Démarrer",
            srv.can_start,
            None,
        ));
    } else {
        let _ = sub.append(&MenuItem::with_id(
            format!("stop:{}", srv.id),
            "Arrêter (les joueurs sont déconnectés)",
            srv.run == RunState::Running,
            None,
        ));
    }
    sub
}

/// A menu line stays readable.
fn short(text: &str) -> String {
    let mut t: String = text.chars().take(80).collect();
    if t.len() < text.len() {
        t.push('…');
    }
    t
}

/// "123456" as "123 456".
fn spaced(pin: &str) -> String {
    if pin.len() == 6 && pin.is_ascii() {
        format!("{} {}", &pin[..3], &pin[3..])
    } else {
        pin.to_string()
    }
}

/// `paddock-agent` next to this program, run without a console window.
fn agent_command(exe: Option<&Path>) -> Option<Process> {
    let dir = exe?.parent()?;
    let name = if cfg!(windows) {
        "paddock-agent.exe"
    } else {
        "paddock-agent"
    };
    let mut cmd = Process::new(dir.join(name));
    no_window(&mut cmd);
    Some(cmd)
}

fn no_window(cmd: &mut Process) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

fn dialog(level: rfd::MessageLevel, text: &str) {
    rfd::MessageDialog::new()
        .set_level(level)
        .set_title("Paddock")
        .set_description(text)
        .show();
}

/// Pick a folder, add its servers with `paddock-agent setup`, then restart the
/// agent so that it serves them.
fn add_folder(exe: Option<&Path>, ui: &EventLoopProxy<UserEvent>) {
    let Some(dir) = rfd::FileDialog::new()
        .set_title("Dossier de serveurs FiveM")
        .pick_folder()
    else {
        return;
    };
    let Some(mut cmd) = agent_command(exe) else {
        error!("paddock-agent not found next to paddock-tray");
        return;
    };
    match cmd.arg("setup").arg(&dir).output() {
        Ok(out) if out.status.success() => {
            let report = String::from_utf8_lossy(&out.stdout).trim().to_string();
            info!("added {}: {report}", dir.display());
            dialog(rfd::MessageLevel::Info, &report);
            let _ = ui.send_event(UserEvent::Restart);
        }
        Ok(out) => {
            let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
            error!("cannot add {}: {e}", dir.display());
            dialog(rfd::MessageLevel::Error, &e);
        }
        Err(e) => error!("cannot run paddock-agent: {e}"),
    }
}

/// Undo the setup, then delete the programs (and, if asked, the configuration)
/// once this program has quit.
fn uninstall(exe: Option<&Path>, config_dir: &Path, ui: &EventLoopProxy<UserEvent>) {
    let answer = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("Désinstaller Paddock")
        .set_description(
            "Paddock retire paddock-bridge et son bloc des server.cfg, ne se lance plus à \
             l'ouverture de session et supprime ses programmes. Les serveurs continuent de tourner.\n\n\
             Supprimer aussi la configuration (appairage, versions déployées) ?",
        )
        .set_buttons(rfd::MessageButtons::YesNoCancel)
        .show();
    let remove_config = match answer {
        rfd::MessageDialogResult::Yes => true,
        rfd::MessageDialogResult::No => false,
        _ => return,
    };
    let Some(mut cmd) = agent_command(exe) else {
        error!("paddock-agent not found next to paddock-tray");
        return;
    };
    match cmd.arg("uninstall").output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
            error!("uninstall failed: {e}");
            dialog(rfd::MessageLevel::Error, &e);
            return;
        }
        Err(e) => {
            error!("cannot run paddock-agent: {e}");
            return;
        }
    }
    let mut paths: Vec<PathBuf> = exe
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    if remove_config {
        if let Ok(cfg) = config::AgentConfig::load(config_dir) {
            paths.push(cfg.data_dir);
        }
        paths.push(config_dir.to_path_buf());
    }
    if cfg!(windows) && !paths.is_empty() {
        let quoted: Vec<String> = paths
            .iter()
            .map(|p| format!("'{}'", p.display().to_string().replace('\'', "''")))
            .collect();
        let script = format!(
            "Wait-Process -Id {} -ErrorAction SilentlyContinue; \
             Remove-Item -LiteralPath {} -Recurse -Force -ErrorAction SilentlyContinue",
            std::process::id(),
            quoted.join(",")
        );
        let mut cmd = Process::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        no_window(&mut cmd);
        if let Err(e) = cmd.spawn() {
            error!("cannot remove the files: {e}");
        }
    }
    let _ = ui.send_event(UserEvent::Quit);
}

fn toggle_autostart() {
    let result = if autostart::current().ok().flatten().is_some() {
        autostart::disable().map(|()| "no longer starts at logon".to_string())
    } else {
        std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| {
                autostart::enable(&exe).map(|()| format!("{} starts at logon", exe.display()))
            })
    };
    match result {
        Ok(what) => info!("{what}"),
        Err(e) => error!("cannot change the logon start: {e:#}"),
    }
}

/// Open a file or folder with its usual program.
fn open(path: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(e) = Process::new(program).arg(path).spawn() {
        error!("cannot open {}: {e}", path.display());
    }
}

fn icon() -> Option<Icon> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(&include_bytes!("icon.png")[..]));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    Icon::from_rgba(buf, info.width, info.height).ok()
}

/// Log to a file (there is no console); the previous log is kept once it grows.
fn init_logging(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::metadata(path).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = fs::rename(path, path.with_extension("old.log"));
    }
    let file: Option<File> = OpenOptions::new().create(true).append(true).open(path).ok();
    let builder = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_target(false)
        .with_ansi(false)
        .with_timer(LocalTime);
    match file {
        Some(f) => builder.with_writer(Mutex::new(f)).init(),
        None => builder.with_writer(std::io::stderr).init(),
    }
}

/// Log timestamps in local time.
struct LocalTime;

impl tracing_subscriber::fmt::time::FormatTime for LocalTime {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        write!(w, "{}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"))
    }
}

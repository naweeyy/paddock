//! Commands called by the web view.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use paddock_client::ops::DiffBody;
use paddock_client::{NoProgress, Project, SyncSession, conn, discover, home};

use crate::dto::*;
use crate::state::{AppState, BusyGuard, DeployMode};
use crate::{console, deploy, tray};

fn project_info(state: &AppState, path: &Path) -> ProjectInfo {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let (server, error) = match Project::load(path) {
        Ok(p) => (Some(p.config.remote.server), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    ProjectInfo {
        path: path.display().to_string(),
        name,
        server,
        watching: state.is_watching(path),
        mode: state.mode(path),
        error,
    }
}

fn projects_changed(app: &AppHandle) {
    console::sync_feeds(app);
    tray::rebuild(app);
    let _ = app.emit("projects-changed", ());
}

async fn session(state: &AppState, path: &str) -> UiResult<SyncSession> {
    let project = Project::load(Path::new(path))?;
    Ok(SyncSession::open(project, &state.home()).await?)
}

#[tauri::command]
pub fn projects_list(state: State<'_, AppState>) -> Vec<ProjectInfo> {
    let paths = state.projects.lock().unwrap().clone();
    paths.iter().map(|p| project_info(&state, p)).collect()
}

/// Add a folder that has a `.paddock.toml`.
#[tauri::command]
pub fn project_add(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> UiResult<ProjectInfo> {
    let path = PathBuf::from(path);
    if !path.join(paddock_client::project::CONFIG_FILE).is_file() {
        return Err(UiError::new(
            "not_a_project",
            "this folder has no .paddock.toml yet",
        ));
    }
    add(&app, &state, path)
}

/// Create `.paddock.toml` in a folder for one of the PC's servers, then add it.
#[tauri::command]
pub fn project_init(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    server: String,
) -> UiResult<ProjectInfo> {
    let path = PathBuf::from(path);
    if state.home().paired()?.is_none() {
        return Err(UiError::new("not_paired", "Appaire d'abord un PC."));
    }
    Project::init(&path, &server, None)?;
    add(&app, &state, path)
}

/// The PC's state and servers, as the watcher last saw them.
#[tauri::command]
pub fn pc_state(state: State<'_, AppState>) -> PcState {
    console::pc_state(&state)
}

/// Add a folder to the app's projects (for other modules).
pub fn add_project(app: &AppHandle, state: &AppState, path: PathBuf) -> UiResult<ProjectInfo> {
    add(app, state, path)
}

fn add(app: &AppHandle, state: &AppState, path: PathBuf) -> UiResult<ProjectInfo> {
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    {
        let mut list = state.projects.lock().unwrap();
        if !list.contains(&path) {
            list.push(path.clone());
        }
    }
    state.save_projects()?;
    let _ = deploy::start_auto(app, path.clone());
    projects_changed(app);
    Ok(project_info(state, &path))
}

/// Forget a project in the app; its folder and `.paddock.toml` stay.
#[tauri::command]
pub fn project_remove(app: AppHandle, state: State<'_, AppState>, path: String) -> UiResult<()> {
    let path = PathBuf::from(path);
    deploy::stop_auto(&app, &path);
    state.projects.lock().unwrap().retain(|p| p != &path);
    state.save_projects()?;
    projects_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn project_status(state: State<'_, AppState>, path: String) -> UiResult<Status> {
    let mut s = session(&state, &path).await?;
    let a = s.analyze().await?;
    let cfg = &s.project.config;
    Ok(Status {
        server: s.server.clone(),
        source: s.project.source_dir().display().to_string(),
        live: a.live.clone(),
        push_conflicts: a.push.conflicts.clone(),
        pull_conflicts: a.pull.conflicts.clone(),
        problems: a
            .problems
            .iter()
            .map(|p| Problem {
                path: p.path.clone(),
                message: p.issue.to_string(),
                blocking: p.is_blocking(),
            })
            .collect(),
        bridge_online: a.bridge_online,
        in_sync: a.in_sync(),
        has_base: a.has_base,
        hooks: cfg.hooks.before_push.clone(),
        watching: state.is_watching(Path::new(&path)),
        resources: paddock_core::fivem::resource_dirs(&a.remote)
            .iter()
            .map(|d| paddock_core::fivem::resource_name(d))
            .collect(),
        local_changes: a.local_changes,
        remote_changes: a.remote_changes,
    })
}

/// Runs in the background: follow it with the `deploy` events.
#[tauri::command]
pub fn project_push(app: AppHandle, path: String, force: bool) {
    tauri::async_runtime::spawn(async move {
        deploy::push(&app, Path::new(&path), force, "push").await;
    });
}

#[tauri::command]
pub fn project_rollback(app: AppHandle, path: String, version: String) {
    tauri::async_runtime::spawn(async move {
        deploy::rollback(&app, Path::new(&path), &version).await;
    });
}

#[tauri::command]
pub fn project_restart(app: AppHandle, path: String) {
    tauri::async_runtime::spawn(async move {
        deploy::restart(&app, Path::new(&path)).await;
    });
}

/// When the folder deploys by itself: on commit, on save, or only when asked.
#[tauri::command]
pub fn set_deploy_mode(app: AppHandle, path: String, mode: DeployMode) -> UiResult<()> {
    deploy::set_mode(&app, Path::new(&path), mode)?;
    tray::rebuild(&app);
    Ok(())
}

#[tauri::command]
pub async fn project_pull(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    force: bool,
) -> UiResult<Pulled> {
    let Some(_guard) = BusyGuard::take(&state, Path::new(&path)) else {
        return Err(UiError::new(
            "busy",
            "another operation is running on this project",
        ));
    };
    let mut s = session(&state, &path).await?;
    let out = s.pull(force, false, &mut NoProgress).await?;
    let _ = app.emit("project-changed", path);
    Ok(Pulled {
        ops: out.ops,
        kept_local: out.kept_local,
        bytes: out.downloaded_bytes,
    })
}

#[tauri::command]
pub async fn project_diff(
    state: State<'_, AppState>,
    path: String,
    file: String,
) -> UiResult<Option<Diff>> {
    let mut s = session(&state, &path).await?;
    let diffs = s.diff(&[file]).await?;
    Ok(diffs.into_iter().next().map(|d| {
        let (text, note) = match d.body {
            DiffBody::Text(t) => (Some(t), None),
            DiffBody::Binary => (None, Some("binary file".to_string())),
            DiffBody::TooLarge => (None, Some("file too large to show".to_string())),
        };
        Diff {
            path: d.path,
            kind: d.kind,
            text,
            note,
        }
    }))
}

#[tauri::command]
pub async fn project_history(state: State<'_, AppState>, path: String) -> UiResult<History> {
    let mut s = session(&state, &path).await?;
    let (live, versions) = s.history().await?;
    Ok(History { live, versions })
}

/// Recent console lines of a server, oldest first.
#[tauri::command]
pub fn console_lines(
    state: State<'_, AppState>,
    server: String,
) -> Vec<paddock_core::proto::ConsoleLine> {
    state
        .consoles
        .lock()
        .unwrap()
        .get(&server)
        .map(|f| f.lines.lock().unwrap().iter().cloned().collect())
        .unwrap_or_default()
}

#[tauri::command]
pub fn console_clear(state: State<'_, AppState>, server: String) {
    if let Some(f) = state.consoles.lock().unwrap().get(&server) {
        f.lines.lock().unwrap().clear();
    }
}

/// The PC this Mac is paired with.
#[tauri::command]
pub fn pc_get(state: State<'_, AppState>) -> UiResult<Option<AgentInfo>> {
    let Some(e) = state.home().paired()? else {
        return Ok(None);
    };
    Ok(Some(AgentInfo {
        connected: state.pc_connected.load(Ordering::Relaxed),
        revoked: state.pc_revoked.load(Ordering::Relaxed),
        addr: e.addr,
        fingerprint: paddock_core::tls::display_fingerprint(&e.fingerprint),
        paired_at: e.paired_at,
    }))
}

#[tauri::command]
pub async fn agents_discover() -> UiResult<Vec<FoundAgent>> {
    let found = tokio::task::spawn_blocking(|| discover::discover(Duration::from_secs(3)))
        .await
        .map_err(|e| UiError::new("error", e.to_string()))??;
    Ok(found
        .into_iter()
        .filter_map(|f| {
            Some(FoundAgent {
                addr: f.addr()?,
                name: f.name,
                fingerprint: f.fingerprint_prefix,
            })
        })
        .collect())
}

/// Start, stop or restart a server of the PC (`action`: start, stop, restart).
#[tauri::command]
pub async fn server_action(
    app: AppHandle,
    state: State<'_, AppState>,
    server: String,
    action: String,
) -> UiResult<()> {
    let action = match action.as_str() {
        "start" => conn::ServerAction::Start,
        "stop" => conn::ServerAction::Stop,
        "restart" => conn::ServerAction::Restart,
        other => return Err(UiError::new("error", format!("unknown action {other}"))),
    };
    let entry = state.home().pc()?;
    let result = conn::server_action(&entry, &home::client_name(), action, &server).await;
    // Show the new state at once, whatever happened.
    crate::console::poll_pc(&app).await;
    result?;
    Ok(())
}

/// A server's resources as its bridge reports them; `None` when it does not
/// (server stopped, or a bridge from before the server's last restart).
#[tauri::command]
pub async fn resource_list(
    state: State<'_, AppState>,
    server: String,
) -> UiResult<Option<Vec<paddock_core::proto::ResourceInfo>>> {
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .resource_list(&server)
        .await?)
}

/// Start, stop, restart or ensure one resource of a running server.
#[tauri::command]
pub async fn resource_action(
    state: State<'_, AppState>,
    server: String,
    resource: String,
    verb: String,
) -> UiResult<paddock_core::proto::ResourceResult> {
    use paddock_core::proto::ResourceCommand;
    let verb = verb_of(&verb)?;
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .resource_command(&server, ResourceCommand { verb, resource })
        .await?)
}

fn verb_of(verb: &str) -> UiResult<paddock_core::proto::ResourceVerb> {
    use paddock_core::proto::ResourceVerb;
    Ok(match verb {
        "start" => ResourceVerb::Start,
        "stop" => ResourceVerb::Stop,
        "restart" => ResourceVerb::Restart,
        "ensure" => ResourceVerb::Ensure,
        other => return Err(UiError::new("error", format!("unknown verb {other}"))),
    })
}

#[derive(serde::Serialize)]
pub struct CfgDoc {
    text: String,
    hash: String,
    history: Vec<paddock_core::proto::CfgVersion>,
}

type CfgParts = (
    String,
    paddock_core::manifest::Hash,
    Vec<paddock_core::proto::CfgVersion>,
);

fn cfg_doc((text, hash, history): CfgParts) -> CfgDoc {
    CfgDoc {
        text,
        hash: hash.to_hex(),
        history,
    }
}

/// A server's server.cfg, read on the PC.
#[tauri::command]
pub async fn cfg_read(state: State<'_, AppState>, server: String) -> UiResult<CfgDoc> {
    let entry = state.home().pc()?;
    let doc = conn::open(&entry, &home::client_name())
        .await?
        .cfg_read(&server)
        .await?;
    Ok(cfg_doc(doc))
}

#[tauri::command]
pub fn project_settings(path: String) -> UiResult<paddock_client::project::Settings> {
    Ok(Project::load(Path::new(&path))?.settings())
}

/// Save the settings, then restart the folder's automatic deploys with them.
#[tauri::command]
pub fn project_save_settings(
    app: AppHandle,
    path: String,
    settings: paddock_client::project::Settings,
) -> UiResult<paddock_client::project::Settings> {
    let path = PathBuf::from(path);
    let mut project = Project::load(&path)?;
    project.save_settings(&settings)?;
    deploy::stop_auto(&app, &path);
    deploy::start_auto(&app, path)?;
    Ok(project.settings())
}

#[derive(serde::Serialize)]
pub struct PerfData {
    samples: Vec<paddock_core::proto::PerfSample>,
    hitches: Vec<paddock_core::proto::Hitch>,
    cpus: u32,
    memory: u64,
}

#[tauri::command]
pub async fn perf_read(state: State<'_, AppState>, server: String) -> UiResult<PerfData> {
    let entry = state.home().pc()?;
    let (samples, hitches, cpus, memory) = conn::open(&entry, &home::client_name())
        .await?
        .perf(&server)
        .await?;
    Ok(PerfData {
        samples,
        hitches,
        cpus,
        memory,
    })
}

/// The checks of a server, and how long the PC took to answer them.
#[derive(serde::Serialize)]
pub struct DiagnosisData {
    checks: Vec<paddock_core::proto::Check>,
    elapsed_ms: u64,
}

#[tauri::command]
pub async fn diagnose(state: State<'_, AppState>, server: String) -> UiResult<DiagnosisData> {
    let entry = state.home().pc()?;
    let started = std::time::Instant::now();
    let checks = conn::open(&entry, &home::client_name())
        .await?
        .diagnose(&server)
        .await?;
    Ok(DiagnosisData {
        checks,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// Save server.cfg on the PC, if nobody changed it there since `expected`.
#[tauri::command]
pub async fn cfg_save(
    state: State<'_, AppState>,
    server: String,
    text: String,
    expected: String,
) -> UiResult<CfgDoc> {
    let expected = paddock_core::manifest::Hash::from_hex(&expected)
        .map_err(|e| UiError::new("error", e.to_string()))?;
    let entry = state.home().pc()?;
    let doc = conn::open(&entry, &home::client_name())
        .await?
        .cfg_save(&server, &text, expected)
        .await?;
    Ok(cfg_doc(doc))
}

#[tauri::command]
pub async fn cfg_version(
    state: State<'_, AppState>,
    server: String,
    id: String,
) -> UiResult<String> {
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .cfg_version(&server, &id)
        .await?)
}

/// The same command on several resources, one after the other.
#[tauri::command]
pub async fn resource_batch(
    state: State<'_, AppState>,
    server: String,
    resources: Vec<String>,
    verb: String,
) -> UiResult<Vec<paddock_core::proto::ResourceResult>> {
    use paddock_core::proto::ResourceCommand;
    let verb = verb_of(&verb)?;
    let commands = resources
        .into_iter()
        .map(|resource| ResourceCommand { verb, resource })
        .collect();
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .resource_commands(&server, commands)
        .await?)
}

/// What the server's server.cfg starts with the server.
#[tauri::command]
pub async fn resource_startup(
    state: State<'_, AppState>,
    server: String,
) -> UiResult<Vec<paddock_core::proto::StartupEntry>> {
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .startup(&server)
        .await?)
}

/// Start a resource with the server or not (Paddock's block of server.cfg).
#[tauri::command]
pub async fn resource_set_startup(
    state: State<'_, AppState>,
    server: String,
    resource: String,
    on: bool,
) -> UiResult<Vec<paddock_core::proto::StartupEntry>> {
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .set_startup(&server, &resource, on)
        .await?)
}

/// Run one line in a running server's console.
#[tauri::command]
pub async fn console_command(
    state: State<'_, AppState>,
    server: String,
    line: String,
) -> UiResult<()> {
    let entry = state.home().pc()?;
    Ok(conn::open(&entry, &home::client_name())
        .await?
        .console_command(&server, &line)
        .await?)
}

/// Pair with a PC. It replaces the previous pairing, which is released first so
/// that PC accepts a new Mac.
#[tauri::command]
pub async fn pc_pair(
    app: AppHandle,
    state: State<'_, AppState>,
    addr: String,
    pin: String,
) -> UiResult<()> {
    let pin: String = pin.chars().filter(|c| c.is_ascii_digit()).collect();
    let entry = conn::pair(&addr, &pin, &home::client_name()).await?;
    let home = state.home();
    if let Some(old) = home.paired()?
        && old.fingerprint != entry.fingerprint
    {
        let _ = conn::unpair(&old, &home::client_name()).await;
    }
    home.set_paired(entry)?;
    console::restart_feeds(&app);
    deploy::restart_all(&app);
    console::poll_pc(&app).await;
    tray::rebuild(&app);
    let _ = app.emit("projects-changed", ());
    Ok(())
}

/// Unlink: the PC forgets this Mac (and shows a PIN again), and this Mac forgets
/// the PC. Returns whether the PC could be told; if not, run `paddock-agent unpair`
/// on it.
#[tauri::command]
pub async fn pc_unpair(app: AppHandle, state: State<'_, AppState>) -> UiResult<bool> {
    let home = state.home();
    let Some(entry) = home.paired()? else {
        return Ok(true);
    };
    let told = conn::unpair(&entry, &home::client_name()).await.is_ok();
    // Collected first: stop_auto takes the same lock (held for the whole loop
    // if taken in its head).
    let watched: Vec<_> = state.watches.lock().unwrap().keys().cloned().collect();
    for path in watched {
        deploy::stop_auto(&app, &path);
    }
    home.clear_paired()?;
    console::restart_feeds(&app);
    projects_changed(&app);
    Ok(told)
}

/// Open the paired PC's txAdmin web panel (on the LAN) in the browser.
#[tauri::command]
pub fn open_txadmin(app: AppHandle, state: State<'_, AppState>, port: u16) -> UiResult<()> {
    let entry = state.home().pc()?;
    // The address is the PC's, as paired: `ip:port`, `[v6]:port` or `host:port`.
    let host = entry
        .addr
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(&entry.addr);
    app.opener()
        .open_url(format!("http://{host}:{port}/"), None::<&str>)
        .map_err(|e| UiError::new("error", e.to_string()))
}

/// Show a folder in Finder.
#[tauri::command]
pub fn reveal(app: AppHandle, path: String) -> UiResult<()> {
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| UiError::new("error", e.to_string()))
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

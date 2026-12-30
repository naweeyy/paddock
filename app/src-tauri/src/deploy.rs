//! Push, rollback, restart and automatic deploys (on commit or on save), reported as `deploy` events so the window
//! and the menu bar icon see the same thing.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use paddock_client::hooks::{self, HookEvent};
use paddock_client::watch::ChangeWatcher;
use paddock_client::{Progress, Project, SyncSession, git};
use paddock_core::fivem::Affected;
use paddock_core::proto::{ErrorCode, RemoteError};

use crate::dto::{DeployEvent, DeployMsg, UiError};
use crate::state::{AppState, BusyGuard, DeployMode};

pub fn emit(app: &AppHandle, path: &Path, event: DeployEvent) {
    let _ = app.emit(
        "deploy",
        DeployMsg {
            path: path.display().to_string(),
            event,
        },
    );
}

struct EmitProgress<'a> {
    app: &'a AppHandle,
    path: &'a Path,
    label: String,
    total: u64,
    done: u64,
    last: Option<Instant>,
}

impl Progress for EmitProgress<'_> {
    fn start(&mut self, label: &str, total_bytes: u64) {
        self.label = label.to_string();
        self.total = total_bytes;
        self.done = 0;
        self.send();
    }
    fn advance(&mut self, bytes: u64) {
        self.done += bytes;
        if self
            .last
            .is_none_or(|t| t.elapsed() > Duration::from_millis(100))
        {
            self.send();
        }
    }
    fn finish(&mut self) {
        self.done = self.total;
        self.send();
    }
}

impl EmitProgress<'_> {
    fn send(&mut self) {
        self.last = Some(Instant::now());
        emit(
            self.app,
            self.path,
            DeployEvent::Progress {
                label: self.label.clone(),
                done: self.done,
                total: self.total,
            },
        );
    }
}

/// Run an operation on a project: one at a time, with Start/Finished around it and
/// errors reported as a Failed event. Returns whether it succeeded.
async fn guarded<F>(app: &AppHandle, path: &Path, action: &str, op: F) -> bool
where
    F: AsyncFnOnce() -> anyhow::Result<()>,
{
    let state = app.state::<AppState>();
    let Some(_guard) = BusyGuard::take(&state, path) else {
        emit(
            app,
            path,
            DeployEvent::Failed {
                error: UiError::new("busy", "another operation is running on this project"),
            },
        );
        return false;
    };
    emit(
        app,
        path,
        DeployEvent::Start {
            action: action.into(),
        },
    );
    let ok = match op().await {
        Ok(()) => true,
        Err(e) => {
            emit(app, path, DeployEvent::Failed { error: e.into() });
            false
        }
    };
    emit(app, path, DeployEvent::Finished { ok });
    let _ = app.emit("project-changed", path.display().to_string());
    ok
}

/// Run the build commands, push, then restart the touched resources.
pub async fn push(app: &AppHandle, path: &Path, force: bool, action: &str) -> bool {
    guarded(app, path, action, async || {
        let project = Project::load(path)?;
        let commands = project.config.hooks.before_push.clone();
        if !commands.is_empty() {
            let (app2, path2, root) = (app.clone(), path.to_path_buf(), project.root.clone());
            tokio::task::spawn_blocking(move || {
                hooks::run_captured(&commands, &root, |e| match e {
                    HookEvent::Start(c) => {
                        emit(&app2, &path2, DeployEvent::Hook { command: c.into() })
                    }
                    HookEvent::Output(l) => {
                        emit(&app2, &path2, DeployEvent::HookOutput { line: l.into() })
                    }
                })
            })
            .await??;
        }
        let mut s = open(app, project).await?;
        let started = Instant::now();
        let mut progress = EmitProgress {
            app,
            path,
            label: String::new(),
            total: 0,
            done: 0,
            last: None,
        };
        let out = s.push(force, false, &mut progress).await?;
        if out.ops.is_empty() {
            emit(app, path, DeployEvent::UpToDate);
            return Ok(());
        }
        emit(
            app,
            path,
            DeployEvent::Changes {
                ops: out.ops.clone(),
            },
        );
        if let Some(v) = out.version.clone() {
            emit(
                app,
                path,
                DeployEvent::Pushed {
                    version: v,
                    bytes: out.uploaded_bytes,
                    seconds: started.elapsed().as_secs_f64(),
                },
            );
        }
        restart_affected(app, path, &mut s, &out.affected).await;
        Ok(())
    })
    .await
}

pub async fn rollback(app: &AppHandle, path: &Path, version: &str) -> bool {
    guarded(app, path, "rollback", async || {
        let project = Project::load(path)?;
        let mut s = open(app, project).await?;
        let (v, affected) = s.rollback(version, false).await?;
        emit(
            app,
            path,
            DeployEvent::RolledBack {
                version: v,
                to: version.to_string(),
            },
        );
        restart_affected(app, path, &mut s, &affected).await;
        Ok(())
    })
    .await
}

/// Restart every resource of the project (or those named in its config).
pub async fn restart(app: &AppHandle, path: &Path) -> bool {
    guarded(app, path, "restart", async || {
        let project = Project::load(path)?;
        let mut s = open(app, project).await?;
        let a = s.analyze().await?;
        let changed = paddock_core::fivem::resource_dirs(&a.remote)
            .iter()
            .map(|d| paddock_core::fivem::resource_name(d))
            .collect();
        let affected = Affected {
            changed,
            removed: Vec::new(),
        };
        if s.restart_commands(&affected).is_empty() {
            anyhow::bail!("no resource found in this project (no fxmanifest.lua on the PC)");
        }
        restart_affected(app, path, &mut s, &affected).await;
        Ok(())
    })
    .await
}

/// Start the folder's automatic deploys, as its mode says (nothing when manual).
pub fn start_auto(app: &AppHandle, path: PathBuf) -> anyhow::Result<()> {
    let state = app.state::<AppState>();
    if state.is_watching(&path) {
        return Ok(());
    }
    let task = match state.mode(&path) {
        DeployMode::Manual => return Ok(()),
        DeployMode::Save => follow_saves(app, &path)?,
        DeployMode::Commit => {
            let (app, path) = (app.clone(), path.clone());
            tauri::async_runtime::spawn(async move { follow_commits(&app, &path).await })
        }
    };
    state.watches.lock().unwrap().insert(path.clone(), task);
    let _ = app.emit("project-changed", path.display().to_string());
    Ok(())
}

/// Start every folder's automatic deploys (at launch, after pairing).
pub fn start_all(app: &AppHandle) {
    let paths = app.state::<AppState>().projects.lock().unwrap().clone();
    for path in paths {
        let _ = start_auto(app, path);
    }
}

/// Start them again, so the first check runs against a newly paired PC.
pub fn restart_all(app: &AppHandle) {
    let paths = app.state::<AppState>().projects.lock().unwrap().clone();
    for path in paths {
        stop_auto(app, &path);
        let _ = start_auto(app, path);
    }
}

pub fn stop_auto(app: &AppHandle, path: &Path) {
    let state = app.state::<AppState>();
    if let Some(t) = state.watches.lock().unwrap().remove(path) {
        t.abort();
    }
    let _ = app.emit("project-changed", path.display().to_string());
}

/// Change the folder's mode, keep it, and restart its automatic deploys.
pub fn set_mode(app: &AppHandle, path: &Path, mode: DeployMode) -> anyhow::Result<()> {
    stop_auto(app, path);
    let state = app.state::<AppState>();
    state.modes.lock().unwrap().insert(path.to_path_buf(), mode);
    state.save_projects()?;
    start_auto(app, path.to_path_buf())
}

/// Push now, then again on every saved change.
fn follow_saves(
    app: &AppHandle,
    path: &Path,
) -> anyhow::Result<tauri::async_runtime::JoinHandle<()>> {
    let project = Project::load(path)?;
    let filter = project.filter()?;
    let with_build = !project.config.hooks.before_push.is_empty();
    let mut watcher = ChangeWatcher::new(&project, &filter, with_build)?;
    let app2 = app.clone();
    let path2 = path.to_path_buf();
    Ok(tauri::async_runtime::spawn(async move {
        loop {
            push(&app2, &path2, false, "watch").await;
            if let Err(e) = watcher.mark_seen() {
                emit(&app2, &path2, DeployEvent::Failed { error: e.into() });
            }
            match watcher.changed().await {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    emit(&app2, &path2, DeployEvent::Failed { error: e.into() });
                    break;
                }
            }
        }
    }))
}

/// Deploy whenever HEAD moves: a commit, amend, checkout, pull or reset, made in
/// the app, a terminal or an editor. The reflog is watched, git is only run when
/// it changed. At start, deploys if the PC does not run HEAD yet.
async fn follow_commits(app: &AppHandle, path: &Path) {
    let mut seen: Option<String> = None;
    let mut stamp: Option<(u64, std::time::SystemTime)> = None;
    let mut git_dir: Option<PathBuf> = None;
    loop {
        if git_dir.as_ref().is_none_or(|d| !d.is_dir()) {
            git_dir = git::git_dir(path).await;
        }
        let Some(dir) = &git_dir else {
            // Not a repository (yet).
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        let now = [dir.join("logs/HEAD"), dir.join("HEAD")]
            .iter()
            .filter_map(|f| std::fs::metadata(f).ok())
            .filter_map(|m| Some((m.len(), m.modified().ok()?)))
            .max_by_key(|(_, t)| *t);
        if now != stamp {
            stamp = now;
            let head = git::head_sha(path).await;
            if head.is_some() && head != seen {
                let first = seen.is_none();
                seen = head.clone();
                if !first || pc_behind(app, path, head.as_deref()).await {
                    push(app, path, false, "commit").await;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
}

/// Whether the PC runs another commit than `head` (false when it cannot be told).
async fn pc_behind(app: &AppHandle, path: &Path, head: Option<&str>) -> bool {
    let Ok(project) = Project::load(path) else {
        return false;
    };
    let Ok(mut s) = open(app, project).await else {
        return false;
    };
    match s.history().await {
        Ok((Some(live), _)) => live.git.as_ref().map(|g| g.commit.as_str()) != head,
        Ok((None, _)) => true,
        Err(_) => false,
    }
}

async fn open(app: &AppHandle, project: Project) -> anyhow::Result<SyncSession> {
    let home = app.state::<AppState>().home();
    SyncSession::open(project, &home).await
}

/// Restart resources; the push already happened, so problems are warnings. The
/// console lines come through the console feed.
async fn restart_affected(app: &AppHandle, path: &Path, s: &mut SyncSession, affected: &Affected) {
    let cmds = s.restart_commands(affected);
    if cmds.is_empty() {
        return;
    }
    match s.run_resources(cmds, 0).await {
        Ok((results, _)) => emit(app, path, DeployEvent::Restarted { results }),
        Err(e) => {
            let message = match e.downcast_ref::<RemoteError>() {
                Some(re) if re.code == ErrorCode::BridgeOffline => {
                    "Ressources non redémarrées : paddock-bridge non connecté".to_string()
                }
                _ => format!("Échec du redémarrage : {e:#}"),
            };
            emit(app, path, DeployEvent::Warning { message });
        }
    }
}

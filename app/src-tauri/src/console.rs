//! Live links with the paired PC: a watcher that tells whether the PC is
//! reachable and lists its servers, and one console stream per server (those
//! the PC lists, and those of the app's projects).

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use paddock_client::Project;
use paddock_client::home::client_name;
use paddock_core::proto::{ErrorCode, RemoteError};

use crate::dto::{ConsoleMsg, ConsoleState, PcState};
use crate::state::{AppState, CONSOLE_KEEP, ConsoleFeed};

/// Lines asked for on the first connection.
const FIRST_BACKLOG: usize = 300;
/// How often the PC watcher asks for the server list.
const PC_POLL: Duration = Duration::from_secs(3);

/// Start the PC watcher (once) and the console feeds of the projects' servers.
pub fn sync_feeds(app: &AppHandle) {
    let state = app.state::<AppState>();
    {
        let mut watcher = state.pc_watcher.lock().unwrap();
        if watcher.as_ref().is_none_or(|t| t.inner().is_finished()) {
            *watcher = Some(tauri::async_runtime::spawn(watch_pc(app.clone())));
        }
    }
    let paired = state.home().paired().ok().flatten().is_some();
    let wanted: BTreeSet<String> = if paired {
        state
            .projects
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| Project::load(p).ok())
            .map(|p| p.config.remote.server)
            .chain(state.servers.lock().unwrap().iter().map(|s| s.id.clone()))
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut feeds = state.consoles.lock().unwrap();
    feeds.retain(|server, feed| {
        let keep = wanted.contains(server);
        if !keep {
            feed.task.abort();
        }
        keep
    });
    for server in wanted {
        if feeds
            .get(&server)
            .is_some_and(|f| !f.task.inner().is_finished())
        {
            continue;
        }
        let lines = Arc::new(Mutex::new(VecDeque::new()));
        let task = tauri::async_runtime::spawn(run(app.clone(), server.clone(), lines.clone()));
        feeds.insert(server, ConsoleFeed { task, lines });
    }
}

/// Start over after a pairing or an unpairing.
pub fn restart_feeds(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.pc_revoked.store(false, Ordering::Relaxed);
    state.pc_connected.store(false, Ordering::Relaxed);
    state.servers.lock().unwrap().clear();
    if let Some(t) = state.pc_watcher.lock().unwrap().take() {
        t.abort();
    }
    for (_, f) in state.consoles.lock().unwrap().drain() {
        f.task.abort();
    }
    emit_pc(app);
    sync_feeds(app);
}

pub fn pc_state(state: &AppState) -> PcState {
    PcState {
        connected: state.pc_connected.load(Ordering::Relaxed),
        revoked: state.pc_revoked.load(Ordering::Relaxed),
        servers: state.servers.lock().unwrap().clone(),
    }
}

pub fn emit_pc(app: &AppHandle) {
    let _ = app.emit("pc-state", pc_state(&app.state::<AppState>()));
}

/// Ask the PC for its servers every few seconds: that tells whether it is
/// reachable, whether it still knows this Mac, and what runs on it.
async fn watch_pc(app: AppHandle) {
    loop {
        poll_pc(&app).await;
        tokio::time::sleep(PC_POLL).await;
    }
}

/// One poll of the PC; emits `pc-state` when something changed.
pub async fn poll_pc(app: &AppHandle) {
    let Some(entry) = app.state::<AppState>().home().paired().ok().flatten() else {
        return;
    };
    let result = paddock_client::conn::servers(&entry, &client_name()).await;
    let state = app.state::<AppState>();
    let (up, revoked, servers) = match result {
        Ok(list) => (true, false, list),
        Err(e) => {
            let unauthorized = e
                .downcast_ref::<RemoteError>()
                .is_some_and(|r| r.code == ErrorCode::Unauthorized);
            (false, unauthorized, state.servers.lock().unwrap().clone())
        }
    };
    let mut changed = state.pc_connected.swap(up, Ordering::Relaxed) != up;
    changed |= state.pc_revoked.swap(revoked, Ordering::Relaxed) != revoked;
    let (ids_changed, run_changed) = {
        let mut kept = state.servers.lock().unwrap();
        let ids = |l: &[paddock_core::proto::ServerInfo]| {
            l.iter().map(|s| s.id.clone()).collect::<Vec<_>>()
        };
        let runs = |l: &[paddock_core::proto::ServerInfo]| {
            l.iter()
                .map(|s| (s.id.clone(), s.run, s.name.clone()))
                .collect::<Vec<_>>()
        };
        let r = (ids(&kept) != ids(&servers), runs(&kept) != runs(&servers));
        changed |= *kept != servers;
        *kept = servers;
        r
    };
    if changed {
        emit_pc(app);
    }
    if ids_changed {
        sync_feeds(app);
    }
    if ids_changed || run_changed {
        crate::tray::rebuild(app);
    }
}

async fn run(
    app: AppHandle,
    server: String,
    lines: Arc<Mutex<VecDeque<paddock_core::proto::ConsoleLine>>>,
) {
    let connected = AtomicBool::new(false);
    let mut backlog = FIRST_BACKLOG;
    loop {
        let entry = app.state::<AppState>().home().paired().ok().flatten();
        if let Some(entry) = entry {
            let emit = |up: bool| {
                let _ = app.emit(
                    "console-state",
                    ConsoleState {
                        server: server.clone(),
                        connected: up,
                    },
                );
            };
            let set = |up: bool| {
                if connected.swap(up, Ordering::Relaxed) != up {
                    emit(up);
                }
            };
            let _ = paddock_client::conn::console(
                &entry,
                &client_name(),
                &server,
                backlog,
                true,
                |batch| {
                    set(true);
                    if !batch.is_empty() {
                        {
                            let mut kept = lines.lock().unwrap();
                            kept.extend(batch.iter().cloned());
                            while kept.len() > CONSOLE_KEEP {
                                kept.pop_front();
                            }
                        }
                        let _ = app.emit(
                            "console",
                            ConsoleMsg {
                                server: server.clone(),
                                lines: batch,
                            },
                        );
                    }
                    true
                },
            )
            .await;
            set(false);
            backlog = 0;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

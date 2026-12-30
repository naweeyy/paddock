//! Starting and stopping the FiveM servers of the PC.
//!
//! A server is started the way it is by hand: its `FXServer.exe` starts txAdmin,
//! which starts the game server. paddock runs it without a window and writes its
//! output to `servers/<id>/console.log` in the data folder, which it reads back for
//! the console: the server does not depend on the agent, and an agent started
//! again picks it up where it was (`run.json`). Servers started by hand are
//! recognized by the path of their FXServer.exe, and can be stopped too.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tracing::{info, warn};

use paddock_core::proto::{ConsoleLine, ErrorCode, RunState};

use crate::bridge::{self, Bridge};
use crate::config::ServerConfig;
use crate::store::AgentError;

/// txAdmin's web port when nothing else is set.
pub const DEFAULT_TXADMIN_PORT: u16 = 40120;
/// FXServer's game port when server.cfg sets none.
pub const DEFAULT_GAME_PORT: u16 = 30120;
/// A server started by paddock counts as starting until its bridge connects, for
/// at most this long.
const STARTING_FOR: u64 = 180;
/// How long to wait for a stopped server's processes to go away.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// What survives an agent restart about a server paddock started.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RunFile {
    pid: u32,
    started: u64,
    #[serde(default)]
    txadmin_port: Option<u16>,
}

#[derive(Debug, Clone)]
struct Managed {
    pid: u32,
    started: u64,
    txadmin_port: Option<u16>,
}

/// What the runtime knows about a server right now.
#[derive(Debug, Clone, Default)]
pub struct Observed {
    pub run: RunState,
    pub managed: bool,
    pub since: Option<u64>,
    pub txadmin_port: Option<u16>,
}

pub struct Runtime {
    /// `servers/` in the agent data folder.
    data: PathBuf,
    managed: Mutex<HashMap<String, Managed>>,
    stopping: Mutex<HashSet<String>>,
    /// One start or stop at a time per server.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// `None` when the OS refused to list processes.
    sys: Mutex<(Option<System>, Option<std::time::Instant>)>,
}

/// Processes are listed at most this often (each server's state needs them).
const PROCESS_CACHE: Duration = Duration::from_millis(300);

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Compare executable paths the way the OS does.
fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '/' && out.ends_with('/') {
            continue;
        }
        out.push(c);
    }
    if cfg!(windows) {
        out.to_lowercase()
    } else {
        out
    }
}

/// Game ports a server.cfg declares (`endpoint_add_tcp "0.0.0.0:30120"`).
pub fn game_ports(data: &Path) -> Vec<u16> {
    let mut ports: Vec<u16> = std::fs::read_to_string(data.join("server.cfg"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("endpoint_add_tcp") || l.starts_with("endpoint_add_udp"))
        .filter_map(|l| {
            let v = l.split_whitespace().nth(1)?.trim_matches('"');
            v.rsplit(':').next()?.parse().ok()
        })
        .collect();
    ports.sort_unstable();
    ports.dedup();
    if ports.is_empty() {
        ports.push(DEFAULT_GAME_PORT);
    }
    ports
}

/// Turn a line of FXServer's output into a console line: `[channel] message`,
/// with terminal colors turned into FiveM's `^n` codes.
pub fn parse_output(raw: &str) -> ConsoleLine {
    let text = ansi_to_fivem(raw.trim_end_matches(['\r', '\n']));
    let (channel, message) = match text.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((ch, rest)) if ch.len() <= 40 && !ch.trim().is_empty() => (
            ch.trim().to_string(),
            rest.strip_prefix(' ').unwrap_or(rest).to_string(),
        ),
        _ => ("fxserver".to_string(), text),
    };
    ConsoleLine {
        ts_ms: bridge::now_ms(),
        channel,
        message,
    }
}

fn ansi_to_fivem(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.peek() != Some(&'[') {
            continue;
        }
        chars.next();
        let mut seq = String::new();
        let mut end = None;
        for c in chars.by_ref() {
            if c.is_ascii_alphabetic() {
                end = Some(c);
                break;
            }
            seq.push(c);
        }
        if end != Some('m') {
            continue;
        }
        for code in seq.split(';') {
            let fx = match code {
                "" | "0" | "39" => "^0",
                "31" | "91" => "^1",
                "32" | "92" => "^2",
                "33" | "93" => "^3",
                "34" | "94" => "^4",
                "36" | "96" => "^5",
                "35" | "95" => "^6",
                "37" | "97" => "^7",
                "90" => "^9",
                _ => continue,
            };
            out.push_str(fx);
        }
    }
    out
}

impl Runtime {
    pub fn new(data_dir: &Path) -> Arc<Self> {
        Arc::new(Self {
            data: data_dir.join("servers"),
            managed: Mutex::default(),
            stopping: Mutex::default(),
            locks: Mutex::default(),
            sys: Mutex::new((System::new().ok(), None)),
        })
    }

    fn dir(&self, id: &str) -> PathBuf {
        self.data.join(id)
    }

    fn lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_default()
            .clone()
    }

    /// Process ids running this FXServer.exe (txAdmin, the game server and its
    /// helpers all are).
    fn processes_of(&self, exe: &Path) -> Vec<u32> {
        let want = norm(exe);
        let mut guard = self.sys.lock().unwrap();
        let (sys, at) = &mut *guard;
        let Some(sys) = sys else { return Vec::new() };
        if at.is_none_or(|t| t.elapsed() >= PROCESS_CACHE) {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                // Always: a process listed between its fork and its exec would
                // otherwise keep its parent's command line.
                ProcessRefreshKind::nothing()
                    .with_exe(UpdateKind::Always)
                    .with_cmd(UpdateKind::Always),
            );
            *at = Some(std::time::Instant::now());
        }
        let mut pids: Vec<u32> = sys
            .processes()
            .values()
            .filter(|p| {
                !matches!(p.status(), sysinfo::ProcessStatus::Zombie)
                    && (p.exe().is_some_and(|e| norm(e) == want)
                        || p.cmd().iter().take(2).any(|a| norm(Path::new(a)) == want))
            })
            .map(|p| p.pid().as_u32())
            .collect();
        pids.sort_unstable();
        pids
    }

    /// The processes of a server's FXServer.exe, txAdmin included.
    pub fn pids(&self, s: &ServerConfig) -> Vec<u32> {
        s.fxserver
            .as_ref()
            .map(|exe| self.processes_of(exe))
            .unwrap_or_default()
    }

    /// Which of `pids` still run. By id only: reading a process's command line
    /// can fail for a moment, its id cannot.
    fn still_running(&self, pids: &[u32]) -> Vec<u32> {
        let mut guard = self.sys.lock().unwrap();
        let Some(sys) = &mut guard.0 else {
            return Vec::new();
        };
        let ids: Vec<sysinfo::Pid> = pids.iter().map(|p| sysinfo::Pid::from_u32(*p)).collect();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&ids),
            true,
            ProcessRefreshKind::nothing(),
        );
        ids.iter()
            .filter(|id| {
                sys.process(**id)
                    .is_some_and(|p| !matches!(p.status(), sysinfo::ProcessStatus::Zombie))
            })
            .map(|id| id.as_u32())
            .collect()
    }

    fn alive(&self, pid: u32) -> bool {
        !self.still_running(&[pid]).is_empty()
    }

    /// The state of a server, given whether its bridge is connected.
    pub fn observe(&self, s: &ServerConfig, bridge_online: bool, bridge_in_cfg: bool) -> Observed {
        let managed = self.managed.lock().unwrap().get(&s.id).cloned();
        let running = managed.is_some()
            || bridge_online
            || s.fxserver
                .as_ref()
                .is_some_and(|exe| !self.processes_of(exe).is_empty());
        let run = if self.stopping.lock().unwrap().contains(&s.id) {
            RunState::Stopping
        } else if !running {
            RunState::Stopped
        } else if let Some(m) = &managed
            && !bridge_online
            && bridge_in_cfg
            && now_unix().saturating_sub(m.started) < STARTING_FOR
        {
            RunState::Starting
        } else {
            RunState::Running
        };
        Observed {
            run,
            managed: managed.is_some(),
            since: managed.as_ref().map(|m| m.started),
            txadmin_port: managed
                .as_ref()
                .and_then(|m| m.txadmin_port)
                .or(s.txadmin_port)
                .or_else(|| (run != RunState::Stopped).then_some(DEFAULT_TXADMIN_PORT)),
        }
    }

    /// Pick up the servers an earlier agent started and that still run.
    pub fn adopt(
        self: &Arc<Self>,
        servers: &[ServerConfig],
        bridges: &HashMap<String, Arc<Bridge>>,
    ) {
        for s in servers {
            let path = self.dir(&s.id).join("run.json");
            let Some(run) = std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<RunFile>(&b).ok())
            else {
                continue;
            };
            let Some(exe) = &s.fxserver else { continue };
            // The id could belong to another program after a reboot: check the path.
            if !self.processes_of(exe).contains(&run.pid) {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            info!(server = %s.id, pid = run.pid, "server started earlier by paddock is still running");
            self.managed.lock().unwrap().insert(
                s.id.clone(),
                Managed {
                    pid: run.pid,
                    started: run.started,
                    txadmin_port: run.txadmin_port,
                },
            );
            if let Some(b) = bridges.get(&s.id) {
                // Read on from the end: older lines were shown by the previous agent.
                let log = self.dir(&s.id).join("console.log");
                let offset = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
                self.clone().follow(s.clone(), b.clone(), run.pid, offset);
            }
        }
    }

    /// Start a server. `others` are the other servers with their state, to check
    /// ports.
    pub async fn start(
        self: &Arc<Self>,
        s: &ServerConfig,
        bridge: Arc<Bridge>,
        others: &[(ServerConfig, Observed)],
    ) -> Result<(), AgentError> {
        let lock = self.lock(&s.id);
        let _guard = lock.lock().await;
        let exe = s.fxserver.clone().filter(|p| p.is_file()).ok_or_else(|| {
            AgentError::new(
                ErrorCode::CannotStart,
                match &s.fxserver {
                    None => "no FXServer.exe configured for this server (fxserver in agent.toml)"
                        .to_string(),
                    Some(p) => format!("{} not found (fxserver in agent.toml)", p.display()),
                },
            )
        })?;
        if self.managed.lock().unwrap().contains_key(&s.id) || !self.processes_of(&exe).is_empty() {
            return Err(AgentError::new(
                ErrorCode::AlreadyRunning,
                format!("{} is already running", s.name),
            ));
        }
        let running: Vec<&(ServerConfig, Observed)> = others
            .iter()
            .filter(|(_, o)| o.run != RunState::Stopped)
            .collect();
        let mine = game_ports(&s.data);
        for (o, _) in &running {
            if let Some(p) = game_ports(&o.data).iter().find(|p| mine.contains(p)) {
                return Err(AgentError::new(
                    ErrorCode::PortInUse,
                    format!(
                        "{} already uses the game port {p}: stop it, or give this server another \
                         endpoint_add_tcp/udp port in its server.cfg",
                        o.name
                    ),
                ));
            }
        }
        // txAdmin's web port: the configured one, else the default unless another
        // running server has it, then the next free one.
        let taken: HashSet<u16> = running.iter().filter_map(|(_, o)| o.txadmin_port).collect();
        let txadmin_port = match s.txadmin_port {
            Some(p) if taken.contains(&p) => {
                return Err(AgentError::new(
                    ErrorCode::PortInUse,
                    format!("another running server already uses the txAdmin port {p}"),
                ));
            }
            Some(p) => Some(p),
            None if !taken.contains(&DEFAULT_TXADMIN_PORT) => None,
            None => Some(
                (DEFAULT_TXADMIN_PORT + 1..DEFAULT_TXADMIN_PORT + 50)
                    .find(|p| {
                        !taken.contains(p) && std::net::TcpListener::bind(("0.0.0.0", *p)).is_ok()
                    })
                    .ok_or_else(|| {
                        AgentError::new(ErrorCode::PortInUse, "no free port for txAdmin")
                    })?,
            ),
        };

        let dir = self.dir(&s.id);
        std::fs::create_dir_all(&dir)?;
        let log_path = dir.join("console.log");
        let log = std::fs::File::create(&log_path)?;
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.current_dir(exe.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log));
        // Only what differs from txAdmin's defaults (txData next to the FXServer
        // folder, port 40120) is passed, as txAdmin 8 reads it: TXHOST_* variables.
        if let Some(tx) = &s.txdata {
            let default = exe
                .parent()
                .and_then(Path::parent)
                .map(|p| p.join("txData"));
            if default.as_ref().is_none_or(|d| norm(d) != norm(tx)) {
                cmd.env("TXHOST_DATA_PATH", tx);
            }
        }
        if let Some(p) = txadmin_port {
            cmd.env("TXHOST_TXA_PORT", p.to_string());
        }
        if s.profile != "default" {
            cmd.arg("+set").arg("serverProfile").arg(&s.profile);
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| {
            AgentError::new(
                ErrorCode::CannotStart,
                format!("cannot start {}: {e}", exe.display()),
            )
        })?;
        let pid = child.id().unwrap_or(0);
        let started = now_unix();
        let run = RunFile {
            pid,
            started,
            txadmin_port,
        };
        let _ = std::fs::write(
            dir.join("run.json"),
            serde_json::to_vec(&run).unwrap_or_default(),
        );
        self.managed.lock().unwrap().insert(
            s.id.clone(),
            Managed {
                pid,
                started,
                txadmin_port,
            },
        );
        // Reap the process when it ends (the follower notices it too).
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        bridge.push_line(ConsoleLine {
            ts_ms: bridge::now_ms(),
            channel: "paddock".into(),
            message: format!("^2Starting {}…^0", s.name),
        });
        self.clone().follow(s.clone(), bridge, pid, 0);
        info!(server = %s.id, pid, port = ?txadmin_port, "server started");
        Ok(())
    }

    /// Read the server's output into its console until it stops.
    fn follow(self: Arc<Self>, s: ServerConfig, bridge: Arc<Bridge>, pid: u32, offset: u64) {
        bridge.set_process_output(true);
        let log_path = self.dir(&s.id).join("console.log");
        tokio::spawn(async move {
            let mut offset = offset;
            let mut partial = String::new();
            let mut ticks = 0u32;
            loop {
                let done = ticks % 8 == 7 && {
                    let rt = self.clone();
                    !tokio::task::spawn_blocking(move || rt.alive(pid))
                        .await
                        .unwrap_or(false)
                };
                if let Ok(mut f) = std::fs::File::open(&log_path) {
                    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    if len < offset {
                        offset = 0;
                    }
                    if len > offset && f.seek(SeekFrom::Start(offset)).is_ok() {
                        let mut buf = Vec::new();
                        let _ = f.take(4 << 20).read_to_end(&mut buf);
                        offset += buf.len() as u64;
                        partial.push_str(&String::from_utf8_lossy(&buf));
                        while let Some(i) = partial.find('\n') {
                            let line: String = partial.drain(..=i).collect();
                            if !line.trim().is_empty() {
                                bridge.push_line(parse_output(&line));
                            }
                        }
                    }
                }
                if done {
                    break;
                }
                ticks += 1;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            self.ended(&s, &bridge, Some(pid));
        });
    }

    /// The server paddock started ended (`pid`, or whichever it was): forget it,
    /// once.
    fn ended(&self, s: &ServerConfig, bridge: &Bridge, pid: Option<u32>) {
        let was_ours = {
            let mut m = self.managed.lock().unwrap();
            match m.get(&s.id) {
                Some(x) if pid.is_none_or(|p| p == x.pid) => {
                    m.remove(&s.id);
                    true
                }
                _ => false,
            }
        };
        if was_ours {
            bridge.set_process_output(false);
            let _ = std::fs::remove_file(self.dir(&s.id).join("run.json"));
            bridge.push_line(ConsoleLine {
                ts_ms: bridge::now_ms(),
                channel: "paddock".into(),
                message: format!("^3{} stopped.^0", s.name),
            });
            info!(server = %s.id, "server stopped");
        }
    }

    /// Stop a server, whoever started it: drop the players (so that frameworks
    /// save them), then end every process of its FXServer.exe.
    pub async fn stop(
        self: &Arc<Self>,
        s: &ServerConfig,
        bridge: &Bridge,
        message: &str,
    ) -> Result<(), AgentError> {
        let lock = self.lock(&s.id);
        let _guard = lock.lock().await;
        let Some(exe) = s.fxserver.clone() else {
            return Err(AgentError::new(
                ErrorCode::CannotStart,
                "no FXServer.exe configured for this server (fxserver in agent.toml): stop it from txAdmin",
            ));
        };
        let managed = self.managed.lock().unwrap().get(&s.id).map(|m| m.pid);
        let mut pids = self.processes_of(&exe);
        pids.extend(managed);
        pids.sort_unstable();
        pids.dedup();
        if pids.is_empty() {
            return Ok(());
        }
        self.stopping.lock().unwrap().insert(s.id.clone());
        struct Clear<'a>(&'a Mutex<HashSet<String>>, &'a str);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().remove(self.1);
            }
        }
        let _clear = Clear(&self.stopping, &s.id);

        if let Some(n) = bridge.drop_players(message).await {
            info!(server = %s.id, players = n, "players dropped before stopping");
            if n > 0 {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        kill(&pids, false);
        let deadline = tokio::time::Instant::now() + STOP_TIMEOUT;
        loop {
            let rt = self.clone();
            let e = exe.clone();
            let killed = pids.clone();
            let left = tokio::task::spawn_blocking(move || {
                let mut left = rt.still_running(&killed);
                left.extend(rt.processes_of(&e));
                left.sort_unstable();
                left.dedup();
                left
            })
            .await
            .unwrap_or_default();
            if left.is_empty() {
                break;
            }
            if tokio::time::Instant::now() > deadline {
                kill(&left, true);
                warn!(server = %s.id, ?left, "processes still running after the stop");
                return Err(AgentError::new(
                    ErrorCode::Internal,
                    format!("{} did not stop in time", s.name),
                ));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        // Its output may still hold lines: give the follower a moment to read them.
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.ended(s, bridge, None);
        Ok(())
    }
}

/// End processes and their children.
fn kill(pids: &[u32], hard: bool) {
    for pid in pids {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = hard;
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = std::process::Command::new("kill")
                .args([if hard { "-KILL" } else { "-TERM" }, &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_lines_become_console_lines() {
        let l = parse_output("[    script:qbx_core] \x1b[31merror\x1b[0m here\r\n");
        assert_eq!(l.channel, "script:qbx_core");
        assert_eq!(l.message, "^1error^0 here");
        let l = parse_output("plain text");
        assert_eq!(l.channel, "fxserver");
        assert_eq!(l.message, "plain text");
    }

    #[test]
    fn game_ports_come_from_server_cfg() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(game_ports(tmp.path()), vec![30120]);
        std::fs::write(
            tmp.path().join("server.cfg"),
            "endpoint_add_tcp \"0.0.0.0:30125\"\nendpoint_add_udp \"0.0.0.0:30125\"\n# endpoint_add_tcp \"0.0.0.0:1\"\n",
        )
        .unwrap();
        assert_eq!(game_ports(tmp.path()), vec![30125]);
    }

    #[cfg(unix)]
    fn server(root: &Path, id: &str, cfg: &str) -> ServerConfig {
        use std::os::unix::fs::PermissionsExt;
        let dir = root.join(id);
        let exe = dir.join("server/FXServer.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/server.cfg"), cfg).unwrap();
        std::fs::write(
            &exe,
            "#!/bin/sh\ntrap 'exit 0' TERM\necho \"port=$TXHOST_TXA_PORT\"\nwhile :; do sleep 1; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        ServerConfig {
            id: id.into(),
            name: id.into(),
            data: dir.join("data"),
            fxserver: Some(exe),
            txdata: None,
            profile: "default".into(),
            txadmin_port: None,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn servers_running_together_need_their_own_ports() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = Runtime::new(&tmp.path().join("agent"));
        let a = server(tmp.path(), "a", "");
        let b = server(tmp.path(), "b", "");
        let c = server(tmp.path(), "c", "endpoint_add_tcp \"0.0.0.0:30121\"\n");
        let state = |s: &ServerConfig| (s.clone(), rt.observe(s, false, false));
        // A failed assertion must not leave the fake servers running.
        struct Cleanup(Arc<Runtime>, Vec<PathBuf>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for exe in &self.1 {
                    kill(&self.0.processes_of(exe), true);
                }
            }
        }
        let _cleanup = Cleanup(
            rt.clone(),
            [&a, &b, &c]
                .iter()
                .filter_map(|s| s.fxserver.clone())
                .collect(),
        );

        rt.start(&a, Bridge::new("a".into()), &[state(&b), state(&c)])
            .await
            .unwrap();
        // Same game port as a, which runs.
        let err = rt
            .start(&b, Bridge::new("b".into()), &[state(&a), state(&c)])
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PortInUse);
        // Another game port: starts, with the next txAdmin port.
        rt.start(&c, Bridge::new("c".into()), &[state(&a), state(&b)])
            .await
            .unwrap();
        assert_eq!(rt.observe(&c, false, false).txadmin_port, Some(40121));
        assert_eq!(rt.observe(&a, false, false).txadmin_port, Some(40120));

        for s in [&a, &c] {
            rt.stop(s, &Bridge::new(String::new()), "bye")
                .await
                .unwrap();
            let o = rt.observe(s, false, false);
            let left = rt.processes_of(s.fxserver.as_ref().unwrap());
            assert_eq!(
                o.run,
                RunState::Stopped,
                "{} {o:?}, processes {left:?}",
                s.id
            );
        }
    }

    #[test]
    fn paths_compare_like_the_os() {
        assert_eq!(
            norm(Path::new("C:/FiveM/server//FXServer.exe")),
            norm(Path::new(r"C:\FiveM\server\FXServer.exe"))
        );
    }
}

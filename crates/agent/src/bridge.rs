//! Link with the `paddock-bridge` resource running inside each FXServer.
//!
//! The resource cannot listen on a socket, so it polls the agent: every ~200 ms it
//! POSTs the console lines it captured and the results of finished commands to
//! `http://127.0.0.1:<bridge port>/bridge/sync`, and gets back the commands to run.
//! The listener only binds to loopback. Each server's copy of the resource has its
//! own token (written into its `config.json`), which tells the agent which server
//! is polling.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, oneshot};

use paddock_core::proto::{
    ConsoleLine, ErrorCode, ResourceCommand, ResourceInfo, ResourceResult, ResourceVerb,
    StartupEntry, valid_resource_name,
};

use crate::store::AgentError;

/// The bridge counts as connected if it polled this recently.
const ONLINE_WINDOW: Duration = Duration::from_secs(3);
/// How long to wait for one command to finish.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_COMMAND: usize = 1024;
/// Console lines kept for `paddock logs`.
const BACKLOG: usize = 2000;

const TOKENS_FILE: &str = "bridge-tokens.json";

pub const BRIDGE_NAME: &str = "paddock-bridge";
const BRIDGE_MANIFEST: &str = include_str!("../bridge/fxmanifest.lua");
const BRIDGE_SERVER: &str = include_str!("../bridge/server.lua");

#[derive(Debug, Clone, Serialize)]
struct WireCommand {
    id: u64,
    verb: &'static str,
    resource: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct WireResult {
    id: u64,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    state: String,
    #[serde(default)]
    message: Option<String>,
}

struct Pending {
    reply: oneshot::Sender<WireResult>,
}

#[derive(Default)]
struct State_ {
    last_seen: Option<Instant>,
    next_id: u64,
    queue: VecDeque<(u64, WireCommand)>,
    waiting: HashMap<u64, Pending>,
    backlog: VecDeque<ConsoleLine>,
    /// The resources as the bridge last reported them, if it has yet.
    resources: Option<Vec<ResourceInfo>>,
}

pub struct Bridge {
    token: String,
    state: Mutex<State_>,
    console: broadcast::Sender<ConsoleLine>,
    /// The server was started by paddock: its console comes from FXServer's own
    /// output, which is complete, so the bridge's copy is ignored.
    process_output: std::sync::atomic::AtomicBool,
    pub perf: crate::perf::Perf,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Load each server's bridge token, creating the missing ones.
pub fn load_or_create_tokens(
    config_dir: &Path,
    servers: &[String],
) -> anyhow::Result<HashMap<String, String>> {
    let path = config_dir.join(TOKENS_FILE);
    let mut tokens: HashMap<String, String> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut changed = false;
    for id in servers {
        if tokens.get(id).is_none_or(|t| t.len() < 32) {
            tokens.insert(id.clone(), paddock_core::pair::random_token());
            changed = true;
        }
    }
    if changed {
        std::fs::create_dir_all(config_dir)?;
        paddock_core::fsutil::write_private(&path, &serde_json::to_vec_pretty(&tokens)?)?;
    }
    Ok(tokens)
}

/// Folder of the bridge resource in a server data folder.
pub fn bridge_dir(data: &Path) -> std::path::PathBuf {
    data.join("resources").join("[paddock]").join(BRIDGE_NAME)
}

/// Write (or refresh) the bridge resource of a server data folder. Files are only
/// rewritten when they differ. Returns its folder.
pub fn install(
    data: &Path,
    bridge_listen: SocketAddr,
    token: &str,
) -> anyhow::Result<std::path::PathBuf> {
    let dir = bridge_dir(data);
    std::fs::create_dir_all(&dir)?;
    let put = |name: &str, content: &[u8], private: bool| -> anyhow::Result<()> {
        let path = dir.join(name);
        if std::fs::read(&path).is_ok_and(|c| c == content) {
            return Ok(());
        }
        if private {
            paddock_core::fsutil::write_private(&path, content)?;
        } else {
            paddock_core::fsutil::write_atomic(&path, content)?;
        }
        Ok(())
    };
    put("fxmanifest.lua", BRIDGE_MANIFEST.as_bytes(), false)?;
    put("server.lua", BRIDGE_SERVER.as_bytes(), false)?;
    let port = bridge_listen.port();
    let config = serde_json::json!({
        "url": format!("http://127.0.0.1:{port}"),
        "token": token,
    });
    put(
        "config.json",
        serde_json::to_string_pretty(&config)?.as_bytes(),
        true,
    )?;
    Ok(dir)
}

/// What differs from what [`install`] would write, if anything.
pub fn install_problem(data: &Path, bridge_listen: SocketAddr, token: &str) -> Option<String> {
    let dir = bridge_dir(data);
    for (name, content) in [
        ("fxmanifest.lua", BRIDGE_MANIFEST),
        ("server.lua", BRIDGE_SERVER),
    ] {
        match std::fs::read(dir.join(name)) {
            Ok(c) if c == content.as_bytes() => {}
            Ok(_) => return Some(format!("{name} is outdated")),
            Err(_) => return Some(format!("{name} is missing")),
        }
    }
    let config: Option<Value> = std::fs::read(dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let Some(config) = config else {
        return Some("config.json is missing or invalid".into());
    };
    let url = format!("http://127.0.0.1:{}", bridge_listen.port());
    if config.get("url").and_then(Value::as_str) != Some(url.as_str())
        || config.get("token").and_then(Value::as_str) != Some(token)
    {
        return Some("config.json does not match this agent".into());
    }
    None
}

/// Does this server.cfg start the bridge?
pub fn cfg_mentions_bridge(data: &Path) -> bool {
    std::fs::read_to_string(data.join("server.cfg")).is_ok_and(|t| {
        t.lines().any(|l| {
            let l = l.trim();
            !l.starts_with('#') && !l.starts_with("//") && l.contains(BRIDGE_NAME)
        })
    })
}

const CFG_BEGIN: &str = "# paddock: added automatically, do not edit";
const CFG_END: &str = "# /paddock";

/// What server.cfg needs for the bridge: start it and let it run its commands.
pub fn cfg_lines() -> Vec<String> {
    vec![
        format!("ensure {BRIDGE_NAME}"),
        format!("add_ace resource.{BRIDGE_NAME} command allow"),
    ]
}

/// Add the bridge's lines at the end of server.cfg, between two marker lines, or
/// bring that block up to date. Nothing else in the file changes, and a copy is
/// kept as server.cfg.bak before writing. Lines already added by hand count.
/// Returns whether the file was written.
pub fn write_cfg_block(data: &Path) -> anyhow::Result<bool> {
    let (mut lines, eol) = read_cfg(data)?;
    let mut wanted = cfg_lines();
    match block_range(&lines)? {
        Some((begin, end)) => {
            wanted.extend(managed_lines(&lines[begin + 1..end]));
            if lines[begin + 1..end] == wanted[..] {
                return Ok(false);
            }
            lines.splice(begin + 1..end, wanted);
        }
        None => {
            let active: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
            if wanted.iter().all(|w| active.contains(&w.as_str())) {
                return Ok(false);
            }
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(CFG_BEGIN.into());
            lines.extend(wanted);
            lines.push(CFG_END.into());
        }
    }
    write_cfg(data, &lines, eol)?;
    Ok(true)
}

/// Take the block written by [`write_cfg_block`] out of server.cfg, with the
/// blank line before it. Returns whether the file was written.
pub fn remove_cfg_block(data: &Path) -> anyhow::Result<bool> {
    let (mut lines, eol) = read_cfg(data)?;
    let Some((mut begin, end)) = block_range(&lines)? else {
        return Ok(false);
    };
    if begin > 0 && lines[begin - 1].trim().is_empty() {
        begin -= 1;
    }
    lines.drain(begin..=end);
    write_cfg(data, &lines, eol)?;
    Ok(true)
}

/// The `ensure` lines Paddock keeps in its block for resources started with the server.
fn managed_lines(block: &[String]) -> Vec<String> {
    block
        .iter()
        .filter(|l| {
            let mut words = l.split_whitespace();
            words.next() == Some("ensure") && words.next().is_some_and(|r| r != BRIDGE_NAME)
        })
        .map(|l| l.trim().to_string())
        .collect()
}

/// What starts or stops resources when the server starts: server.cfg and the
/// files it runs with `exec`, in order.
pub fn startup_entries(data: &Path) -> anyhow::Result<Vec<StartupEntry>> {
    let (lines, _) = read_cfg(data)?;
    let block = block_range(&lines)?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    scan_cfg(data, "server.cfg", &lines, block, &mut out, &mut seen, 0);
    Ok(out)
}

fn scan_cfg(
    data: &Path,
    file: &str,
    lines: &[String],
    block: Option<(usize, usize)>,
    out: &mut Vec<StartupEntry>,
    seen: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    seen.insert(file.to_lowercase());
    for (i, raw) in lines.iter().enumerate() {
        let mut words = raw.split_whitespace();
        let (Some(verb), Some(arg)) = (words.next(), words.next()) else {
            continue;
        };
        let verb = verb.to_lowercase();
        let arg = arg.trim_matches('"');
        match verb.as_str() {
            "ensure" | "start" | "stop" if arg != BRIDGE_NAME => out.push(StartupEntry {
                target: arg.to_string(),
                verb,
                file: file.to_string(),
                line: i as u32 + 1,
                managed: block.is_some_and(|(b, e)| i > b && i < e),
            }),
            "exec" if depth < 8 => {
                let rel = arg.replace('\\', "/");
                let path = Path::new(&rel);
                if !path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                    || seen.contains(&rel.to_lowercase())
                {
                    continue;
                }
                if let Ok(text) = std::fs::read_to_string(data.join(path)) {
                    let sub: Vec<String> = text.lines().map(str::to_string).collect();
                    scan_cfg(data, &rel, &sub, None, out, seen, depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Start `resource` with the server or not, with an `ensure` line in Paddock's
/// block. A resource started by another line of server.cfg cannot be turned off
/// here: that line is the user's.
pub fn set_startup(data: &Path, resource: &str, on: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        paddock_core::proto::valid_resource_name(resource) && resource != BRIDGE_NAME,
        "invalid resource name {resource:?}"
    );
    let line = format!("ensure {resource}");
    let others: Vec<StartupEntry> = startup_entries(data)?
        .into_iter()
        .filter(|e| !e.managed && e.target.eq_ignore_ascii_case(resource))
        .collect();
    write_cfg_block(data)?;
    let (mut lines, eol) = read_cfg(data)?;
    let Some((begin, end)) = block_range(&lines)? else {
        anyhow::bail!("server.cfg has no Paddock block and already starts the bridge by hand");
    };
    let mine = lines[begin + 1..end]
        .iter()
        .position(|l| l.trim() == line)
        .map(|n| begin + 1 + n);
    match (on, mine) {
        (true, None) if !others.iter().any(|e| e.verb != "stop") => {
            lines.insert(end, line);
        }
        (false, Some(at)) => {
            lines.remove(at);
        }
        (false, None) => {
            if let Some(e) = others.iter().find(|e| e.verb != "stop") {
                anyhow::bail!(
                    "{resource} is started by {} line {}, outside Paddock's block: change it there",
                    e.file,
                    e.line
                );
            }
            return Ok(());
        }
        _ => return Ok(()),
    }
    write_cfg(data, &lines, eol)
}

fn read_cfg(data: &Path) -> anyhow::Result<(Vec<String>, &'static str)> {
    let path = data.join("server.cfg");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    Ok((text.lines().map(str::to_string).collect(), eol))
}

fn write_cfg(data: &Path, lines: &[String], eol: &str) -> anyhow::Result<()> {
    let path = data.join("server.cfg");
    std::fs::copy(&path, data.join("server.cfg.bak"))
        .with_context(|| format!("cannot back up {}", path.display()))?;
    let mut text = lines.join(eol);
    text.push_str(eol);
    paddock_core::fsutil::write_atomic(&path, text.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
}

fn block_range(lines: &[String]) -> anyhow::Result<Option<(usize, usize)>> {
    let Some(begin) = lines.iter().position(|l| l.trim() == CFG_BEGIN) else {
        return Ok(None);
    };
    match lines[begin..].iter().position(|l| l.trim() == CFG_END) {
        Some(n) => Ok(Some((begin, begin + n))),
        None => {
            anyhow::bail!("server.cfg has \"{CFG_BEGIN}\" without \"{CFG_END}\": fix it by hand")
        }
    }
}

impl Bridge {
    pub fn new(token: String) -> Arc<Self> {
        let (console, _) = broadcast::channel(4096);
        Arc::new(Self {
            token,
            state: Mutex::new(State_::default()),
            console,
            process_output: Default::default(),
            perf: Default::default(),
        })
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    /// Take the console from FXServer's output (`true`) or from the bridge.
    pub fn set_process_output(&self, on: bool) {
        self.process_output
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Add a console line that did not come through the bridge.
    pub fn push_line(&self, line: ConsoleLine) {
        self.perf.note_line(line.ts_ms, &line.message);
        let mut st = self.state.lock().unwrap();
        Self::keep(&mut st, &self.console, line);
    }

    fn keep(st: &mut State_, console: &broadcast::Sender<ConsoleLine>, line: ConsoleLine) {
        if st.backlog.len() >= BACKLOG {
            st.backlog.pop_front();
        }
        st.backlog.push_back(line.clone());
        let _ = console.send(line);
    }

    /// Queue one command for the bridge; the receiver gets its result.
    fn enqueue(
        &self,
        verb: &'static str,
        resource: String,
        message: Option<String>,
    ) -> (u64, oneshot::Receiver<WireResult>) {
        let mut st = self.state.lock().unwrap();
        st.next_id += 1;
        let id = st.next_id;
        let (tx, rx) = oneshot::channel();
        st.queue.push_back((
            id,
            WireCommand {
                id,
                verb,
                resource,
                message,
            },
        ));
        st.waiting.insert(id, Pending { reply: tx });
        (id, rx)
    }

    /// Disconnect every player with `reason`, so that frameworks save them before
    /// the server is stopped. Returns how many were dropped, if the bridge answered.
    pub async fn drop_players(&self, reason: &str) -> Option<usize> {
        if !self.online() {
            return None;
        }
        let (id, rx) = self.enqueue("drop_all", String::new(), Some(reason.to_string()));
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(w)) if w.ok => Some(w.message.and_then(|m| m.parse().ok()).unwrap_or(0)),
            _ => {
                let mut st = self.state.lock().unwrap();
                st.waiting.remove(&id);
                st.queue.retain(|(qid, _)| *qid != id);
                None
            }
        }
    }

    pub fn online(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .last_seen
            .is_some_and(|t| t.elapsed() < ONLINE_WINDOW)
    }

    /// The server's resources, if the bridge is online and reports them.
    pub fn resources(&self) -> Option<Vec<ResourceInfo>> {
        if !self.online() {
            return None;
        }
        self.state.lock().unwrap().resources.clone()
    }

    /// Recent lines (oldest first) and a receiver for the following ones.
    pub fn subscribe(
        &self,
        backlog: usize,
    ) -> (Vec<ConsoleLine>, broadcast::Receiver<ConsoleLine>) {
        let st = self.state.lock().unwrap();
        let rx = self.console.subscribe();
        let skip = st.backlog.len().saturating_sub(backlog);
        (st.backlog.iter().skip(skip).cloned().collect(), rx)
    }

    /// Run commands one after the other (the bridge executes them in order).
    pub async fn run(
        &self,
        commands: Vec<ResourceCommand>,
    ) -> Result<Vec<ResourceResult>, AgentError> {
        for c in &commands {
            if c.verb != ResourceVerb::Refresh && !valid_resource_name(&c.resource) {
                return Err(AgentError::new(
                    ErrorCode::BadRequest,
                    format!("invalid resource name {:?}", c.resource),
                ));
            }
        }
        if !self.online() {
            return Err(offline());
        }
        let mut waits = Vec::new();
        for c in commands {
            let (id, rx) = self.enqueue(c.verb.as_str(), c.resource.clone(), None);
            waits.push((id, c, rx));
        }
        let mut results = Vec::new();
        for (id, c, rx) in waits {
            let r = tokio::time::timeout(COMMAND_TIMEOUT, rx).await;
            let result = match r {
                Ok(Ok(w)) => ResourceResult {
                    verb: c.verb,
                    resource: c.resource,
                    ok: w.ok,
                    state: w.state,
                    message: w.message,
                },
                _ => {
                    let mut st = self.state.lock().unwrap();
                    st.waiting.remove(&id);
                    st.queue.retain(|(qid, _)| *qid != id);
                    ResourceResult {
                        verb: c.verb,
                        resource: c.resource,
                        ok: false,
                        state: "unknown".into(),
                        message: Some("the bridge did not answer in time".into()),
                    }
                }
            };
            results.push(result);
        }
        Ok(results)
    }

    /// Run one line in the server's console. It shows in the console first, after `> `.
    pub async fn command(&self, line: &str) -> Result<(), AgentError> {
        let line = line.trim();
        if line.is_empty() || line.len() > MAX_COMMAND || line.contains(['\n', '\r']) {
            return Err(AgentError::new(
                ErrorCode::BadRequest,
                format!("a command is one line of at most {MAX_COMMAND} characters"),
            ));
        }
        if !self.online() {
            return Err(offline());
        }
        self.push_line(ConsoleLine {
            ts_ms: now_ms(),
            channel: "cmd".into(),
            message: format!("> {line}"),
        });
        let (id, rx) = self.enqueue("exec", String::new(), Some(line.to_string()));
        match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
            Ok(Ok(w)) if w.ok => Ok(()),
            Ok(Ok(w)) => Err(AgentError::new(
                ErrorCode::Internal,
                w.message
                    .unwrap_or_else(|| "the bridge refused the command".into()),
            )),
            _ => {
                let mut st = self.state.lock().unwrap();
                st.waiting.remove(&id);
                st.queue.retain(|(qid, _)| *qid != id);
                Err(AgentError::new(
                    ErrorCode::Internal,
                    "the bridge did not answer in time",
                ))
            }
        }
    }

    /// One poll from the bridge.
    fn sync(&self, body: &Value) -> Vec<WireCommand> {
        let mut st = self.state.lock().unwrap();
        st.last_seen = Some(Instant::now());

        // FiveM's JSON encoder turns an empty table into `{}`, so accept any shape.
        let from_bridge = !self
            .process_output
            .load(std::sync::atomic::Ordering::Relaxed);
        if from_bridge && let Some(lines) = body.get("lines").and_then(Value::as_array) {
            for l in lines {
                let channel = l.get("c").and_then(Value::as_str).unwrap_or("").to_string();
                let text = l.get("m").and_then(Value::as_str).unwrap_or("");
                for part in text.split('\n') {
                    let part = part.trim_end_matches('\r');
                    if part.trim().is_empty() {
                        continue;
                    }
                    let line = ConsoleLine {
                        ts_ms: now_ms(),
                        channel: channel.clone(),
                        message: part.to_string(),
                    };
                    self.perf.note_line(line.ts_ms, &line.message);
                    Self::keep(&mut st, &self.console, line);
                }
            }
        }
        if let Some(t) = body.get("tick") {
            let num = |k: &str| t.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            self.perf
                .add_ticks(num("s"), num("n").max(0.0) as u64, num("m"));
        }
        // Sent when it changes, and now and then (an empty table may come as `{}`).
        if let Some(list) = body.get("resources") {
            let mut resources: Vec<ResourceInfo> = list
                .as_array()
                .map(|a| a.iter().filter_map(parse_resource).collect())
                .unwrap_or_default();
            resources.sort_by_key(|r| r.name.to_lowercase());
            st.resources = Some(resources);
        }
        if let Some(results) = body.get("results").and_then(Value::as_array) {
            for r in results {
                if let Ok(w) = serde_json::from_value::<WireResult>(r.clone())
                    && let Some(p) = st.waiting.remove(&w.id)
                {
                    let _ = p.reply.send(w);
                }
            }
        }
        st.queue.drain(..).map(|(_, c)| c).collect()
    }
}

fn offline() -> AgentError {
    AgentError::new(
        ErrorCode::BridgeOffline,
        "the paddock-bridge resource of this server is not connected: is the server \
         running, and is `ensure paddock-bridge` in its server.cfg? (see `paddock-agent install-bridge`)",
    )
}

fn parse_resource(v: &Value) -> Option<ResourceInfo> {
    let text = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Some(ResourceInfo {
        name: text("n")?,
        state: text("s").unwrap_or_else(|| "unknown".into()),
        path: text("p").unwrap_or_default().replace('\\', "/"),
        version: text("v"),
        description: text("d"),
        author: None,
        dependencies: Vec::new(),
    })
}

/// The bridges of all servers, found by token.
pub struct Bridges {
    by_server: HashMap<String, Arc<Bridge>>,
}

impl Bridges {
    pub fn new(tokens: &HashMap<String, String>) -> Arc<Self> {
        Arc::new(Self {
            by_server: tokens
                .iter()
                .map(|(id, t)| (id.clone(), Bridge::new(t.clone())))
                .collect(),
        })
    }

    pub fn get(&self, server: &str) -> Option<&Arc<Bridge>> {
        self.by_server.get(server)
    }

    pub fn all(&self) -> HashMap<String, Arc<Bridge>> {
        self.by_server.clone()
    }

    fn by_token(&self, header: &str) -> Option<&Arc<Bridge>> {
        // Compare with every token (constant time each), whatever matches first.
        let mut found = None;
        for b in self.by_server.values() {
            let expected = format!("Bearer {}", b.token);
            if paddock_core::pair::ct_eq(header.as_bytes(), expected.as_bytes()) {
                found = Some(b);
            }
        }
        found
    }
}

async fn sync_handler(
    State(bridges): State<Arc<Bridges>>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let got = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some(bridge) = bridges.by_token(got) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "bad token" })),
        );
    };
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "bad json" })),
        );
    };
    let commands = bridge.sync(&value);
    (
        StatusCode::OK,
        Json(serde_json::json!({ "commands": commands })),
    )
}

/// Serve the bridge endpoint. Refuses non-loopback addresses.
pub async fn serve(bridges: Arc<Bridges>, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    let addr = listener.local_addr()?;
    if !addr.ip().is_loopback() {
        anyhow::bail!("the bridge listener must be on 127.0.0.1, not {addr}");
    }
    let app = Router::new()
        .route("/bridge/sync", post(sync_handler))
        .with_state(bridges);
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("server.cfg")).unwrap()
    }

    #[test]
    fn startup_lines_follow_exec_and_know_the_block() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::create_dir_all(d.join("cfg")).unwrap();
        std::fs::write(
            d.join("server.cfg"),
            "# ensure commented\nensure oxmysql\nexec cfg/resources.cfg\nexec ../outside.cfg\nstop chat\n",
        )
        .unwrap();
        std::fs::write(
            d.join("cfg/resources.cfg"),
            "ensure [qb]\r\nstart \"hello\"\r\nexec cfg/resources.cfg\r\n",
        )
        .unwrap();
        write_cfg_block(d).unwrap();
        let got: Vec<_> = startup_entries(d)
            .unwrap()
            .into_iter()
            .map(|e| (e.target, e.verb, e.file, e.line, e.managed))
            .collect();
        let s = |v: &str| v.to_string();
        assert_eq!(
            got,
            vec![
                (s("oxmysql"), s("ensure"), s("server.cfg"), 2, false),
                (s("[qb]"), s("ensure"), s("cfg/resources.cfg"), 1, false),
                (s("hello"), s("start"), s("cfg/resources.cfg"), 2, false),
                (s("chat"), s("stop"), s("server.cfg"), 5, false),
            ]
        );
    }

    #[test]
    fn startup_toggle_only_touches_the_block() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::write(d.join("server.cfg"), "ensure oxmysql\r\n").unwrap();

        set_startup(d, "hello", true).unwrap();
        set_startup(d, "hello", true).unwrap();
        let text = cfg(d);
        assert!(text.starts_with("ensure oxmysql\r\n\r\n"));
        assert_eq!(text.matches("ensure hello").count(), 1);
        let hello = startup_entries(d)
            .unwrap()
            .into_iter()
            .find(|e| e.target == "hello")
            .unwrap();
        assert!(hello.managed);

        assert!(
            !write_cfg_block(d).unwrap(),
            "the block keeps its ensure lines"
        );
        assert!(cfg(d).contains("ensure hello"));

        set_startup(d, "oxmysql", true).unwrap();
        assert_eq!(cfg(d).matches("ensure oxmysql").count(), 1);
        let err = set_startup(d, "oxmysql", false).unwrap_err();
        assert!(format!("{err}").contains("server.cfg line 1"), "{err}");

        set_startup(d, "hello", false).unwrap();
        assert!(!cfg(d).contains("ensure hello"));
        assert!(cfg(d).starts_with("ensure oxmysql\r\n"));
        assert!(set_startup(d, "bad name", true).is_err());
        assert!(set_startup(d, BRIDGE_NAME, false).is_err());
    }

    #[test]
    fn cfg_block_is_added_once_at_the_end_and_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let original = "endpoint_add_tcp \"0.0.0.0:30120\"\r\nensure qb-core\r\nsv_hostname \"x\"";
        std::fs::write(d.join("server.cfg"), original).unwrap();

        assert!(write_cfg_block(d).unwrap());
        let text = cfg(d);
        assert!(text.starts_with(original));
        assert!(text.contains(&format!("\r\n\r\n{CFG_BEGIN}\r\nensure {BRIDGE_NAME}\r\n")));
        assert!(text.ends_with(&format!("{CFG_END}\r\n")));
        assert!(!text.replace("\r\n", "").contains('\n'));
        assert_eq!(
            std::fs::read_to_string(d.join("server.cfg.bak")).unwrap(),
            original
        );
        assert!(cfg_mentions_bridge(d));

        assert!(!write_cfg_block(d).unwrap());
        assert_eq!(cfg(d).matches(CFG_BEGIN).count(), 1);

        assert!(remove_cfg_block(d).unwrap());
        assert_eq!(cfg(d), format!("{original}\r\n"));
        assert!(!remove_cfg_block(d).unwrap());
    }

    #[test]
    fn cfg_block_is_brought_up_to_date_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let text = format!("ensure a\n\n{CFG_BEGIN}\nensure {BRIDGE_NAME}\n{CFG_END}\nensure b\n");
        std::fs::write(d.join("server.cfg"), &text).unwrap();

        assert!(write_cfg_block(d).unwrap());
        let mut want = vec!["ensure a".to_string(), String::new(), CFG_BEGIN.into()];
        want.extend(cfg_lines());
        want.push(CFG_END.into());
        want.push("ensure b".into());
        assert_eq!(cfg(d), want.join("\n") + "\n");
    }

    #[test]
    fn cfg_lines_added_by_hand_are_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let text = format!("ensure a\n{}\n", cfg_lines().join("\n"));
        std::fs::write(d.join("server.cfg"), &text).unwrap();
        assert!(!write_cfg_block(d).unwrap());
        assert_eq!(cfg(d), text);
        assert!(!d.join("server.cfg.bak").exists());
    }

    #[test]
    fn unfinished_cfg_block_is_not_touched() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let text = format!("ensure a\n{CFG_BEGIN}\nensure b\n");
        std::fs::write(d.join("server.cfg"), &text).unwrap();
        assert!(write_cfg_block(d).is_err());
        assert!(remove_cfg_block(d).is_err());
        assert_eq!(cfg(d), text);
    }

    #[test]
    fn missing_cfg_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(write_cfg_block(tmp.path()).is_err());
    }
}

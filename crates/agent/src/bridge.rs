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
    valid_resource_name,
};

use crate::store::AgentError;

/// The bridge counts as connected if it polled this recently.
const ONLINE_WINDOW: Duration = Duration::from_secs(3);
/// How long to wait for one command to finish.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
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

/// Does this server.cfg start the bridge? (read only: paddock never edits it)
pub fn cfg_mentions_bridge(data: &Path) -> bool {
    std::fs::read_to_string(data.join("server.cfg")).is_ok_and(|t| {
        t.lines().any(|l| {
            let l = l.trim();
            !l.starts_with('#') && !l.starts_with("//") && l.contains(BRIDGE_NAME)
        })
    })
}

/// The lines to add to server.cfg.
pub fn server_cfg_lines() -> String {
    let mut out = format!("ensure {BRIDGE_NAME}\n");
    for cmd in ["refresh", "ensure", "restart", "start", "stop"] {
        out.push_str(&format!(
            "add_ace resource.{BRIDGE_NAME} command.{cmd} allow\n"
        ));
    }
    out
}

impl Bridge {
    pub fn new(token: String) -> Arc<Self> {
        let (console, _) = broadcast::channel(4096);
        Arc::new(Self {
            token,
            state: Mutex::new(State_::default()),
            console,
            process_output: Default::default(),
        })
    }

    /// Take the console from FXServer's output (`true`) or from the bridge.
    pub fn set_process_output(&self, on: bool) {
        self.process_output
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Add a console line that did not come through the bridge.
    pub fn push_line(&self, line: ConsoleLine) {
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
            return Err(AgentError::new(
                ErrorCode::BridgeOffline,
                "the paddock-bridge resource of this server is not connected: is the server \
                 running, and is `ensure paddock-bridge` in its server.cfg? (see `paddock-agent install-bridge`)",
            ));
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
                    Self::keep(&mut st, &self.console, line);
                }
            }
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

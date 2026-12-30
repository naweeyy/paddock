//! TLS server: authentication, pairing and request dispatch.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

use paddock_core::pair::{self, PairState};
use paddock_core::proto::{self, ErrorCode, Request, Response, ServerInfo};
use paddock_core::{Filter, PROTOCOL_VERSION, tls};

use crate::bridge::{self, Bridge, Bridges};
use crate::cfgfile;
use crate::config::{AgentConfig, Clients, PairedClient, ServerConfig};
use crate::runtime::{self, Observed, Runtime};
use crate::store::{self, AgentError, Store, Target};

/// Failed pairing attempts before the PIN is replaced.
const MAX_PIN_FAILURES: u32 = 3;

/// Called whenever a new PIN is generated, so the host (console, tray) can show it.
pub type PinListener = Arc<dyn Fn(&str) + Send + Sync>;

struct PinState {
    pin: String,
    failures: u32,
}

struct Shared {
    config: AgentConfig,
    config_dir: PathBuf,
    fingerprint: String,
    store: Store,
    clients: Mutex<Clients>,
    pin: Mutex<PinState>,
    fixed_pin: Option<String>,
    on_pin: PinListener,
    server_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    bridges: Arc<Bridges>,
    runtime: Arc<Runtime>,
    /// Bumped when the paired Mac changes: open connections of the previous one close.
    revoked: tokio::sync::watch::Sender<u64>,
}

impl Shared {
    /// Close the connections of the Mac that was paired until now.
    fn revoke_sessions(&self) {
        self.revoked.send_modify(|n| *n += 1);
    }

    fn rotate_pin(&self) {
        let pin = self.fixed_pin.clone().unwrap_or_else(pair::random_pin);
        {
            let mut st = self.pin.lock().unwrap();
            st.pin = pin.clone();
            st.failures = 0;
        }
        (self.on_pin)(&pin);
    }

    fn server_lock(&self, server: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.server_locks
            .lock()
            .unwrap()
            .entry(server.to_string())
            .or_default()
            .clone()
    }

    /// The server a request names.
    fn target(&self, server: &str) -> Result<(Target, Arc<Bridge>), AgentError> {
        let (Some(cfg), Some(bridge)) = (self.config.server(server), self.bridges.get(server))
        else {
            return Err(AgentError::new(
                ErrorCode::UnknownServer,
                format!("no server {server:?} on this PC (see `paddock-agent servers`)"),
            ));
        };
        Ok((Target::new(&cfg.id, &cfg.data), bridge.clone()))
    }

    fn observe(&self, s: &ServerConfig) -> Observed {
        let online = self.bridges.get(&s.id).is_some_and(|b| b.online());
        self.runtime
            .observe(s, online, bridge::cfg_mentions_bridge(&s.data))
    }

    /// Blocking: lists the PC's processes.
    fn server_info(&self, s: &ServerConfig) -> ServerInfo {
        let t = Target::new(&s.id, &s.data);
        let problem = if !s.data.join("server.cfg").is_file() {
            Some(format!("no server.cfg in {}", s.data.display()))
        } else {
            None
        };
        let o = self.observe(s);
        ServerInfo {
            id: s.id.clone(),
            name: s.name.clone(),
            data_dir: t.root.display().to_string(),
            data_len: t.root_len,
            bridge: self.bridges.get(&s.id).is_some_and(|b| b.online()),
            bridge_in_cfg: bridge::cfg_mentions_bridge(&s.data),
            problem,
            run: o.run,
            managed: o.managed,
            since: o.since,
            txadmin_port: o.txadmin_port,
            game_ports: runtime::game_ports(&s.data),
            can_start: s.fxserver.as_ref().is_some_and(|p| p.is_file()),
        }
    }

    /// Blocking: lists the PC's processes.
    fn server_infos(&self) -> Vec<ServerInfo> {
        self.config
            .servers
            .iter()
            .map(|s| self.server_info(s))
            .collect()
    }

    fn server_config(&self, server: &str) -> Result<(ServerConfig, Arc<Bridge>), AgentError> {
        let (Some(cfg), Some(bridge)) = (self.config.server(server), self.bridges.get(server))
        else {
            return Err(AgentError::new(
                ErrorCode::UnknownServer,
                format!("no server {server:?} on this PC (see `paddock-agent servers`)"),
            ));
        };
        Ok((cfg.clone(), bridge.clone()))
    }

    async fn start_server(self: &Arc<Self>, server: &str) -> Result<(), AgentError> {
        let (cfg, bridge) = self.server_config(server)?;
        let sh = self.clone();
        let id = cfg.id.clone();
        let others = blocking(move || {
            Ok(sh
                .config
                .servers
                .iter()
                .filter(|o| o.id != id)
                .map(|o| (o.clone(), sh.observe(o)))
                .collect::<Vec<_>>())
        })
        .await?;
        self.runtime.start(&cfg, bridge, &others).await
    }

    async fn stop_server(self: &Arc<Self>, server: &str) -> Result<(), AgentError> {
        let (cfg, bridge) = self.server_config(server)?;
        self.runtime
            .stop(&cfg, &bridge, &self.config.stop_message)
            .await
    }

    async fn info_of(self: &Arc<Self>, server: &str) -> Result<Response, AgentError> {
        let (cfg, _) = self.server_config(server)?;
        let sh = self.clone();
        let server = blocking(move || Ok(sh.server_info(&cfg))).await?;
        Ok(Response::Server { server })
    }
}

/// The running agent, for the PC's own interface (the notification-area icon).
#[derive(Clone)]
pub struct AgentHandle(Arc<Shared>);

impl AgentHandle {
    /// The configured servers and whether they run.
    pub async fn servers(&self) -> Vec<ServerInfo> {
        let sh = self.0.clone();
        blocking(move || Ok(sh.server_infos()))
            .await
            .unwrap_or_default()
    }

    /// Name of the paired Mac.
    pub fn paired(&self) -> Option<String> {
        self.0.clients.lock().unwrap().paired().map(str::to_string)
    }

    /// The pairing PIN, while no Mac is paired.
    pub fn pin(&self) -> Option<String> {
        if self.paired().is_some() {
            return None;
        }
        let pin = self.0.pin.lock().unwrap().pin.clone();
        (!pin.is_empty()).then_some(pin)
    }

    pub async fn start_server(&self, server: &str) -> Result<(), AgentError> {
        self.0.start_server(server).await
    }

    pub async fn stop_server(&self, server: &str) -> Result<(), AgentError> {
        self.0.stop_server(server).await
    }
}

/// Options for starting an agent.
pub struct AgentOptions {
    pub config: AgentConfig,
    pub config_dir: PathBuf,
    /// Use this PIN instead of random ones (tests only).
    pub fixed_pin: Option<String>,
    pub on_pin: PinListener,
}

/// A bound, ready-to-run agent.
pub struct Agent {
    shared: Arc<Shared>,
    bridge_listener: TcpListener,
    bridge_tokens: HashMap<String, String>,
    listener: TcpListener,
    acceptor: TlsAcceptor,
}

impl Agent {
    pub async fn bind(opts: AgentOptions) -> anyhow::Result<Self> {
        let identity = tls::load_or_create_identity(&opts.config_dir)?;
        let acceptor = TlsAcceptor::from(tls::server_config(&identity)?);
        let store = Store::open(&opts.config.data_dir, opts.config.keep_versions)?;
        let clients = Clients::load(&opts.config_dir)?;
        let listener = TcpListener::bind(opts.config.listen)
            .await
            .with_context(|| format!("cannot listen on {}", opts.config.listen))?;
        let ids: Vec<String> = opts.config.servers.iter().map(|s| s.id.clone()).collect();
        let bridge_tokens = bridge::load_or_create_tokens(&opts.config_dir, &ids)?;
        let bridge_listener = TcpListener::bind(opts.config.bridge_listen)
            .await
            .with_context(|| format!("cannot listen on {} (bridge)", opts.config.bridge_listen))?;
        if !bridge_listener.local_addr()?.ip().is_loopback() {
            anyhow::bail!("bridge_listen must be a 127.0.0.1 address");
        }
        for s in &opts.config.servers {
            store::clean_staging(&s.data);
            if !s.data.join("resources").is_dir() {
                continue;
            }
            if let Err(e) =
                bridge::install(&s.data, opts.config.bridge_listen, &bridge_tokens[&s.id])
            {
                warn!(server = %s.id, "cannot install paddock-bridge: {e:#}");
            }
            match bridge::write_cfg_block(&s.data) {
                Ok(true) => info!(server = %s.id, "paddock block added to server.cfg"),
                Ok(false) => {}
                Err(e) => warn!(server = %s.id, "cannot update server.cfg: {e:#}"),
            }
        }
        let bridges = Bridges::new(&bridge_tokens);
        let runtime = Runtime::new(&opts.config.data_dir);
        runtime.adopt(&opts.config.servers, &bridges.all());
        let shared = Arc::new(Shared {
            bridges,
            runtime,
            config: opts.config,
            config_dir: opts.config_dir,
            fingerprint: identity.fingerprint(),
            store,
            clients: Mutex::new(clients),
            revoked: tokio::sync::watch::channel(0).0,
            pin: Mutex::new(PinState {
                pin: String::new(),
                failures: 0,
            }),
            fixed_pin: opts.fixed_pin,
            on_pin: opts.on_pin,
            server_locks: Mutex::new(HashMap::new()),
        });
        Ok(Self {
            shared,
            bridge_listener,
            bridge_tokens,
            listener,
            acceptor,
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Address the paddock-bridge resource must poll.
    pub fn bridge_addr(&self) -> std::io::Result<SocketAddr> {
        self.bridge_listener.local_addr()
    }

    /// Token a server's paddock-bridge resource must present.
    pub fn bridge_token(&self, server: &str) -> Option<&str> {
        self.bridge_tokens.get(server).map(String::as_str)
    }

    pub fn fingerprint(&self) -> &str {
        &self.shared.fingerprint
    }

    /// The configured servers, as clients see them.
    pub fn servers(&self) -> Vec<ServerInfo> {
        self.shared.server_infos()
    }

    /// Start a server, as `ServerStart` does (for the agent's own commands).
    pub async fn start_server(&self, server: &str) -> Result<(), AgentError> {
        self.shared.start_server(server).await
    }

    /// A handle that stays usable while `run` owns the agent.
    pub fn handle(&self) -> AgentHandle {
        AgentHandle(self.shared.clone())
    }

    /// Accept connections forever.
    pub async fn run(self) -> anyhow::Result<()> {
        self.shared.rotate_pin();
        // `paddock-agent unpair` runs in another process: notice it, and show a PIN
        // once no Mac is paired any more.
        let shared = self.shared.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let Ok(on_disk) = Clients::load(&shared.config_dir) else {
                    continue;
                };
                let was_paired = {
                    let mut mem = shared.clients.lock().unwrap();
                    let was = mem.paired().is_some();
                    if mem.clients.len() == on_disk.clients.len()
                        && mem
                            .clients
                            .iter()
                            .zip(&on_disk.clients)
                            .all(|(a, b)| a.token_hash == b.token_hash)
                    {
                        continue;
                    }
                    *mem = on_disk;
                    was && mem.paired().is_none()
                };
                shared.revoke_sessions();
                if was_paired {
                    info!("the Mac was unpaired");
                    shared.rotate_pin();
                }
            }
        });
        crate::perf::start(
            self.shared.config.servers.clone(),
            self.shared.runtime.clone(),
            self.shared.bridges.clone(),
        );
        let bridges = self.shared.bridges.clone();
        tokio::spawn(async move {
            if let Err(e) = bridge::serve(bridges, self.bridge_listener).await {
                warn!("bridge listener stopped: {e:#}");
            }
        });
        loop {
            let (tcp, peer) = self.listener.accept().await?;
            let shared = self.shared.clone();
            let acceptor = self.acceptor.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_connection(shared, acceptor, tcp).await {
                    warn!(%peer, "connection ended with an error: {e:#}");
                }
            });
        }
    }
}

#[derive(Default)]
struct Session {
    client: Option<String>,
    pairing: Option<Pairing>,
}

struct Pairing {
    client: String,
    key: [u8; 32],
    pin: String,
}

async fn handle_connection(
    shared: Arc<Shared>,
    acceptor: TlsAcceptor,
    tcp: TcpStream,
) -> anyhow::Result<()> {
    tcp.set_nodelay(true)?;
    let tls = acceptor.accept(tcp).await.context("TLS handshake failed")?;
    let (mut r, mut w) = tokio::io::split(tls);
    let mut session = Session::default();
    let mut revoked = shared.revoked.subscribe();
    loop {
        let frame = tokio::select! {
            f = proto::read_frame::<_, Request>(&mut r) => f?,
            Ok(()) = revoked.changed(), if session.client.is_some() => {
                info!("closing a connection of the unpaired Mac");
                return Ok(());
            }
        };
        let Some((req, data)) = frame else { break };
        if let Request::Console {
            server,
            backlog,
            follow,
        } = &req
            && session.client.is_some()
        {
            let bridge = match shared.target(server) {
                Ok((_, b)) => b,
                Err(e) => {
                    let resp = Response::Error {
                        code: e.code,
                        message: e.message,
                        paths: e.paths,
                    };
                    proto::write_frame(&mut w, &resp, &[]).await?;
                    continue;
                }
            };
            let mut stop = revoked.clone();
            stream_console(&bridge, &mut w, *backlog, *follow, &mut stop).await?;
            if *follow {
                return Ok(());
            }
            continue;
        }
        let was_authenticated = session.client.is_some();
        let result = dispatch(&shared, &mut session, req, data).await;
        if !was_authenticated && session.client.is_some() {
            // Authenticated with the current pairing: earlier changes do not apply.
            revoked.borrow_and_update();
        }
        let (resp, out) = match result {
            Ok(v) => v,
            Err(e) => (
                Response::Error {
                    code: e.code,
                    message: e.message,
                    paths: e.paths,
                },
                Vec::new(),
            ),
        };
        proto::write_frame(&mut w, &resp, &out).await?;
    }
    Ok(())
}

/// Send the console backlog, then new lines while `follow` and the client listens.
async fn stream_console<W: tokio::io::AsyncWrite + Unpin>(
    bridge: &Bridge,
    w: &mut W,
    backlog: usize,
    follow: bool,
    revoked: &mut tokio::sync::watch::Receiver<u64>,
) -> anyhow::Result<()> {
    use tokio::sync::broadcast::error::{RecvError, TryRecvError};
    let (lines, mut rx) = bridge.subscribe(backlog);
    proto::write_frame(w, &Response::Console { lines }, &[]).await?;
    if !follow {
        return Ok(());
    }
    loop {
        let first = tokio::select! {
            r = rx.recv() => match r {
                Ok(l) => Some(l),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => return Ok(()),
            },
            Ok(()) = revoked.changed() => return Ok(()),
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => None,
        };
        let mut lines: Vec<_> = first.into_iter().collect();
        while lines.len() < 500 {
            match rx.try_recv() {
                Ok(l) => lines.push(l),
                Err(TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
        // A failed write means the client went away: end quietly.
        if proto::write_frame(w, &Response::Console { lines }, &[])
            .await
            .is_err()
        {
            return Ok(());
        }
    }
}

fn filter_from(patterns: &[String]) -> Result<Filter, AgentError> {
    Filter::new(patterns).map_err(|e| AgentError::new(ErrorCode::BadRequest, e.to_string()))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, AgentError> + Send + 'static,
) -> Result<T, AgentError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AgentError::new(ErrorCode::Internal, e.to_string()))?
}

fn server_data(shared: &Shared, server: &str) -> Result<std::path::PathBuf, AgentError> {
    shared.target(server)?;
    shared
        .config
        .server(server)
        .map(|c| c.data.clone())
        .ok_or_else(|| AgentError::new(ErrorCode::UnknownServer, format!("no server {server:?}")))
}

/// Each resource with what its manifest on this PC declares.
fn with_manifests(
    data: &std::path::Path,
    mut list: Vec<paddock_core::proto::ResourceInfo>,
) -> Vec<paddock_core::proto::ResourceInfo> {
    for r in &mut list {
        let rel = std::path::Path::new(&r.path);
        if r.path.is_empty()
            || !rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        let m = crate::fxmanifest::read(&data.join(rel));
        r.author = m.author;
        r.dependencies = m.dependencies;
    }
    list
}

async fn dispatch(
    shared: &Arc<Shared>,
    session: &mut Session,
    req: Request,
    data: Vec<u8>,
) -> Result<(Response, Vec<u8>), AgentError> {
    let ok = |r: Response| Ok((r, Vec::new()));

    // Requests allowed before authentication.
    match req {
        Request::Hello {
            protocol,
            client,
            token,
        } => {
            if protocol != PROTOCOL_VERSION {
                return Err(AgentError::new(
                    ErrorCode::BadRequest,
                    format!(
                        "protocol {protocol} not supported (agent speaks {PROTOCOL_VERSION}); update paddock"
                    ),
                ));
            }
            let known = shared
                .clients
                .lock()
                .unwrap()
                .authenticate(&token)
                .map(|c| c.name.clone());
            let Some(name) = known else {
                return Err(AgentError::new(
                    ErrorCode::Unauthorized,
                    "unknown client token; pair again with `paddock pair`",
                ));
            };
            if name != client {
                info!(paired_as = %name, says = %client, "client name differs from pairing");
            }
            session.client = Some(name);
            return ok(Response::HelloOk {
                protocol: PROTOCOL_VERSION,
            });
        }
        Request::PairStart { client, spake } => {
            if let Some(mac) = shared.clients.lock().unwrap().paired() {
                return Err(AgentError::new(
                    ErrorCode::AlreadyPaired,
                    format!(
                        "this PC is already paired with a Mac ({mac}). Unpair it first: Unlink in the paddock app or `paddock unpair` on that Mac, or `paddock-agent unpair` on the PC"
                    ),
                ));
            }
            let pin = shared.pin.lock().unwrap().pin.clone();
            let peer_msg = hex::decode(&spake)
                .map_err(|_| AgentError::new(ErrorCode::BadRequest, "invalid pairing message"))?;
            let (state, msg): (PairState, Vec<u8>) = pair::agent_start(&pin);
            let key = pair::finish(state, &peer_msg)
                .map_err(|e| AgentError::new(ErrorCode::PairingFailed, e.to_string()))?;
            session.pairing = Some(Pairing { client, key, pin });
            return ok(Response::PairStarted {
                spake: hex::encode(msg),
            });
        }
        Request::PairFinish { mac } => {
            let Some(p) = session.pairing.take() else {
                return Err(AgentError::new(
                    ErrorCode::BadRequest,
                    "pairing not started",
                ));
            };
            let expected = pair::client_mac(&p.key, &shared.fingerprint, &p.client);
            let got = hex::decode(&mac).unwrap_or_default();
            let pin_still_valid = shared.pin.lock().unwrap().pin == p.pin;
            if !pin_still_valid || !pair::ct_eq(&expected, &got) {
                let rotate = {
                    let mut st = shared.pin.lock().unwrap();
                    st.failures += 1;
                    st.failures >= MAX_PIN_FAILURES
                };
                warn!(client = %p.client, "pairing attempt with a wrong PIN");
                if rotate {
                    warn!("too many wrong PINs, generating a new one");
                    shared.rotate_pin();
                }
                // Slow down online guessing.
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                return Err(AgentError::new(
                    ErrorCode::PairingFailed,
                    "wrong PIN (or the connection was intercepted)",
                ));
            }
            let token = pair::random_token();
            {
                let mut clients = shared.clients.lock().unwrap();
                // One Mac per PC.
                clients.clients.clear();
                shared.revoke_sessions();
                clients.clients.push(PairedClient {
                    name: p.client.clone(),
                    token_hash: pair::hash_token(&token),
                    paired_at: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                });
                clients.save(&shared.config_dir)?;
            }
            info!(client = %p.client, "client paired");
            // A PIN is good for one pairing only.
            shared.rotate_pin();
            let mac = pair::agent_mac(&p.key, &shared.fingerprint, &token);
            return ok(Response::Paired {
                mac: hex::encode(mac),
                token,
            });
        }
        _ => {}
    }

    let Some(client) = session.client.clone() else {
        return Err(AgentError::new(ErrorCode::Unauthorized, "say hello first"));
    };

    match req {
        Request::Servers => {
            let sh = shared.clone();
            let servers = blocking(move || Ok(sh.server_infos())).await?;
            ok(Response::Servers { servers })
        }
        Request::ServerStart { server } => {
            shared.start_server(&server).await?;
            ok(shared.info_of(&server).await?)
        }
        Request::ServerStop { server } => {
            shared.stop_server(&server).await?;
            ok(shared.info_of(&server).await?)
        }
        Request::ServerRestart { server } => {
            shared.stop_server(&server).await?;
            shared.start_server(&server).await?;
            ok(shared.info_of(&server).await?)
        }
        Request::Scan { server, ignore } => {
            let (t, bridge) = shared.target(&server)?;
            let filter = filter_from(&ignore)?;
            let sh = shared.clone();
            let id = t.id.clone();
            let scan = blocking(move || sh.store.scan(&t, &filter)).await?;
            let live = shared.store.load_state(&id).live;
            let digest = scan.manifest.digest();
            ok(Response::Manifest {
                manifest: scan.manifest,
                digest,
                live,
                bridge: bridge.online(),
            })
        }
        Request::HaveBlobs { hashes } => ok(Response::Blobs {
            have: shared.store.have_blobs(&hashes),
        }),
        Request::PutChunk { hash, offset, size } => {
            let sh = shared.clone();
            let (received, complete) =
                blocking(move || sh.store.put_chunk(&hash, offset, size, &data)).await?;
            ok(Response::ChunkOk { received, complete })
        }
        Request::Commit {
            server,
            ignore,
            expected,
            manifest,
            force,
            git,
        } => {
            let (t, _) = shared.target(&server)?;
            let filter = filter_from(&ignore)?;
            let lock = shared.server_lock(&server);
            let _guard = lock.lock().await;
            let sh = shared.clone();
            let (version, digest) = blocking(move || {
                sh.store
                    .commit(&t, &filter, expected, &manifest, force, &client, git)
            })
            .await?;
            info!(%server, version = %version.id, files = version.files, "deployed");
            ok(Response::Committed { version, digest })
        }
        Request::ReadFile {
            server,
            path,
            offset,
            len,
        } => {
            let (t, _) = shared.target(&server)?;
            let sh = shared.clone();
            let (buf, size, eof) =
                blocking(move || sh.store.read_file(&t, &path, offset, len)).await?;
            Ok((Response::FileData { size, eof }, buf))
        }
        Request::History { server } => {
            let (t, _) = shared.target(&server)?;
            let st = shared.store.load_state(&t.id);
            ok(Response::History {
                live: st.live,
                versions: st.versions,
            })
        }
        Request::Rollback {
            server,
            version,
            ignore,
            expected,
            force,
        } => {
            let (t, _) = shared.target(&server)?;
            let filter = filter_from(&ignore)?;
            let lock = shared.server_lock(&server);
            let _guard = lock.lock().await;
            let sh = shared.clone();
            let (v, digest) = blocking(move || {
                sh.store
                    .rollback(&t, &version, &filter, expected, force, &client)
            })
            .await?;
            info!(%server, version = %v.id, from = ?v.from, "rolled back");
            ok(Response::Committed { version: v, digest })
        }
        Request::Unpair => {
            {
                let mut clients = shared.clients.lock().unwrap();
                clients.clients.clear();
                clients.save(&shared.config_dir)?;
            }
            shared.revoke_sessions();
            info!(client = ?session.client, "the Mac unpaired itself");
            shared.rotate_pin();
            ok(Response::Unpaired)
        }
        Request::Resources {
            server,
            commands,
            settle_ms,
        } => {
            use tokio::sync::broadcast::error::TryRecvError;
            let (_, bridge) = shared.target(&server)?;
            let (_, mut rx) = bridge.subscribe(0);
            let results = bridge.run(commands).await?;
            for r in &results {
                info!(%server, resource = %r.resource, verb = r.verb.as_str(), ok = r.ok, state = %r.state, "resource command");
            }
            tokio::time::sleep(std::time::Duration::from_millis(settle_ms.min(10_000))).await;
            let mut console = Vec::new();
            loop {
                match rx.try_recv() {
                    Ok(l) => console.push(l),
                    Err(TryRecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            ok(Response::Resources { results, console })
        }
        Request::ResourceList { server } => {
            let (_, bridge) = shared.target(&server)?;
            let data = server_data(shared, &server)?;
            let list = match bridge.resources() {
                Some(list) => Some(blocking(move || Ok(with_manifests(&data, list))).await?),
                None => None,
            };
            ok(Response::ResourceList {
                reported: list.is_some(),
                resources: list.unwrap_or_default(),
            })
        }
        Request::CfgRead { server } => {
            let data = server_data(shared, &server)?;
            let dir = cfgfile::history_dir(&shared.config.data_dir, &server);
            let (text, hash, history) = blocking(move || {
                let (text, hash) = cfgfile::read(&data)?;
                Ok((text, hash, cfgfile::history(&dir)))
            })
            .await?;
            ok(Response::Cfg {
                text,
                hash,
                history,
            })
        }
        Request::CfgSave {
            server,
            text,
            expected,
        } => {
            let data = server_data(shared, &server)?;
            let dir = cfgfile::history_dir(&shared.config.data_dir, &server);
            let lock = shared.server_lock(&server);
            let _guard = lock.lock().await;
            let (text, hash, history) = blocking(move || {
                let hash = cfgfile::save(&data, &dir, &text, expected)?;
                Ok((text, hash, cfgfile::history(&dir)))
            })
            .await?;
            info!(%server, "server.cfg saved from the Mac");
            ok(Response::Cfg {
                text,
                hash,
                history,
            })
        }
        Request::CfgVersionRead { server, id } => {
            server_data(shared, &server)?;
            let dir = cfgfile::history_dir(&shared.config.data_dir, &server);
            let text = blocking(move || cfgfile::version(&dir, &id)).await?;
            ok(Response::CfgText { text })
        }
        Request::Startup { server } => {
            let data = server_data(shared, &server)?;
            let entries = blocking(move || {
                bridge::startup_entries(&data)
                    .map_err(|e| AgentError::new(ErrorCode::Io, format!("{e:#}")))
            })
            .await?;
            ok(Response::Startup { entries })
        }
        Request::Perf { server } => {
            let (_, bridge) = shared.target(&server)?;
            let (samples, hitches) = bridge.perf.snapshot();
            let (cpus, memory) = blocking(|| Ok(crate::perf::machine())).await?;
            ok(Response::Perf {
                samples,
                hitches,
                cpus,
                memory,
            })
        }
        Request::Diagnose { server } => {
            let (cfg, bridge) = shared.server_config(&server)?;
            let sh = shared.clone();
            let checks = blocking(move || {
                let seen = sh.observe(&cfg);
                Ok(crate::diagnose::run(
                    &cfg,
                    &bridge,
                    &seen,
                    sh.config.bridge_listen,
                ))
            })
            .await?;
            ok(Response::Diagnosis { checks })
        }
        Request::SetStartup {
            server,
            resource,
            on,
        } => {
            let data = server_data(shared, &server)?;
            let lock = shared.server_lock(&server);
            let _guard = lock.lock().await;
            let r = resource.clone();
            let entries = blocking(move || {
                bridge::set_startup(&data, &r, on)
                    .and_then(|()| bridge::startup_entries(&data))
                    .map_err(|e| AgentError::new(ErrorCode::BadRequest, format!("{e:#}")))
            })
            .await?;
            info!(%server, %resource, on, "startup changed in server.cfg");
            ok(Response::Startup { entries })
        }
        Request::Command { server, line } => {
            let (_, bridge) = shared.target(&server)?;
            bridge.command(&line).await?;
            info!(%server, "console command");
            ok(Response::CommandSent)
        }
        Request::Console { .. } => Err(AgentError::new(ErrorCode::Unauthorized, "say hello first")),
        Request::Hello { .. } | Request::PairStart { .. } | Request::PairFinish { .. } => {
            unreachable!()
        }
    }
}

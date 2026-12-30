//! Wire protocol: one request, one response, over a TLS stream.
//!
//! Each frame is `u32 json_len | json | u32 data_len | data` (big-endian lengths).
//! The JSON part carries the message; the data part carries raw file bytes when a
//! message needs them (uploaded chunk, downloaded chunk) and is empty otherwise.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::manifest::{Hash, Manifest};

const MAX_JSON: usize = 256 * 1024 * 1024;
const MAX_DATA: usize = 4 * crate::CHUNK_SIZE;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Authenticate with the token received at pairing.
    Hello {
        protocol: u32,
        client: String,
        token: String,
    },
    /// Pairing, step 1: client's SPAKE2 message (hex).
    PairStart {
        client: String,
        spake: String,
    },
    /// Pairing, step 2: client's key confirmation (hex).
    PairFinish {
        mac: String,
    },
    /// List the FiveM servers configured on the PC.
    Servers,
    /// List the files of a server's data folder.
    Scan {
        server: String,
        ignore: Vec<String>,
    },
    /// Which of these blobs does the agent already have (fully or partly)?
    HaveBlobs {
        hashes: Vec<Hash>,
    },
    /// Upload part of a blob; the bytes travel in the frame's data part.
    PutChunk {
        hash: Hash,
        offset: u64,
        size: u64,
    },
    /// Make the server's data folder match `manifest`.
    Commit {
        server: String,
        ignore: Vec<String>,
        /// Digest of the remote manifest the client planned against.
        expected: Hash,
        manifest: Manifest,
        force: bool,
        /// The Git commit the Mac's folder was at, if it is a Git repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git: Option<GitRef>,
    },
    /// Read part of a file of a server's data folder.
    ReadFile {
        server: String,
        path: String,
        offset: u64,
        len: u64,
    },
    /// List the deployed versions of a server.
    History {
        server: String,
    },
    /// Make an older version live again.
    Rollback {
        server: String,
        version: String,
        ignore: Vec<String>,
        expected: Hash,
        force: bool,
    },
    /// Run resource commands on a server through its bridge. Console lines
    /// printed from the start until `settle_ms` after the last command come back
    /// with the results.
    Resources {
        server: String,
        commands: Vec<ResourceCommand>,
        settle_ms: u64,
    },
    /// The resources of a running server and their state, as its bridge last
    /// reported them.
    ResourceList {
        server: String,
    },
    /// A server's server.cfg, with its hash and the versions kept on the PC.
    CfgRead {
        server: String,
    },
    /// Replace server.cfg, if it is still the version with hash `expected`.
    CfgSave {
        server: String,
        text: String,
        expected: Hash,
    },
    /// One of the kept versions of server.cfg.
    CfgVersionRead {
        server: String,
        id: String,
    },
    /// What server.cfg starts when the server starts.
    Startup {
        server: String,
    },
    /// The last minutes of a server's tick time and process usage, and its hitches.
    Perf {
        server: String,
    },
    /// Check what a server needs to work with Paddock.
    Diagnose {
        server: String,
    },
    /// Start a resource with the server or not, through Paddock's block of
    /// server.cfg. Answered with the new [`Response::Startup`].
    SetStartup {
        server: String,
        resource: String,
        on: bool,
    },
    /// Run one line in a server's console, as if typed there. Its output comes
    /// with the console.
    Command {
        server: String,
        line: String,
    },
    /// Stream a server's console: `backlog` recent lines, then (with `follow`) new
    /// lines as they come, until the client disconnects.
    Console {
        server: String,
        backlog: usize,
        follow: bool,
    },
    /// Start a server (FXServer.exe, which starts txAdmin and the server).
    ServerStart {
        server: String,
    },
    /// Stop a server, whoever started it: players are dropped first.
    ServerStop {
        server: String,
    },
    ServerRestart {
        server: String,
    },
    /// Forget this Mac on the PC (the PC then shows a PIN for a new pairing).
    Unpair,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    HelloOk {
        protocol: u32,
    },
    PairStarted {
        spake: String,
    },
    Paired {
        mac: String,
        token: String,
    },
    Servers {
        servers: Vec<ServerInfo>,
    },
    /// A server after it was started or stopped.
    Server {
        server: ServerInfo,
    },
    Manifest {
        manifest: Manifest,
        digest: Hash,
        live: Option<VersionInfo>,
        /// Whether the server's paddock-bridge resource is connected.
        bridge: bool,
    },
    /// Bytes already stored per blob (equal to its size when complete).
    Blobs {
        have: BTreeMap<Hash, u64>,
    },
    ChunkOk {
        received: u64,
        complete: bool,
    },
    Committed {
        version: VersionInfo,
        digest: Hash,
    },
    /// File bytes in the data part.
    FileData {
        size: u64,
        eof: bool,
    },
    History {
        live: Option<VersionInfo>,
        versions: Vec<VersionInfo>,
    },
    Resources {
        results: Vec<ResourceResult>,
        console: Vec<ConsoleLine>,
    },
    ResourceList {
        /// `false` when the bridge is offline or too old to report its resources.
        reported: bool,
        resources: Vec<ResourceInfo>,
    },
    CommandSent,
    Cfg {
        text: String,
        hash: Hash,
        history: Vec<CfgVersion>,
    },
    CfgText {
        text: String,
    },
    Startup {
        entries: Vec<StartupEntry>,
    },
    Perf {
        samples: Vec<PerfSample>,
        hitches: Vec<Hitch>,
        /// Logical processors of the PC.
        cpus: u32,
        /// Memory of the PC, in bytes.
        memory: u64,
    },
    Diagnosis {
        checks: Vec<Check>,
    },
    /// Console lines; in follow mode the agent sends one of these per batch, and an
    /// empty one now and then as a heartbeat.
    Console {
        lines: Vec<ConsoleLine>,
    },
    Error {
        code: ErrorCode,
        message: String,
        #[serde(default)]
        paths: Vec<String>,
    },
    Unpaired,
}

/// A FiveM server configured on the PC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Short id used by projects, e.g. `sandbox`.
    pub id: String,
    /// Display name (txAdmin's server name, or the folder name).
    pub name: String,
    /// The server data folder (server.cfg, resources), for display.
    pub data_dir: String,
    /// Length of `data_dir` in UTF-16 units, to check MAX_PATH on the client.
    pub data_len: usize,
    /// Whether the server's paddock-bridge resource is connected.
    pub bridge: bool,
    /// Whether server.cfg mentions paddock-bridge (read only, never changed).
    pub bridge_in_cfg: bool,
    /// Something wrong with the configuration (missing folder…), in English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    pub run: RunState,
    /// Started by paddock (its console then comes from FXServer's output).
    pub managed: bool,
    /// When paddock started it (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// txAdmin's web port, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txadmin_port: Option<u16>,
    /// Game ports from server.cfg (`endpoint_add_tcp/udp`), 30120 by default.
    pub game_ports: Vec<u16>,
    /// paddock knows how to start it (FXServer.exe is configured and exists).
    pub can_start: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    #[default]
    Stopped,
    /// Started by paddock, not connected yet.
    Starting,
    Running,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    PairingFailed,
    BadRequest,
    InvalidPath,
    NotFound,
    /// The destination changed between the client's scan and its commit.
    RemoteChanged,
    /// Files are locked by another process (FXServer) and could not be replaced.
    Locked,
    MissingBlob,
    /// The paddock-bridge resource is not connected to the agent.
    BridgeOffline,
    /// The PC is already paired with a Mac: unpair it first.
    AlreadyPaired,
    /// No server with this id on the PC.
    UnknownServer,
    /// A file on the PC is kept open by a program and cannot be read.
    Unreadable,
    AlreadyRunning,
    /// Another running server uses a port this one needs.
    PortInUse,
    /// The server cannot be started (FXServer.exe missing, spawn failed…).
    CannotStart,
    Io,
    Internal,
}

/// What to do with a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceVerb {
    /// Rescan the resources folder (needed before starting a new resource).
    Refresh,
    /// Start if stopped, restart if started.
    Ensure,
    Restart,
    Start,
    Stop,
}

impl ResourceVerb {
    pub fn as_str(self) -> &'static str {
        match self {
            ResourceVerb::Refresh => "refresh",
            ResourceVerb::Ensure => "ensure",
            ResourceVerb::Restart => "restart",
            ResourceVerb::Start => "start",
            ResourceVerb::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceCommand {
    pub verb: ResourceVerb,
    /// Empty for `refresh`.
    #[serde(default)]
    pub resource: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceResult {
    pub verb: ResourceVerb,
    pub resource: String,
    pub ok: bool,
    /// FiveM resource state after the command: started, stopped, missing…
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A resource FXServer knows, as the bridge sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceInfo {
    pub name: String,
    /// started, stopped, starting, stopping, uninitialized…
    pub state: String,
    /// Folder relative to the server's data folder, `/`-separated
    /// (e.g. `resources/[qb]/qb-core`).
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// As its manifest declares them, requirements such as `/server:5181` included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
}

/// A previous version of server.cfg, kept on the PC when the app saved a new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgVersion {
    pub id: String,
    /// When it was replaced, in Unix milliseconds.
    pub saved_ms: u64,
    pub size: u64,
}

/// One second of a server's activity. Missing values were not measurable then.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerfSample {
    /// Unix milliseconds at the end of the second.
    pub ts_ms: u64,
    /// Average and longest time between two ticks of the server's scripts, as
    /// measured by paddock-bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_avg_ms: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_max_ms: Option<f32>,
    /// CPU used by the server's FXServer processes (txAdmin included), in percent
    /// of the whole PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f32>,
    /// Their resident memory, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u64>,
}

/// A "thread hitch warning" printed by FXServer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hitch {
    pub ts_ms: u64,
    /// `server`, `network`, `sync`…
    pub thread: String,
    pub ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

/// One diagnostic check, in English; `id` lets the app word it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub status: CheckStatus,
    /// What was found: a path, a port, a process…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A line of server.cfg, or of a file it runs with `exec`, that starts or stops
/// resources when the server starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupEntry {
    /// A resource, or a category such as `[qb]`.
    pub target: String,
    /// ensure, start or stop.
    pub verb: String,
    /// Relative to the server's data folder, `/`-separated.
    pub file: String,
    pub line: u32,
    /// In Paddock's block of server.cfg, so Paddock can take it out.
    pub managed: bool,
}

/// One line of the server console.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLine {
    /// Unix milliseconds, as received by the agent.
    pub ts_ms: u64,
    /// FiveM channel, e.g. `script:my-resource` or `citizen-server-impl`.
    pub channel: String,
    /// Text, possibly with FiveM color codes (`^1` … `^9`).
    pub message: String,
}

/// Is this a valid FiveM resource name? (also keeps commands injection-free)
pub fn valid_resource_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// A deployed version of a destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub id: String,
    /// Unix seconds.
    pub created: u64,
    /// "push", "rollback" or "initial" (content that was there before paddock).
    pub kind: String,
    pub client: String,
    pub files: usize,
    pub bytes: u64,
    pub digest: Hash,
    /// For a rollback: the version it restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The Git commit this content came from (for a rollback: the restored one's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitRef>,
}

/// Where deployed content came from in the Mac's Git repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRef {
    /// Full commit id.
    pub commit: String,
    /// Branch, `None` for a detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// First line of the commit message.
    pub subject: String,
    /// The folder had changes not committed yet: the content is the commit plus those.
    pub dirty: bool,
}

/// Error returned by the agent, surfaced to the client as a typed error.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct RemoteError {
    pub code: ErrorCode,
    pub message: String,
    pub paths: Vec<String>,
}

impl Response {
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Response::Error {
            code,
            message: message.into(),
            paths: Vec::new(),
        }
    }
}

pub async fn write_frame<W, T>(w: &mut W, msg: &T, data: &[u8]) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let json = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    w.write_u32(json.len() as u32).await?;
    w.write_all(&json).await?;
    w.write_u32(data.len() as u32).await?;
    w.write_all(data).await?;
    w.flush().await
}

/// Read one frame. Returns `Ok(None)` on a clean end of stream before a frame starts.
pub async fn read_frame<R, T>(r: &mut R) -> std::io::Result<Option<(T, Vec<u8>)>>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let json_len = match r.read_u32().await {
        Ok(n) => n as usize,
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    };
    if json_len > MAX_JSON {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut json = vec![0u8; json_len];
    r.read_exact(&mut json).await?;
    let data_len = r.read_u32().await? as usize;
    if data_len > MAX_DATA {
        return Err(std::io::Error::other("frame data too large"));
    }
    let mut data = vec![0u8; data_len];
    r.read_exact(&mut data).await?;
    let msg = serde_json::from_slice(&json)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(Some((msg, data)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        let req = Request::PutChunk {
            hash: Hash::of(b"x"),
            offset: 3,
            size: 10,
        };
        write_frame(&mut a, &req, b"hello").await.unwrap();
        drop(a);
        let (got, data): (Request, _) = read_frame(&mut b).await.unwrap().unwrap();
        assert!(matches!(got, Request::PutChunk { offset: 3, .. }));
        assert_eq!(data, b"hello");
        assert!(read_frame::<_, Request>(&mut b).await.unwrap().is_none());
    }
}

//! Agent configuration (`agent.toml`) and paired clients (`clients.json`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use paddock_core::paths::{server_id_from, valid_server_id};

pub const CONFIG_FILE: &str = "agent.toml";
const CLIENTS_FILE: &str = "clients.json";

/// Where FiveM servers live when nothing else is configured.
#[cfg(windows)]
pub const DEFAULT_SERVERS_DIR: &str = r"C:\FiveM-Servers";
#[cfg(not(windows))]
pub const DEFAULT_SERVERS_DIR: &str = "/opt/fivem-servers";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub listen: SocketAddr,
    /// Uploads, version history and replaced files.
    pub data_dir: PathBuf,
    /// How many previous versions to keep per server.
    #[serde(default = "default_keep")]
    pub keep_versions: usize,
    /// Advertise the agent on the local network (mDNS).
    #[serde(default = "default_true")]
    pub mdns: bool,
    /// Local address the paddock-bridge resources poll. Must stay on 127.0.0.1.
    #[serde(default = "default_bridge_listen")]
    pub bridge_listen: SocketAddr,
    /// Folder holding one sub-folder per server (`paddock-agent detect` looks there).
    #[serde(default = "default_servers_dir")]
    pub servers_dir: PathBuf,
    /// What players see when paddock stops their server.
    #[serde(default = "default_stop_message")]
    pub stop_message: String,
    /// The FiveM servers paddock deploys to.
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
}

/// One FiveM server: where its files are and how it is started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Short id that projects on the Mac refer to.
    pub id: String,
    pub name: String,
    /// Server data folder: server.cfg and resources/. What a project mirrors.
    pub data: PathBuf,
    /// FXServer.exe of this server (it starts txAdmin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fxserver: Option<PathBuf>,
    /// txAdmin's data folder (txData).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txdata: Option<PathBuf>,
    /// txAdmin profile inside txData.
    #[serde(default = "default_profile")]
    pub profile: String,
    /// txAdmin web port; empty: txAdmin's own setting (40120 by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txadmin_port: Option<u16>,
}

fn default_stop_message() -> String {
    "Le serveur redémarre, reviens dans un instant.".into()
}

fn default_profile() -> String {
    "default".into()
}

fn default_servers_dir() -> PathBuf {
    PathBuf::from(DEFAULT_SERVERS_DIR)
}

fn default_bridge_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], paddock_core::DEFAULT_BRIDGE_PORT))
}

fn default_keep() -> usize {
    10
}

fn default_true() -> bool {
    true
}

/// Default data directory: `%LOCALAPPDATA%\paddock-agent` on Windows (it can grow,
/// so not the roaming profile), `<PADDOCK_AGENT_HOME>/data` when that is set.
pub fn default_data_dir(config_dir: &Path) -> PathBuf {
    if std::env::var_os("PADDOCK_AGENT_HOME").is_some_and(|p| !p.is_empty()) {
        return config_dir.join("data");
    }
    dirs::data_local_dir()
        .map(|d| d.join("paddock-agent"))
        .unwrap_or_else(|| config_dir.join("data"))
}

impl AgentConfig {
    /// A configuration with defaults and no server.
    pub fn new(config_dir: &Path, servers_dir: PathBuf, port: u16) -> anyhow::Result<Self> {
        Ok(Self {
            listen: SocketAddr::from(([0, 0, 0, 0], port)),
            data_dir: default_data_dir(config_dir),
            keep_versions: default_keep(),
            mdns: true,
            bridge_listen: default_bridge_listen(),
            servers_dir: std::path::absolute(servers_dir)?,
            stop_message: default_stop_message(),
            servers: Vec::new(),
        })
    }

    pub fn load(config_dir: &Path) -> anyhow::Result<Self> {
        let path = config_dir.join(CONFIG_FILE);
        let text = std::fs::read_to_string(&path).with_context(|| {
            format!(
                "cannot read {} (run `paddock-agent init` first)",
                path.display()
            )
        })?;
        let cfg: Self =
            toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))?;
        cfg.validate()
            .with_context(|| format!("invalid {}", path.display()))?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        let mut seen = std::collections::HashSet::new();
        for s in &self.servers {
            if !valid_server_id(&s.id) {
                bail!(
                    "server id {:?}: use lowercase letters, digits, - and _",
                    s.id
                );
            }
            if !seen.insert(&s.id) {
                bail!("two servers have the id {:?}", s.id);
            }
        }
        Ok(())
    }

    pub fn save(&self, config_dir: &Path) -> anyhow::Result<()> {
        self.validate()?;
        let text = toml::to_string_pretty(self)?;
        paddock_core::fsutil::write_atomic(&config_dir.join(CONFIG_FILE), text.as_bytes())?;
        Ok(())
    }

    pub fn server(&self, id: &str) -> Option<&ServerConfig> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// Add the detected servers that are not configured yet (same data folder or
    /// same id). Returns the ones added.
    pub fn add_detected(&mut self, found: Vec<ServerConfig>) -> Vec<ServerConfig> {
        let mut added = Vec::new();
        for mut s in found {
            if self.servers.iter().any(|c| same_path(&c.data, &s.data)) {
                continue;
            }
            let base = s.id.clone();
            let mut n = 2;
            while self.server(&s.id).is_some() {
                s.id = format!("{base}-{n}");
                n += 1;
            }
            self.servers.push(s.clone());
            added.push(s);
        }
        added
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

/// Look for servers in `dir`: either `dir` is a server folder itself, or each of
/// its sub-folders may be one. A folder with a txAdmin `txData` gives one server
/// per txAdmin profile, using the data folder that profile points to. Folders
/// without txAdmin count if they hold a server.cfg.
pub fn detect(dir: &Path) -> Vec<ServerConfig> {
    let own = detect_server(dir);
    if !own.is_empty() {
        return own;
    }
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    dirs.sort();
    for dir in dirs {
        out.extend(detect_server(&dir));
    }
    out
}

fn detect_server(dir: &Path) -> Vec<ServerConfig> {
    let mut out = Vec::new();
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let fxserver = find_fxserver(dir);
    let txdata = dir.join("txData");
    let mut found_profile = false;
    if txdata.is_dir() {
        let mut profiles: Vec<PathBuf> = std::fs::read_dir(&txdata)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("config.json").is_file())
            .collect();
        profiles.sort();
        for prof in profiles {
            let Some(tx) = read_txadmin_profile(&prof.join("config.json")) else {
                continue;
            };
            let Some(data) = tx.data_path else { continue };
            let profile = prof
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(default_profile);
            let mut id = server_id_from(&folder);
            if profile != "default" {
                id = server_id_from(&format!("{folder}-{profile}"));
            }
            out.push(ServerConfig {
                id,
                name: tx.server_name.unwrap_or_else(|| folder.clone()),
                data,
                fxserver: fxserver.clone(),
                txdata: Some(txdata.clone()),
                profile,
                txadmin_port: None,
            });
            found_profile = true;
        }
    }
    if !found_profile {
        for cand in [dir.to_path_buf(), dir.join("server-data"), dir.join("data")] {
            if cand.join("server.cfg").is_file() {
                out.push(ServerConfig {
                    id: server_id_from(&folder),
                    name: folder.clone(),
                    data: cand,
                    fxserver: fxserver.clone(),
                    txdata: None,
                    profile: default_profile(),
                    txadmin_port: None,
                });
                break;
            }
        }
    }
    out
}

fn find_fxserver(dir: &Path) -> Option<PathBuf> {
    [
        dir.join("server").join("FXServer.exe"),
        dir.join("FXServer.exe"),
        dir.join("artifacts").join("FXServer.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// What paddock reads from a txAdmin profile's config.json.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TxAdminProfile {
    pub server_name: Option<String>,
    pub data_path: Option<PathBuf>,
}

/// Read a txAdmin profile (v8 `server.dataPath`, older `fxRunner.serverDataPath`).
pub fn read_txadmin_profile(path: &Path) -> Option<TxAdminProfile> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let s = |ptr: &str| {
        v.pointer(ptr)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_string)
    };
    Some(TxAdminProfile {
        server_name: s("/general/serverName").or_else(|| s("/global/serverName")),
        data_path: s("/server/dataPath")
            .or_else(|| s("/fxRunner/serverDataPath"))
            .map(|p| PathBuf::from(p.trim_end_matches(['/', '\\']))),
    })
}

/// Default configuration directory: `%APPDATA%\paddock-agent` on Windows,
/// `~/Library/Application Support/paddock-agent` on macOS. `PADDOCK_AGENT_HOME`
/// overrides it.
pub fn default_config_dir() -> anyhow::Result<PathBuf> {
    if let Some(p) = std::env::var_os("PADDOCK_AGENT_HOME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    dirs::config_dir()
        .map(|d| d.join("paddock-agent"))
        .context("cannot find the user configuration directory")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedClient {
    /// The Mac's computer name, for logs.
    pub name: String,
    /// blake3 of the client's token; the token itself is never stored.
    pub token_hash: String,
    /// Unix seconds.
    pub paired_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Clients {
    pub clients: Vec<PairedClient>,
}

impl Clients {
    pub fn load(config_dir: &Path) -> anyhow::Result<Self> {
        let path = config_dir.join(CLIENTS_FILE);
        match std::fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice(&b).with_context(|| format!("invalid {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self, config_dir: &Path) -> anyhow::Result<()> {
        let data = serde_json::to_vec_pretty(self)?;
        paddock_core::fsutil::write_private(&config_dir.join(CLIENTS_FILE), &data)?;
        Ok(())
    }

    /// Name of the paired Mac, if any.
    pub fn paired(&self) -> Option<&str> {
        self.clients.first().map(|c| c.name.as_str())
    }

    pub fn authenticate(&self, token: &str) -> Option<&PairedClient> {
        let h = paddock_core::pair::hash_token(token);
        self.clients
            .iter()
            .find(|c| paddock_core::pair::ct_eq(c.token_hash.as_bytes(), h.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_txadmin_servers() {
        let tmp = tempfile::tempdir().unwrap();
        let k = tmp.path().join("Sandbox");
        std::fs::create_dir_all(k.join("server")).unwrap();
        std::fs::write(k.join("server/FXServer.exe"), b"").unwrap();
        let data = k.join("txData/Qbox_A1B2C3.base");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(k.join("txData/default")).unwrap();
        let cfg = serde_json::json!({
            "general": { "serverName": "Sandbox" },
            "server": { "dataPath": format!("{}/", data.display()) },
        });
        std::fs::write(k.join("txData/default/config.json"), cfg.to_string()).unwrap();
        // A folder with a plain server.cfg.
        let other = tmp.path().join("Test Server/server-data");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("server.cfg"), b"").unwrap();
        std::fs::create_dir_all(tmp.path().join("empty")).unwrap();

        let found = detect(tmp.path());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "sandbox");
        assert_eq!(found[0].name, "Sandbox");
        assert_eq!(found[0].data, data);
        assert_eq!(found[0].fxserver, Some(k.join("server/FXServer.exe")));
        assert_eq!(found[0].txdata, Some(k.join("txData")));
        assert_eq!(found[1].id, "test-server");
        assert_eq!(found[1].data, other);

        let mut cfg = AgentConfig::new(tmp.path(), tmp.path().into(), 7420).unwrap();
        assert_eq!(cfg.add_detected(found.clone()).len(), 2);
        assert!(cfg.add_detected(found).is_empty());
        cfg.save(tmp.path()).unwrap();
        let back = AgentConfig::load(tmp.path()).unwrap();
        assert_eq!(back.servers, cfg.servers);

        let own = detect(&k);
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].id, "sandbox");
        assert_eq!(own[0].data, data);
    }
}

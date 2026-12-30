//! A project: a folder with a `.paddock.toml`, and its sync state in `.paddock/`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use paddock_core::filter::IGNORE_FILE;
use paddock_core::{Filter, Manifest};

pub const CONFIG_FILE: &str = ".paddock.toml";
const STATE_DIR: &str = ".paddock";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfig {
    pub remote: RemoteConfig,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub hooks: HooksConfig,
    #[serde(default)]
    pub fivem: FivemConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HooksConfig {
    /// Shell commands run in the project folder before every push (e.g. a build).
    /// The push stops if one fails.
    #[serde(default)]
    pub before_push: Vec<String>,
}

/// What to do with the server after a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartMode {
    /// `ensure`: start the resource if it is stopped, restart it otherwise.
    Ensure,
    /// `restart`: restart only resources that are running.
    Restart,
    /// Leave the server alone.
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FivemConfig {
    #[serde(default = "default_restart")]
    pub restart: RestartMode,
    /// Resources to restart after a push. Empty: the resources whose files changed
    /// (folders containing an fxmanifest.lua).
    #[serde(default)]
    pub resources: Vec<String>,
}

impl Default for FivemConfig {
    fn default() -> Self {
        Self {
            restart: default_restart(),
            resources: Vec::new(),
        }
    }
}

fn default_restart() -> RestartMode {
    RestartMode::Ensure
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteConfig {
    /// Id of the FiveM server on the PC (`paddock server list`). The project is
    /// that server's whole data folder.
    #[serde(default)]
    pub server: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    /// Folder to synchronize, relative to the project (e.g. `dist` after a build).
    #[serde(default = "default_source")]
    pub source: PathBuf,
    /// Extra exclusions, same syntax as `.paddockignore`.
    #[serde(default)]
    pub exclude: Vec<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            source: default_source(),
            exclude: Vec::new(),
        }
    }
}

fn default_source() -> PathBuf {
    PathBuf::from(".")
}

/// What the app lets the user change in `.paddock.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub source: String,
    pub exclude: Vec<String>,
    pub before_push: Vec<String>,
    pub restart: RestartMode,
    pub resources: Vec<String>,
}

/// What the last sync left behind, per server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncRecord {
    /// The content both sides had after the last push or pull.
    pub base: Manifest,
    /// Unix seconds.
    pub synced_at: u64,
    /// Remote version created by the last push, if any.
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default)]
    syncs: BTreeMap<String, SyncRecord>,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub config: ProjectConfig,
}

impl Project {
    /// Find the project containing `start` (walking up to the first `.paddock.toml`).
    pub fn find(start: &Path) -> anyhow::Result<Self> {
        let start = std::path::absolute(start)?;
        let mut dir = start.as_path();
        loop {
            let cfg = dir.join(CONFIG_FILE);
            if cfg.is_file() {
                return Self::load(dir);
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => bail!(
                    "no {CONFIG_FILE} found in {} or its parents; run `paddock init` first",
                    start.display()
                ),
            }
        }
    }

    pub fn load(root: &Path) -> anyhow::Result<Self> {
        let path = root.join(CONFIG_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let config: ProjectConfig =
            toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))?;
        if config.remote.server.is_empty() {
            bail!("remote.server is missing in {}", path.display());
        }
        if !paddock_core::paths::valid_server_id(&config.remote.server) {
            bail!("invalid remote.server in {}", path.display());
        }
        Ok(Self {
            root: root.to_path_buf(),
            config,
        })
    }

    /// Write a new `.paddock.toml` (and a `.paddockignore` if there is none).
    pub fn init(root: &Path, server: &str, source: Option<&Path>) -> anyhow::Result<Self> {
        if !paddock_core::paths::valid_server_id(server) {
            bail!("invalid server id {server:?}");
        }
        let path = root.join(CONFIG_FILE);
        if path.exists() {
            bail!("{} already exists", path.display());
        }
        let source = source.unwrap_or(Path::new("."));
        let text = format!(
            r#"# paddock project configuration
[remote]
# Server on the PC (see `paddock server list`). This folder mirrors its data
# folder; server.cfg, cache/ and db/ always stay on the PC.
server = {server}

[sync]
# Folder to send, relative to this file.
source = {source}
# Extra exclusions (same syntax as .paddockignore).
exclude = []

[hooks]
# Commands run here before each push; the push stops if one fails.
# before_push = ["npm run build"]
before_push = []

[fivem]
# After a push: "ensure" (start or restart), "restart" (only if running) or "none".
restart = "ensure"
# Resources to restart; empty = those whose files changed.
resources = []
"#,
            server = toml_str(server),
            source = toml_str(&source.to_string_lossy()),
        );
        std::fs::write(&path, text)?;
        let ignore = root.join(IGNORE_FILE);
        if !ignore.exists() {
            std::fs::write(
                &ignore,
                "# Files paddock never sends (gitignore syntax).\n\
                 # Always excluded: .git/, .paddock/, .DS_Store, ._*, Thumbs.db,\n\
                 # and the PC's own files: /server.cfg, /cache/, resources/[paddock]/\n\
                 node_modules/\n\
                 *.log\n",
            )?;
        }
        Self::load(root)
    }

    pub fn settings(&self) -> Settings {
        Settings {
            source: self.config.sync.source.to_string_lossy().into_owned(),
            exclude: self.config.sync.exclude.clone(),
            before_push: self.config.hooks.before_push.clone(),
            restart: self.config.fivem.restart,
            resources: self.config.fivem.resources.clone(),
        }
    }

    /// Write `s` into `.paddock.toml`, keeping its comments, once checked.
    pub fn save_settings(&mut self, s: &Settings) -> anyhow::Result<()> {
        let source = Path::new(s.source.trim());
        if source.as_os_str().is_empty()
            || source.components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            })
        {
            bail!(
                "the folder to send must be inside the project: {:?}",
                s.source
            );
        }
        if !self.root.join(source).is_dir() {
            bail!("{} is not a folder of the project", source.display());
        }
        if let Some(bad) = s
            .resources
            .iter()
            .find(|r| !paddock_core::proto::valid_resource_name(r))
        {
            bail!("invalid resource name {bad:?}");
        }
        let path = self.root.join(CONFIG_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .with_context(|| format!("invalid {}", path.display()))?;
        for table in ["sync", "hooks", "fivem"] {
            if !doc.contains_table(table) {
                doc[table] = toml_edit::table();
            }
        }
        let list = |v: &[String]| {
            toml_edit::value(
                v.iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<toml_edit::Array>(),
            )
        };
        doc["sync"]["source"] = toml_edit::value(source.to_string_lossy().as_ref());
        doc["sync"]["exclude"] = list(&s.exclude);
        doc["hooks"]["before_push"] = list(&s.before_push);
        doc["fivem"]["restart"] = toml_edit::value(match s.restart {
            RestartMode::Ensure => "ensure",
            RestartMode::Restart => "restart",
            RestartMode::None => "none",
        });
        doc["fivem"]["resources"] = list(&s.resources);
        let new_text = doc.to_string();
        let config: ProjectConfig = toml::from_str(&new_text)?;
        let candidate = Self {
            root: self.root.clone(),
            config,
        };
        candidate.filter()?;
        paddock_core::fsutil::write_atomic(&path, new_text.as_bytes())
            .with_context(|| format!("cannot write {}", path.display()))?;
        *self = candidate;
        Ok(())
    }

    pub fn source_dir(&self) -> PathBuf {
        self.root.join(&self.config.sync.source)
    }

    fn state_dir(&self) -> anyhow::Result<PathBuf> {
        let dir = self.root.join(STATE_DIR);
        std::fs::create_dir_all(&dir)?;
        // Keep the state out of the user's Git repository without touching .gitignore.
        let gi = dir.join(".gitignore");
        if !gi.exists() {
            std::fs::write(gi, "*\n")?;
        }
        Ok(dir)
    }

    pub fn cache_path(&self) -> anyhow::Result<PathBuf> {
        Ok(self.state_dir()?.join("hashcache.json"))
    }

    pub fn tmp_dir(&self) -> anyhow::Result<PathBuf> {
        let d = self.state_dir()?.join("tmp");
        std::fs::create_dir_all(&d)?;
        Ok(d)
    }

    /// Exclusions: the `.gitignore` at the top of the synced folder, then
    /// `.paddockignore` (whose `!pattern` lines can take a file back), then
    /// `sync.exclude`. Files a server writes while it runs (databases, logs) are
    /// usually in the `.gitignore` already: they then stay on the PC, untouched.
    pub fn filter(&self) -> anyhow::Result<Filter> {
        let read = |path: PathBuf, what: &str| -> anyhow::Result<Vec<String>> {
            match std::fs::read_to_string(&path) {
                Ok(t) => Ok(Filter::parse_ignore_file(&t)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(e) => Err(e).with_context(|| format!("cannot read {what}")),
            }
        };
        let mut patterns = read(self.source_dir().join(".gitignore"), ".gitignore")?;
        patterns.extend(read(self.root.join(IGNORE_FILE), ".paddockignore")?);
        patterns.extend(self.config.sync.exclude.iter().cloned());
        Filter::new(&patterns)
    }

    fn record_key(&self) -> String {
        format!("server|{}", self.config.remote.server)
    }

    fn load_state(&self) -> anyhow::Result<StateFile> {
        let path = self.state_dir()?.join("state.json");
        match std::fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice(&b).with_context(|| format!("invalid {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StateFile::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// The record of the last sync with the configured server.
    pub fn sync_record(&self) -> anyhow::Result<Option<SyncRecord>> {
        Ok(self.load_state()?.syncs.remove(&self.record_key()))
    }

    pub fn save_sync_record(&self, rec: SyncRecord) -> anyhow::Result<()> {
        let mut st = self.load_state()?;
        st.syncs.insert(self.record_key(), rec);
        let data = serde_json::to_vec(&st)?;
        paddock_core::fsutil::write_atomic(&self.state_dir()?.join("state.json"), &data)?;
        Ok(())
    }
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_saved_with_the_comments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dist")).unwrap();
        let mut p = Project::init(dir.path(), "sandbox", None).unwrap();
        let mut s = p.settings();
        assert_eq!(s.restart, RestartMode::Ensure);
        s.source = "dist".into();
        s.exclude = vec!["node_modules/".into(), " ".into()];
        s.before_push = vec!["npm run build".into()];
        s.restart = RestartMode::Restart;
        s.resources = vec!["myjob".into()];
        p.save_settings(&s).unwrap();

        let text = std::fs::read_to_string(dir.path().join(CONFIG_FILE)).unwrap();
        assert!(text.contains("# Folder to send, relative to this file."));
        let back = Project::load(dir.path()).unwrap().settings();
        assert_eq!(back.source, "dist");
        assert_eq!(back.exclude, vec!["node_modules/"]);
        assert_eq!(back.before_push, vec!["npm run build"]);
        assert_eq!(back.restart, RestartMode::Restart);
        assert_eq!(back.resources, vec!["myjob"]);

        for bad in ["../elsewhere", "/tmp", "missing"] {
            let mut b = back.clone();
            b.source = bad.into();
            assert!(p.save_settings(&b).is_err(), "{bad}");
        }
        let mut b = back.clone();
        b.resources = vec!["bad name".into()];
        assert!(p.save_settings(&b).is_err());
        assert_eq!(Project::load(dir.path()).unwrap().settings(), back);
    }
}

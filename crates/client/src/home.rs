//! Per-user client data: the PC this Mac is paired with (one at most).

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

const PAIRING_FILE: &str = "pairing.toml";

/// The paired PC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEntry {
    /// `host:port`.
    pub addr: String,
    /// Pinned certificate fingerprint.
    pub fingerprint: String,
    /// Access token issued at pairing.
    pub token: String,
    /// Unix seconds.
    pub paired_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Pairing {
    pc: Option<AgentEntry>,
}

/// The client's configuration directory (`~/Library/Application Support/paddock`,
/// or `$PADDOCK_HOME`).
#[derive(Debug, Clone)]
pub struct Home {
    dir: PathBuf,
}

impl Home {
    pub fn open() -> anyhow::Result<Self> {
        if let Some(p) = std::env::var_os("PADDOCK_HOME").filter(|p| !p.is_empty()) {
            return Ok(Self::at(PathBuf::from(p)));
        }
        let dir = dirs::config_dir()
            .context("cannot find the user configuration directory")?
            .join("paddock");
        Ok(Self::at(dir))
    }

    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn save(&self, pairing: &Pairing) -> anyhow::Result<()> {
        let text = toml::to_string_pretty(pairing)?;
        paddock_core::fsutil::write_private(&self.dir.join(PAIRING_FILE), text.as_bytes())?;
        Ok(())
    }

    /// The paired PC and how to reach it.
    pub fn paired(&self) -> anyhow::Result<Option<AgentEntry>> {
        let path = self.dir.join(PAIRING_FILE);
        match std::fs::read_to_string(&path) {
            Ok(t) => Ok(toml::from_str::<Pairing>(&t)
                .with_context(|| format!("invalid {}", path.display()))?
                .pc),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// The paired PC, or an error saying how to pair one.
    pub fn pc(&self) -> anyhow::Result<AgentEntry> {
        self.paired()?.context(
            "this Mac is not paired with a PC; run `paddock pair` (or Pair in the app) first",
        )
    }

    /// Record a new pairing; it replaces the previous one.
    pub fn set_paired(&self, entry: AgentEntry) -> anyhow::Result<()> {
        self.save(&Pairing { pc: Some(entry) })
    }

    /// Forget the paired PC on this Mac.
    pub fn clear_paired(&self) -> anyhow::Result<()> {
        self.save(&Pairing::default())
    }
}

/// Name this machine gives itself when pairing.
pub fn client_name() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .map(|h| h.trim_end_matches(".local").to_string())
        .unwrap_or_else(|| "mac".into())
}

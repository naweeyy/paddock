//! Shapes sent to the web view (camelCase JSON).

use serde::Serialize;

use paddock_client::SyncError;
use paddock_core::plan::Change;
use paddock_core::proto::{ConsoleLine, RemoteError, ResourceResult, ServerInfo, VersionInfo};

/// An error the interface can act on: `code` says what happened, `paths` which
/// files are involved (conflicts, bad names).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiError {
    pub code: String,
    pub message: String,
    pub paths: Vec<String>,
}

impl UiError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            paths: Vec::new(),
        }
    }
}

impl From<anyhow::Error> for UiError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(se) = e.downcast_ref::<SyncError>() {
            let (code, paths) = match se {
                SyncError::PushConflict(c) => {
                    ("push_conflict", c.iter().map(|c| c.path.clone()).collect())
                }
                SyncError::PullConflict(c) => {
                    ("pull_conflict", c.iter().map(|c| c.path.clone()).collect())
                }
                SyncError::BadNames(p) => (
                    "bad_names",
                    p.iter()
                        .map(|p| format!("{}: {}", p.path, p.issue))
                        .collect(),
                ),
            };
            return Self {
                code: code.into(),
                message: se.to_string(),
                paths,
            };
        }
        if let Some(re) = e.downcast_ref::<RemoteError>() {
            let code = serde_json::to_value(re.code)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "remote".into());
            let message = if code == "unauthorized" {
                "Délié par le PC : appairer à nouveau.".into()
            } else {
                re.message.clone()
            };
            return Self {
                code,
                message,
                paths: re.paths.clone(),
            };
        }
        let message = format!("{e:#}");
        let code = if message.contains("cannot connect") {
            "unreachable"
        } else if message.contains("not paired") {
            return Self::new(
                "not_paired",
                "Aucun PC appairé.",
            );
        } else {
            "error"
        };
        Self::new(code, message)
    }
}

pub type UiResult<T> = Result<T, UiError>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub path: String,
    pub name: String,
    /// Id of the project's server on the PC.
    pub server: Option<String>,
    /// The automatic deploy task runs.
    pub watching: bool,
    pub mode: crate::state::DeployMode,
    /// Set when `.paddock.toml` cannot be read.
    pub error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub path: String,
    pub message: String,
    pub blocking: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub server: ServerInfo,
    pub source: String,
    pub live: Option<VersionInfo>,
    pub local_changes: Vec<Change>,
    pub remote_changes: Vec<Change>,
    /// Files changed on the PC that a push would overwrite.
    pub push_conflicts: Vec<Change>,
    /// Files changed on both sides.
    pub pull_conflicts: Vec<Change>,
    pub problems: Vec<Problem>,
    pub bridge_online: bool,
    pub in_sync: bool,
    pub has_base: bool,
    pub hooks: Vec<String>,
    pub watching: bool,
    /// FiveM resources deployed by this project (folders with an fxmanifest.lua).
    pub resources: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub live: Option<VersionInfo>,
    pub versions: Vec<VersionInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    pub path: String,
    pub kind: paddock_core::plan::ChangeKind,
    /// Unified diff, or `None` for binary or very large files.
    pub text: Option<String>,
    pub note: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pulled {
    pub ops: Vec<Change>,
    pub kept_local: Vec<Change>,
    pub bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub addr: String,
    pub fingerprint: String,
    pub paired_at: u64,
    pub connected: bool,
    /// The PC no longer knows this Mac (unpaired on the PC).
    pub revoked: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundAgent {
    pub addr: String,
    /// The PC's computer name, as it advertises itself.
    pub name: String,
    /// Start of the certificate fingerprint, as advertised (informational).
    pub fingerprint: Option<String>,
}

/// What happens during a push, a rollback or a restart, in order.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DeployEvent {
    Start {
        action: String,
    },
    Hook {
        command: String,
    },
    HookOutput {
        line: String,
    },
    Progress {
        label: String,
        done: u64,
        total: u64,
    },
    Changes {
        ops: Vec<Change>,
    },
    Pushed {
        version: VersionInfo,
        bytes: u64,
        seconds: f64,
    },
    RolledBack {
        version: VersionInfo,
        to: String,
    },
    UpToDate,
    Restarted {
        results: Vec<ResourceResult>,
    },
    Warning {
        message: String,
    },
    Failed {
        error: UiError,
    },
    Finished {
        ok: bool,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployMsg {
    pub path: String,
    pub event: DeployEvent,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleMsg {
    pub server: String,
    pub lines: Vec<ConsoleLine>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleState {
    pub server: String,
    pub connected: bool,
}

/// The paired PC, as the app's watcher last saw it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PcState {
    pub connected: bool,
    pub revoked: bool,
    pub servers: Vec<ServerInfo>,
}

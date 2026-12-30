//! What the app keeps between calls: the folders, their deploy modes and tasks,
//! and the console feeds.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use tauri::async_runtime::JoinHandle;

use paddock_client::Home;
use paddock_core::proto::{ConsoleLine, ServerInfo};

/// Console lines kept per server for windows opened later.
pub const CONSOLE_KEEP: usize = 2000;

const PROJECTS_FILE: &str = "app-projects.json";

#[derive(Default, Serialize, Deserialize)]
struct ProjectsFile {
    projects: Vec<PathBuf>,
    /// Deploy mode per folder; missing means the default.
    #[serde(default)]
    modes: HashMap<PathBuf, DeployMode>,
}

/// When a folder is deployed to the PC by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeployMode {
    /// When HEAD moves (a commit, from the app or anywhere else).
    #[default]
    Commit,
    Save,
    Manual,
}

pub struct ConsoleFeed {
    pub task: JoinHandle<()>,
    pub lines: Arc<Mutex<VecDeque<ConsoleLine>>>,
}

pub struct AppState {
    pub home_dir: PathBuf,
    pub projects: Mutex<Vec<PathBuf>>,
    pub modes: Mutex<HashMap<PathBuf, DeployMode>>,
    /// Automatic deploy task per folder (following commits or saves).
    pub watches: Mutex<HashMap<PathBuf, JoinHandle<()>>>,
    /// Console feeds, by server id.
    pub consoles: Mutex<HashMap<String, ConsoleFeed>>,
    pub pc_watcher: Mutex<Option<JoinHandle<()>>>,
    /// The PC answered its last poll.
    pub pc_connected: AtomicBool,
    /// The PC's servers, as of its last answer.
    pub servers: Mutex<Vec<ServerInfo>>,
    /// Projects with an operation in progress (one at a time per project).
    pub busy: Mutex<HashSet<PathBuf>>,
    /// The paired PC refused this Mac's token: it was unpaired on the PC.
    pub pc_revoked: AtomicBool,
}

impl AppState {
    pub fn load() -> anyhow::Result<Self> {
        let home = Home::open()?;
        let home_dir = home.dir().to_path_buf();
        let file = match std::fs::read(home_dir.join(PROJECTS_FILE)) {
            Ok(b) => serde_json::from_slice::<ProjectsFile>(&b).unwrap_or_default(),
            Err(_) => ProjectsFile::default(),
        };
        Ok(Self {
            home_dir,
            projects: Mutex::new(file.projects),
            modes: Mutex::new(file.modes),
            watches: Mutex::default(),
            consoles: Mutex::default(),
            pc_watcher: Mutex::default(),
            pc_connected: Default::default(),
            servers: Mutex::default(),
            busy: Mutex::default(),
            pc_revoked: Default::default(),
        })
    }

    pub fn home(&self) -> Home {
        Home::at(self.home_dir.clone())
    }

    pub fn save_projects(&self) -> anyhow::Result<()> {
        let projects = self.projects.lock().unwrap().clone();
        let mut modes = self.modes.lock().unwrap().clone();
        modes.retain(|p, m| projects.contains(p) && *m != DeployMode::default());
        let file = ProjectsFile { projects, modes };
        std::fs::create_dir_all(&self.home_dir)?;
        let tmp = self.home_dir.join(format!("{PROJECTS_FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&file)?)?;
        std::fs::rename(tmp, self.home_dir.join(PROJECTS_FILE))?;
        Ok(())
    }

    pub fn mode(&self, path: &Path) -> DeployMode {
        self.modes
            .lock()
            .unwrap()
            .get(path)
            .copied()
            .unwrap_or_default()
    }

    pub fn is_watching(&self, path: &Path) -> bool {
        self.watches
            .lock()
            .unwrap()
            .get(path)
            .is_some_and(|t| !t.inner().is_finished())
    }
}

/// Marks a project busy until dropped.
pub struct BusyGuard<'a> {
    state: &'a AppState,
    path: PathBuf,
}

impl<'a> BusyGuard<'a> {
    pub fn take(state: &'a AppState, path: &Path) -> Option<Self> {
        if !state.busy.lock().unwrap().insert(path.to_path_buf()) {
            return None;
        }
        Some(Self {
            state,
            path: path.to_path_buf(),
        })
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.state.busy.lock().unwrap().remove(&self.path);
    }
}

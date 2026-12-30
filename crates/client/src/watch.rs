//! Watch a project for edits: shared by `paddock watch` and the app.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use paddock_core::manifest::{self, HashCache};
use paddock_core::{Filter, Hash, paths};

use crate::project::Project;

/// Quiet time after the last event before reporting a change.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// Reports content changes in a project.
///
/// Without a build step the folder that is sent is watched. With one, the sources
/// usually live outside it (e.g. src/ → dist/), so the whole project is watched
/// except the build output folder.
pub struct ChangeWatcher {
    root: PathBuf,
    filter: Filter,
    /// Wire prefix of the build output folder, when it is inside `root`.
    output: Option<String>,
    cache: HashCache,
    last: Option<Hash>,
    rx: mpsc::UnboundedReceiver<notify::Event>,
    _watcher: RecommendedWatcher,
}

impl ChangeWatcher {
    pub fn new(project: &Project, filter: &Filter, with_build: bool) -> anyhow::Result<Self> {
        let root = if with_build {
            project.root.clone()
        } else {
            project.source_dir()
        };
        let root = std::fs::canonicalize(&root)?;
        let output = if with_build {
            let src = std::fs::canonicalize(project.source_dir())?;
            src.strip_prefix(&root).ok().and_then(paths::to_wire)
        } else {
            None
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res {
                    let _ = tx.send(ev);
                }
            })?;
        watcher.watch(&root, RecursiveMode::Recursive)?;
        Ok(Self {
            root,
            filter: filter.clone(),
            output,
            cache: HashCache::default(),
            last: None,
            rx,
            _watcher: watcher,
        })
    }

    /// The folder being watched.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Wait until the content of the watched files differs from the last
    /// [`Self::mark_seen`]. Returns `false` when watching stopped.
    pub async fn changed(&mut self) -> anyhow::Result<bool> {
        loop {
            let Some(ev) = self.rx.recv().await else {
                return Ok(false);
            };
            if !self.relevant(&ev) {
                continue;
            }
            // Wait for the burst of events of a save (or a git checkout) to end.
            while let Ok(Some(_)) = tokio::time::timeout(DEBOUNCE, self.rx.recv()).await {}
            let now = self.digest()?;
            if self.last != Some(now) {
                return Ok(true);
            }
        }
    }

    /// Remember the current content as handled. Call it after each push: a build
    /// that writes next to its sources changes the inputs itself, and that must
    /// not count as an edit.
    pub fn mark_seen(&mut self) -> anyhow::Result<()> {
        self.last = Some(self.digest()?);
        Ok(())
    }

    fn in_output(&self, wire: &str) -> bool {
        self.output
            .as_ref()
            .is_some_and(|out| wire == out || wire.starts_with(&format!("{out}/")))
    }

    fn relevant(&self, ev: &notify::Event) -> bool {
        if !matches!(
            ev.kind,
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
        ) {
            return false;
        }
        ev.paths.iter().any(|p| {
            let Ok(rel) = p.strip_prefix(&self.root) else {
                return false;
            };
            match paths::to_wire(rel) {
                Some(wire) => !self.in_output(&wire) && !self.filter.is_ignored(&wire, p.is_dir()),
                None => false,
            }
        })
    }

    /// Content digest of the watched files. Events alone are not trusted: macOS
    /// delivers them late (after a build has finished writing), and touching a
    /// file without changing it is not an edit.
    fn digest(&mut self) -> anyhow::Result<Hash> {
        let mut scan = manifest::scan_dir(&self.root, &self.filter, &mut self.cache)?;
        if let Some(out) = &self.output {
            let prefix = format!("{out}/");
            scan.manifest
                .files
                .retain(|p, _| p != out && !p.starts_with(&prefix));
        }
        Ok(scan.manifest.digest())
    }
}

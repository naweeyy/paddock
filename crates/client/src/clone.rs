//! Bring a server of the PC to a new folder of this Mac: create the folder,
//! link it to the server, copy the server's files, then optionally make it a
//! Git repository. Used by the app's "Récupérer le serveur".

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::git::{self, CommitInfo, GitError};
use crate::home::Home;
use crate::ops::{Progress, PullOutcome, SyncSession};
use crate::project::Project;

/// The folder exists and holds files: paddock does not mix a server into it.
#[derive(Debug, thiserror::Error)]
#[error("{} already exists and is not empty", .0.display())]
pub struct FolderNotEmpty(pub PathBuf);

/// Create `<parent>/<server>`, empty, and link it to `server`. Returns the
/// folder, canonicalized.
pub fn prepare(parent: &Path, server: &str) -> anyhow::Result<PathBuf> {
    if !paddock_core::paths::valid_server_id(server) {
        bail!("invalid server id {server:?}");
    }
    let dir = parent.join(server);
    let has_files = dir.exists()
        && std::fs::read_dir(&dir)
            .map(|mut d| d.next().is_some())
            .unwrap_or(true);
    if has_files {
        return Err(FolderNotEmpty(dir).into());
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    Project::init(&dir, server, None)?;
    Ok(dir)
}

/// Copy the server's files into a folder made by [`prepare`].
pub async fn fetch(
    dir: &Path,
    home: &Home,
    progress: &mut (dyn Progress + Send),
) -> anyhow::Result<PullOutcome> {
    let mut s = SyncSession::open(Project::load(dir)?, home).await?;
    s.pull(false, false, progress).await
}

/// Make the folder a Git repository (branch main) with a first commit of
/// everything paddock brought.
pub async fn make_repo(dir: &Path, message: &str) -> Result<CommitInfo, GitError> {
    git::init(dir).await?;
    git::commit(dir, message).await
}

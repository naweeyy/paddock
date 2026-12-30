//! A server of the PC that has no folder on this Mac yet: create one, bring the
//! server's files into it, and make it a Git repository.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use paddock_client::clone;
use paddock_client::ops::Progress;

use crate::commands;
use crate::dto::{ProjectInfo, UiError, UiResult};
use crate::state::AppState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cloned {
    pub project: ProjectInfo,
    pub files: usize,
    pub bytes: u64,
    pub commit: Option<String>,
    /// Why the repository could not be made (the files are there anyway).
    pub git_error: Option<UiError>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CloneProgress {
    server: String,
    label: String,
    done: u64,
    total: u64,
}

struct Emit<'a> {
    app: &'a AppHandle,
    server: &'a str,
    label: String,
    done: u64,
    total: u64,
    last: Option<Instant>,
}

impl Emit<'_> {
    fn send(&mut self) {
        self.last = Some(Instant::now());
        let _ = self.app.emit(
            "clone-progress",
            CloneProgress {
                server: self.server.to_string(),
                label: self.label.clone(),
                done: self.done,
                total: self.total,
            },
        );
    }
}

impl Progress for Emit<'_> {
    fn start(&mut self, label: &str, total_bytes: u64) {
        self.label = label.to_string();
        self.total = total_bytes;
        self.done = 0;
        self.send();
    }
    fn advance(&mut self, bytes: u64) {
        self.done += bytes;
        if self
            .last
            .is_none_or(|t| t.elapsed() > Duration::from_millis(150))
        {
            self.send();
        }
    }
    fn finish(&mut self) {
        self.done = self.total;
        self.send();
    }
}

/// Where new server folders go by default: ~/fivem.
#[tauri::command]
pub fn clone_parent() -> String {
    dirs::home_dir()
        .map(|h| h.join("fivem"))
        .unwrap_or_else(|| PathBuf::from("fivem"))
        .display()
        .to_string()
}

/// Create `<parent>/<server id>`, link it to the server, bring the server's
/// files, then (with `git`) make it a repository with a first commit.
#[tauri::command]
pub async fn server_clone(
    app: AppHandle,
    state: State<'_, AppState>,
    server: String,
    parent: String,
    git: bool,
) -> UiResult<Cloned> {
    let home = state.home();
    if home.paired()?.is_none() {
        return Err(UiError::new("not_paired", "Appaire d'abord un PC."));
    }
    let dir = clone::prepare(Path::new(&parent), &server).map_err(|e| match e
        .downcast_ref::<clone::FolderNotEmpty>()
    {
        Some(clone::FolderNotEmpty(d)) => UiError::new(
            "folder_not_empty",
            format!("{} existe déjà et n'est pas vide.", d.display()),
        ),
        None => UiError::from(e),
    })?;
    let mut progress = Emit {
        app: &app,
        server: &server,
        label: String::new(),
        done: 0,
        total: 0,
        last: None,
    };
    let pulled = clone::fetch(&dir, &home, &mut progress).await;
    // The folder is linked even if the copy stopped half-way: it can be resumed
    // from the project.
    let project = commands::add_project(&app, &state, dir.clone())?;
    let out = pulled?;

    let (mut commit, mut git_error) = (None, None);
    if git {
        match clone::make_repo(&dir, "Import du serveur depuis le PC").await {
            Ok(c) => commit = Some(c.short),
            Err(e) => git_error = Some(UiError::from(e)),
        }
    }
    let _ = app.emit("project-changed", dir.display().to_string());
    Ok(Cloned {
        project,
        files: out.ops.len(),
        bytes: out.downloaded_bytes,
        commit,
        git_error,
    })
}

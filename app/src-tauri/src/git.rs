//! The project's Git repository, for the window.

use std::path::PathBuf;

use tauri::State;

use paddock_client::git::{self, CommitInfo, GitError, GitStatus};

use crate::dto::{UiError, UiResult};
use crate::state::AppState;

impl From<GitError> for UiError {
    fn from(e: GitError) -> Self {
        UiError::new(e.code(), e.to_string())
    }
}

/// Only folders added to paddock.
fn project(state: &AppState, path: &str) -> UiResult<PathBuf> {
    if state.projects.lock().unwrap().iter().any(|p| p == path) {
        Ok(PathBuf::from(path))
    } else {
        Err(UiError::new("error", "unknown project"))
    }
}

#[tauri::command]
pub async fn git_status(state: State<'_, AppState>, path: String) -> UiResult<GitStatus> {
    Ok(git::status(&project(&state, &path)?).await)
}

/// A file's changes since the last commit, as a unified diff (`None`: none).
#[tauri::command]
pub async fn git_diff(
    state: State<'_, AppState>,
    path: String,
    file: String,
) -> UiResult<Option<String>> {
    Ok(git::diff(&project(&state, &path)?, &file).await?)
}

/// Throw away a file's changes since the last commit.
#[tauri::command]
pub async fn git_discard(state: State<'_, AppState>, path: String, file: String) -> UiResult<()> {
    Ok(git::discard(&project(&state, &path)?, &file).await?)
}

#[tauri::command]
pub async fn git_log(state: State<'_, AppState>, path: String) -> UiResult<Vec<CommitInfo>> {
    Ok(git::log(&project(&state, &path)?, 30).await?)
}

#[tauri::command]
pub async fn git_init(state: State<'_, AppState>, path: String) -> UiResult<()> {
    Ok(git::init(&project(&state, &path)?).await?)
}

#[tauri::command]
pub async fn git_commit(
    state: State<'_, AppState>,
    path: String,
    message: String,
) -> UiResult<CommitInfo> {
    Ok(git::commit(&project(&state, &path)?, &message).await?)
}

#[tauri::command]
pub async fn git_push(state: State<'_, AppState>, path: String) -> UiResult<()> {
    Ok(git::push(&project(&state, &path)?).await?)
}

#[tauri::command]
pub async fn git_pull(state: State<'_, AppState>, path: String) -> UiResult<()> {
    Ok(git::pull(&project(&state, &path)?).await?)
}

#[tauri::command]
pub async fn git_fetch(state: State<'_, AppState>, path: String) -> UiResult<()> {
    Ok(git::fetch(&project(&state, &path)?).await?)
}

#[tauri::command]
pub async fn git_set_remote(state: State<'_, AppState>, path: String, url: String) -> UiResult<()> {
    Ok(git::set_remote(&project(&state, &path)?, &url).await?)
}

#[tauri::command]
pub async fn git_create_github(
    state: State<'_, AppState>,
    path: String,
    name: String,
    private: bool,
) -> UiResult<String> {
    Ok(git::create_github(&project(&state, &path)?, &name, private).await?)
}

/// Open a web page (a repository or a commit) in the browser.
#[tauri::command]
pub fn open_url(app: tauri::AppHandle, url: String) -> UiResult<()> {
    use tauri_plugin_opener::OpenerExt;
    if !url.starts_with("https://") || url.contains(char::is_whitespace) {
        return Err(UiError::new("error", "only https addresses"));
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| UiError::new("error", e.to_string()))
}

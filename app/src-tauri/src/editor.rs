//! Open a resource's script at a line, from an error in the console.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::dto::{UiError, UiResult};

/// The folder of `resource` under the project's `resources/`, however deep its
/// categories (`resources/[qb]/qb-core`).
fn resource_dir(project: &Path, resource: &str) -> Option<PathBuf> {
    let mut stack = vec![(project.join("resources"), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "node_modules" || !e.path().is_dir() {
                continue;
            }
            if name.eq_ignore_ascii_case(resource) {
                return Some(e.path());
            }
            if depth < 6 {
                stack.push((e.path(), depth + 1));
            }
        }
    }
    None
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Zed (`zed file:line`), then VS Code (`code -g file:line`), else the default app.
fn open_at(app: &AppHandle, file: &Path, line: u32) -> UiResult<()> {
    let at = format!("{}:{line}", file.display());
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let zed = on_path("zed").or_else(|| {
        [
            PathBuf::from("/Applications/Zed.app/Contents/MacOS/cli"),
            home.join("Applications/Zed.app/Contents/MacOS/cli"),
        ]
        .into_iter()
        .find(|p| p.is_file())
    });
    let tries: Vec<(PathBuf, Vec<String>)> = zed
        .map(|z| (z, vec![at.clone()]))
        .into_iter()
        .chain(on_path("code").map(|c| (c, vec!["-g".into(), at.clone()])))
        .collect();
    for (exe, args) in tries {
        let spawned = Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if spawned.is_ok() {
            return Ok(());
        }
    }
    app.opener()
        .open_path(file.display().to_string(), None::<&str>)
        .map_err(|e| UiError::new("error", e.to_string()))
}

/// Show a resource's folder of this Mac in the Finder.
#[tauri::command]
pub fn reveal_resource(app: AppHandle, project: String, resource: String) -> UiResult<()> {
    let Some(dir) = resource_dir(Path::new(&project), &resource) else {
        return Err(UiError::new(
            "error",
            format!("{resource} n'est pas dans le dossier resources de ce Mac"),
        ));
    };
    app.opener()
        .reveal_item_in_dir(&dir)
        .map_err(|e| UiError::new("error", e.to_string()))
}

#[tauri::command]
pub fn open_script(
    app: AppHandle,
    project: String,
    resource: String,
    file: String,
    line: u32,
) -> UiResult<()> {
    let rel = Path::new(&file);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(UiError::new("error", format!("invalid path {file}")));
    }
    let Some(dir) = resource_dir(Path::new(&project), &resource) else {
        return Err(UiError::new(
            "error",
            format!("{resource} n'est pas dans le dossier resources de ce Mac"),
        ));
    };
    let path = dir.join(rel);
    if !path.is_file() {
        return Err(UiError::new(
            "error",
            format!("{} n'existe pas sur ce Mac", path.display()),
        ));
    }
    open_at(&app, &path, line.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_resources_inside_categories() {
        let root = std::env::temp_dir().join(format!("paddock-editor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("resources/[qb]/[core]/qb-core/server")).unwrap();
        std::fs::create_dir_all(root.join("resources/node_modules/hidden")).unwrap();
        std::fs::create_dir_all(root.join("resources/chat")).unwrap();
        assert_eq!(
            resource_dir(&root, "QB-Core"),
            Some(root.join("resources/[qb]/[core]/qb-core"))
        );
        assert_eq!(
            resource_dir(&root, "chat"),
            Some(root.join("resources/chat"))
        );
        assert_eq!(resource_dir(&root, "hidden"), None);
        assert_eq!(resource_dir(&root, "nope"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

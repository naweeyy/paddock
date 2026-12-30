//! Updates from the GitHub releases of the repository the app was built from
//! (`PADDOCK_REPO`, set by the release workflow; local builds do not update).
//! A new version is downloaded, its signature checked against the key in
//! tauri.conf.json, and installed in place; it runs from the next start.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Url};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;

use crate::dto::UiResult;

/// `owner/repo`, when built by the release workflow.
pub const REPO: Option<&str> = option_env!("PADDOCK_REPO");
const EVERY: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum UpdateStatus {
    /// Not a release build.
    #[default]
    Off,
    Idle,
    Checking,
    Installing {
        version: String,
    },
    /// Installed: runs after a restart.
    Ready {
        version: String,
    },
    Failed {
        error: String,
    },
}

#[derive(Default)]
pub struct Updates(Mutex<UpdateStatus>);

impl Updates {
    pub fn get(&self) -> UpdateStatus {
        self.0.lock().unwrap().clone()
    }
}

fn set(app: &AppHandle, status: UpdateStatus) {
    *app.state::<Updates>().0.lock().unwrap() = status.clone();
    let _ = app.emit("update", status);
    crate::tray::rebuild(app);
}

/// Check shortly after launch, then every few hours.
pub fn start(app: &AppHandle) {
    if REPO.is_none() {
        return;
    }
    set(app, UpdateStatus::Idle);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            check_and_install(&app).await;
            if matches!(app.state::<Updates>().get(), UpdateStatus::Ready { .. }) {
                break;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// Look for a newer release and install it. Does nothing while a check runs or
/// once an update waits for the restart.
pub async fn check_and_install(app: &AppHandle) {
    let Some(repo) = REPO else { return };
    {
        let updates = app.state::<Updates>();
        let mut st = updates.0.lock().unwrap();
        if matches!(
            *st,
            UpdateStatus::Checking | UpdateStatus::Installing { .. } | UpdateStatus::Ready { .. }
        ) {
            return;
        }
        *st = UpdateStatus::Checking;
    }
    let _ = app.emit("update", UpdateStatus::Checking);
    let status = match install(app, repo).await {
        Ok(Some(version)) => {
            let _ = app
                .notification()
                .builder()
                .title(format!("Paddock {version} installé"))
                .body("Redémarrer Paddock pour l'utiliser.")
                .show();
            UpdateStatus::Ready { version }
        }
        Ok(None) => UpdateStatus::Idle,
        Err(e) => UpdateStatus::Failed {
            error: format!("{e:#}"),
        },
    };
    set(app, status);
}

async fn install(app: &AppHandle, repo: &str) -> anyhow::Result<Option<String>> {
    let url = Url::parse(&format!(
        "https://github.com/{repo}/releases/latest/download/latest.json"
    ))?;
    let Some(update) = app
        .updater_builder()
        .endpoints(vec![url])?
        .build()?
        .check()
        .await?
    else {
        return Ok(None);
    };
    let version = update.version.clone();
    set(
        app,
        UpdateStatus::Installing {
            version: version.clone(),
        },
    );
    update.download_and_install(|_, _| {}, || {}).await?;
    Ok(Some(version))
}

#[tauri::command]
pub fn update_status(app: AppHandle) -> UpdateStatus {
    app.state::<Updates>().get()
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> UiResult<UpdateStatus> {
    check_and_install(&app).await;
    Ok(app.state::<Updates>().get())
}

#[tauri::command]
pub fn update_restart(app: AppHandle) {
    app.restart();
}

#[cfg(test)]
mod tests {
    /// The app and the Windows agent check updates against the same key.
    #[test]
    fn app_and_agent_share_the_update_key() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(
            conf["plugins"]["updater"]["pubkey"],
            paddock_core::UPDATE_PUBLIC_KEY
        );
    }
}

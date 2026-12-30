mod clone;
mod commands;
mod console;
mod deploy;
mod dto;
mod editor;
mod git;
mod shellenv;
mod state;
mod tray;
mod update;

use tauri::{RunEvent, WindowEvent};

pub fn run() {
    // Apps opened from the Finder get a minimal PATH: take the login shell's, so
    // build commands such as `npm run build` work as in a terminal.
    shellenv::import_login_path();

    let state = match state::AppState::load() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("paddock: cannot open the configuration: {e:#}");
            std::process::exit(1);
        }
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Size, position and full screen come back as they were left.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(WINDOW_STATE)
                .build(),
        )
        .manage(state)
        .manage(update::Updates::default())
        .setup(|app| {
            let handle = app.handle().clone();
            first_window_size(&handle);
            tray::create(&handle)?;
            console::sync_feeds(&handle);
            deploy::start_all(&handle);
            update::start(&handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps paddock in the menu bar (automatic deploys keep running).
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                // The plugin writes the size only when the app quits: keep it now too.
                use tauri::Manager;
                use tauri_plugin_window_state::AppHandleExt;
                let _ = window.app_handle().save_window_state(WINDOW_STATE);
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::projects_list,
            commands::project_add,
            commands::project_init,
            commands::project_remove,
            commands::project_status,
            commands::project_push,
            commands::project_rollback,
            commands::project_restart,
            commands::project_pull,
            commands::project_diff,
            commands::project_history,
            commands::set_deploy_mode,
            git::git_diff,
            git::git_discard,
            commands::console_lines,
            commands::console_clear,
            commands::pc_get,
            commands::pc_state,
            commands::server_action,
            commands::resource_list,
            commands::resource_action,
            commands::console_command,
            editor::open_script,
            editor::reveal_resource,
            commands::resource_batch,
            commands::cfg_read,
            commands::perf_read,
            commands::project_settings,
            commands::project_save_settings,
            commands::diagnose,
            commands::cfg_save,
            commands::cfg_version,
            commands::resource_startup,
            commands::resource_set_startup,
            commands::open_txadmin,
            commands::agents_discover,
            commands::pc_pair,
            commands::pc_unpair,
            commands::reveal,
            git::git_status,
            git::git_log,
            git::git_init,
            git::git_commit,
            git::git_push,
            git::git_pull,
            git::git_fetch,
            git::git_set_remote,
            git::git_create_github,
            git::open_url,
            clone::clone_parent,
            clone::server_clone,
            update::update_status,
            update::update_check,
            update::update_restart,
        ])
        .build(tauri::generate_context!())
        .expect("cannot start Paddock");

    app.run(|app, event| {
        if let RunEvent::Reopen { .. } = event {
            commands::show_main(app);
        }
    });
}

/// What is remembered of the window: not whether it was shown, since paddock may
/// start hidden at login.
const WINDOW_STATE: tauri_plugin_window_state::StateFlags =
    tauri_plugin_window_state::StateFlags::all()
        .difference(tauri_plugin_window_state::StateFlags::VISIBLE);

/// On the first launch (nothing saved yet), open the window large: about 90 %
/// of the screen's usable area (menu bar and Dock excluded), centered. Later
/// launches restore the last size.
fn first_window_size(app: &tauri::AppHandle) {
    use tauri::Manager;
    let saved = app
        .path()
        .app_config_dir()
        .map(|d| d.join(tauri_plugin_window_state::DEFAULT_FILENAME).exists())
        .unwrap_or(false);
    if saved {
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Ok(Some(monitor)) = window
        .current_monitor()
        .or_else(|_| window.primary_monitor())
    else {
        return;
    };
    let scale = monitor.scale_factor();
    let area = monitor.work_area().size.to_logical::<f64>(scale);
    let width = (area.width * 0.9).clamp(1080.0, 1800.0).min(area.width);
    let height = (area.height * 0.92).clamp(720.0, 1150.0).min(area.height);
    let _ = window.set_size(tauri::LogicalSize::new(width, height));
    let _ = window.center();
}

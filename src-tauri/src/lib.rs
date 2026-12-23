mod agent;
mod audio;
mod autosave;
mod browser;
mod commands;
mod recent;
mod settings;

use serde::Serialize;
use tauri::{Emitter, Manager};

/// Bundle identifier of the released app.
const RELEASE_IDENTIFIER: &str = "com.sph3ricalpeter.dawg";
/// "dawg dev" (`tauri.dev.conf.json`), installed next to the released app.
const DEV_IDENTIFIER: &str = "com.sph3ricalpeter.dawg.dev";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: String,
    core_version: &'static str,
    /// "release" for the installed app, "dev" for "dawg dev" and `tauri dev`.
    channel: &'static str,
    updates_enabled: bool,
}

fn is_release(app: &tauri::AppHandle) -> bool {
    !cfg!(debug_assertions) && app.config().identifier == RELEASE_IDENTIFIER
}

/// Whether this build may self-update: the released app from GitHub
/// Releases, and "dawg dev" builds CI made from `dev` (stamped
/// `x.y.z-dev.<run>`) from the rolling `dev-build` prerelease. Local
/// `npm run build:dev` and `tauri dev` builds never update.
fn updates_enabled(app: &tauri::AppHandle) -> bool {
    is_release(app)
        || (!cfg!(debug_assertions)
            && app.config().identifier == DEV_IDENTIFIER
            && app.package_info().version.pre.as_str().starts_with("dev."))
}

#[tauri::command]
fn app_info(app: tauri::AppHandle) -> AppInfo {
    let release = is_release(&app);
    AppInfo {
        version: app.package_info().version.to_string(),
        core_version: dawg_core::VERSION,
        channel: if release { "release" } else { "dev" },
        updates_enabled: updates_enabled(&app),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cwd = std::env::current_dir().unwrap_or_default();
    tauri::Builder::default()
        // First, so a second launch exits before building anything. It hands
        // its file (Explorer's "Edit in dawg", Unity's external editor) to
        // the running window instead of opening another one.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            let file = commands::file_from_args(
                args.into_iter().skip(1).map(Into::into),
                std::path::Path::new(&cwd),
            );
            if let Some(path) = file {
                app.state::<commands::AppState>().request_open(path);
                let _ = app.emit(commands::OPEN_REQUESTED, ());
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        // Size, position and maximized come back as they were left.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::SIZE
                        | tauri_plugin_window_state::StateFlags::POSITION
                        | tauri_plugin_window_state::StateFlags::MAXIMIZED,
                )
                .build(),
        )
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(browser::Previews::default())
        .manage(commands::AppState::new(commands::file_from_args(
            std::env::args_os().skip(1),
            &cwd,
        )))
        .setup(|app| {
            if updates_enabled(app.handle()) {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
            }
            commands::prune_backups(app.handle());
            commands::set_aside_autosave(app.handle());
            agent::listen(app.handle());
            if let Some(window) = app.get_webview_window("main") {
                if !is_release(app.handle()) {
                    window.set_title("dawg dev")?;
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            settings::load_settings,
            settings::save_settings,
            settings::load_views,
            settings::save_views,
            settings::load_library,
            settings::save_library,
            commands::startup_file,
            commands::open_file,
            commands::new_project,
            commands::tabs,
            commands::switch_tab,
            commands::close_tab,
            commands::move_tab,
            commands::save_project,
            commands::relink_source,
            commands::recent_projects,
            commands::forget_recent_project,
            commands::session_state,
            commands::apply,
            commands::set_override,
            commands::clear_override,
            commands::control_table,
            commands::end_gesture,
            commands::set_selection,
            commands::cli_path,
            browser::list_dir,
            browser::search_files,
            browser::preview_info,
            browser::preview_play,
            browser::preview_stop,
            browser::preview_status,
            commands::undo,
            commands::redo,
            commands::jump_history,
            commands::import_files,
            commands::peaks,
            commands::play,
            commands::stop,
            commands::set_bounds,
            commands::transport,
            commands::spectrum,
            commands::save_preview,
            commands::replace_original,
            commands::save_as,
            commands::mix_peak,
            commands::last_replace,
            commands::restore_last_replace,
            commands::reveal_path,
            commands::autosave,
            commands::clear_autosave,
            commands::recovery,
            commands::recover,
            commands::discard_recovery,
        ])
        .run(tauri::generate_context!())
        .expect("error while running dawg");
}

mod error;
mod steam;
mod downloader;
mod theme;
mod commands;
mod state;
mod profile;
mod subscription;
mod prerequisites;
mod appearance;
mod http_cache;
mod channel;
mod startup;
mod lua_env;
mod helper_process;
mod cloud_link;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if let Err(error) = prerequisites::ensure_webview() {
        prerequisites::show_startup_error(&error);
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            use tauri::Manager;
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.center();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::check_launcher_updates,
            commands::load_launcher_theme,
            commands::save_launcher_theme,
            commands::load_launcher_settings,
            commands::save_launcher_profile,
            commands::save_launcher_avatar,
            commands::save_subscription_days,
            commands::save_launcher_preferences,
            commands::load_git_metadata,
            commands::download_and_launch_version,
            commands::minimize_main_window,
            commands::close_main_window,
            commands::kill_background_processes,
            commands::detect_installed_games,
            commands::is_csgo_running,
            commands::is_cs2_running,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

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
mod csgo;
mod injector;
mod launch_history;
mod payload_compat;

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
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if csgo::active() {
                    api.prevent_close();
                    csgo::hide_window();
                    let _ = window.hide();
                }
            }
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
            commands::cancel_launch,
            commands::detect_installed_games,
            commands::is_csgo_running,
            commands::is_cs2_running,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use agent_usage_desktop::{BackendOptions, attach};
#[cfg(any(target_os = "macos", windows))]
use tauri::Manager;

fn main() {
    let database = std::env::var_os("AGENT_USAGE_DB").map(std::path::PathBuf::from);
    let preferences_file =
        std::env::var_os("AGENT_USAGE_PREFERENCES").map(std::path::PathBuf::from);
    let options = BackendOptions {
        database,
        preferences_file,
        ..BackendOptions::default()
    };
    let builder = attach(tauri::Builder::default(), options);
    #[cfg(any(target_os = "macos", windows))]
    let builder = builder.on_window_event(|window, event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event
            && window.label() == "main"
            && ["agent-usage-codex", "agent-usage-antigravity"]
                .into_iter()
                .any(|id| window.app_handle().tray_by_id(id).is_some())
        {
            api.prevent_close();
            let _ = window.hide();
        }
    });
    builder
        .build(tauri::generate_context!())
        .expect("failed to initialize Agent Usage")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } = _event
            {
                agent_usage_desktop::menu_bar::open_window(_app);
            }
        });
}

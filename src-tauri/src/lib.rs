mod commands;
mod mcp;
mod state;
mod updater;
mod windows;

use state::AppState;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{Manager, RunEvent};

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let handle = app.handle().clone();
            let state = state::init_state(&handle).map_err(|e| -> Box<dyn std::error::Error> {
                e.into()
            })?;
            let mcp_enabled = state
                .settings
                .lock()
                .unwrap()
                .get("mcp")
                .and_then(|mcp| mcp.get("enabled"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            app.manage(state);

            windows::disable_app_nap();
            windows::setup_menu(&handle)?;
            windows::create_main_window(&handle, None)?;
            windows::open_stickies(&handle);
            windows::register_initial_shortcuts(&handle);

            // 上次退出前 MCP 服务处于开启状态时自动恢复
            if mcp_enabled {
                let status = mcp::start_mcp(&handle);
                if status.get("running").and_then(|value| value.as_bool()) != Some(true) {
                    eprintln!(
                        "[mcp] auto start failed: {}",
                        status
                            .get("error")
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                    );
                }
            }

            // 每 12 小时检查一次是否需要自动备份
            let backup_handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(12 * 60 * 60)).await;
                    commands::auto_backup_tick(&backup_handle);
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_user_path,
            commands::get_version,
            commands::copy_text,
            commands::open_url,
            commands::show_current_window,
            commands::start_window_drag,
            commands::close_current_window,
            commands::get_theme,
            commands::set_theme,
            commands::get_home_sections,
            commands::set_home_sections,
            commands::get_search_hint,
            commands::set_search_hint,
            commands::get_word_wrap,
            commands::set_word_wrap,
            commands::get_notification_q,
            commands::add_count_down,
            commands::remove_count_down,
            commands::show_timer_widget_menu,
            commands::timer_widget_drag_start,
            commands::toggle_fullscreen,
            commands::set_pin,
            commands::set_transparent,
            commands::set_transparent_interactive_rects,
            commands::resize_sticky_for_file_mode,
            commands::get_stickies_config,
            commands::open_sticky,
            commands::create_sticky,
            commands::to_top,
            commands::change_sticky_color,
            commands::delete_sticky,
            commands::set_sticky_title,
            commands::get_sticky_meta,
            commands::get_stickies_with_content,
            commands::delete_sticky_by_id,
            commands::find_sticky_by_file_path,
            commands::get_file_mode_settings,
            commands::set_file_mode_settings,
            commands::ensure_file_path_in_settings,
            commands::execute_file_mode_command,
            commands::read_user_data,
            commands::write_user_data,
            commands::write_binary_file,
            commands::remove_file,
            commands::ensure_dir,
            commands::read_image_data_url,
            commands::read_file_content,
            commands::write_file_content,
            commands::list_files_in_dir,
            commands::show_open_file_dialog,
            commands::show_folder_dialog,
            commands::export_data,
            commands::import_data,
            commands::create_backup,
            commands::restore_data,
            commands::check_backup_status,
            commands::set_auto_backup,
            commands::get_auto_backup,
            commands::set_shortcut,
            commands::remove_shortcut,
            commands::open_settings_window,
            commands::check_for_update,
            commands::install_cached_update,
            commands::open_release_page,
            commands::get_mcp_status,
            commands::set_mcp_enabled,
            commands::set_mcp_strict_mention,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| match event {
            RunEvent::ExitRequested { api, code, .. } => {
                // macOS 关闭最后一个窗口时不退出应用, 与原 Electron window-all-closed 行为一致
                if cfg!(target_os = "macos") && code.is_none() {
                    api.prevent_exit();
                } else {
                    let state = app.state::<AppState>();
                    state.is_quitting.store(true, Ordering::SeqCst);
                }
            }
            RunEvent::Exit => {
                let state = app.state::<AppState>();
                state.is_quitting.store(true, Ordering::SeqCst);
            }
            RunEvent::Reopen { .. } => {
                windows::focus_or_create_main_preserve_route(app);
            }
            _ => {}
        });
}

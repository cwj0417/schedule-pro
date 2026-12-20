use crate::state::{
    self, add_timer, emit_message, emit_message_to_window, mcp_status, remove_timer,
    write_json_file, AppState, TimerItem,
};
use crate::windows;
use base64::Engine as _;
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

// ---------- 基础 ----------

#[tauri::command]
pub fn get_user_path(state: State<'_, AppState>) -> String {
    state.appdata_dir.to_string_lossy().to_string()
}

#[tauri::command]
pub fn get_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
pub fn copy_text(app: AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("不支持的链接协议".to_string());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn show_current_window(window: WebviewWindow) {
    windows::show_current_window(&window);
}

#[tauri::command]
pub fn start_window_drag(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn close_current_window(window: WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

// ---------- 主题 / 首页设置 ----------

#[tauri::command]
pub fn get_theme(state: State<'_, AppState>) -> String {
    state.setting_string("theme", "system")
}

#[tauri::command]
pub fn set_theme(app: AppHandle, state: State<'_, AppState>, theme: String) {
    state.set_setting("theme", json!(theme));
    emit_message(&app, json!({ "type": "themeChanged", "value": theme }));
}

#[tauri::command]
pub fn get_home_sections(state: State<'_, AppState>) -> Value {
    state::get_home_sections(&state)
}

#[tauri::command]
pub fn set_home_sections(app: AppHandle, state: State<'_, AppState>, sections: Value) {
    let mut merged = json!({
        "schedule": true,
        "timer": true,
        "inspiration": true,
        "sticky": true
    });
    if let (Some(target), Some(source)) = (merged.as_object_mut(), sections.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    state.set_setting("homeSections", merged.clone());
    emit_message(
        &app,
        json!({ "type": "homeSectionsChanged", "value": merged }),
    );
}

#[tauri::command]
pub fn get_search_hint(state: State<'_, AppState>) -> bool {
    state.setting_bool("searchHint", true)
}

#[tauri::command]
pub fn set_search_hint(app: AppHandle, state: State<'_, AppState>, visible: bool) {
    state.set_setting("searchHint", json!(visible));
    emit_message(
        &app,
        json!({ "type": "searchHintChanged", "value": visible }),
    );
}

#[tauri::command]
pub fn get_word_wrap(state: State<'_, AppState>) -> bool {
    state.setting_bool("wordWrap", true)
}

#[tauri::command]
pub fn set_word_wrap(app: AppHandle, state: State<'_, AppState>, enabled: bool) {
    state.set_setting("wordWrap", json!(enabled));
    emit_message(
        &app,
        json!({ "type": "wordWrapChanged", "value": enabled }),
    );
}

// ---------- 倒计时 ----------

#[tauri::command]
pub fn get_notification_q(state: State<'_, AppState>) -> Vec<TimerItem> {
    state.timers.lock().unwrap().clone()
}

#[tauri::command]
pub fn add_count_down(app: AppHandle, state: State<'_, AppState>, cd: f64, content: String) {
    add_timer(&app, &state, cd, content, false);
    windows::create_timer_widget(&app);
}

#[tauri::command]
pub fn remove_count_down(app: AppHandle, state: State<'_, AppState>, id: String) {
    if let Ok(id) = id.parse::<u64>() {
        remove_timer(&app, &state, id);
    }
}

#[tauri::command]
pub fn show_timer_widget_menu(window: WebviewWindow) -> Result<(), String> {
    use tauri::menu::{Menu, MenuItem};
    let app = window.app_handle();
    let close_item =
        MenuItem::with_id(app, "close_timer_widget", "关闭", true, None::<&str>).map_err(|e| e.to_string())?;
    let menu = Menu::with_items(app, &[&close_item]).map_err(|e| e.to_string())?;
    window.popup_menu(&menu).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn timer_widget_drag_start(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn toggle_fullscreen(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut fullscreen_windows = state.simple_fullscreen.lock().unwrap();
    let enable = !fullscreen_windows.contains(&label);
    window
        .set_simple_fullscreen(enable)
        .map_err(|e| e.to_string())?;
    // 简单全屏时去掉圆角, 退出后恢复
    windows::set_window_corner_radius(
        &window,
        if enable { 0.0 } else { windows::WINDOW_CORNER_RADIUS },
    );
    if enable {
        fullscreen_windows.insert(label);
    } else {
        fullscreen_windows.remove(&label);
    }
    Ok(())
}

#[tauri::command]
pub fn set_pin(window: WebviewWindow, is_pin: bool) -> Result<(), String> {
    window.set_always_on_top(is_pin).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_transparent(app: AppHandle, window: WebviewWindow, is_transparent: bool) {
    windows::set_window_transparent(&app, &window, is_transparent);
}

#[tauri::command]
pub fn set_transparent_interactive_rects(
    state: State<'_, AppState>,
    window: WebviewWindow,
    rects: Vec<[f64; 4]>,
) {
    state
        .transparent_regions
        .lock()
        .unwrap()
        .insert(window.label().to_string(), rects);
}

#[tauri::command]
pub fn resize_sticky_for_file_mode(window: WebviewWindow, is_file_mode: bool) {
    windows::resize_sticky_for_file_mode(&window, is_file_mode);
}

// ---------- 便签 ----------

#[tauri::command]
pub fn get_stickies_config(app: AppHandle, state: State<'_, AppState>) {
    emit_message_to_window(
        &app,
        "main",
        json!({
            "type": "stickesConfigChange",
            "value": state::stickies_array(&state),
        }),
    );
}

#[tauri::command]
pub fn open_sticky(app: AppHandle, state: State<'_, AppState>, id: String) {
    if let Ok(id) = id.parse::<u64>() {
        windows::open_sticky(&app, &state, id);
    }
}

#[tauri::command]
pub fn create_sticky(app: AppHandle, state: State<'_, AppState>) {
    windows::create_sticky_new(&app, &state);
}

#[tauri::command]
pub fn to_top(app: AppHandle, state: State<'_, AppState>, id: String) {
    if let Ok(id) = id.parse::<u64>() {
        windows::to_top_and_broadcast(&app, &state, id);
    }
}

#[tauri::command]
pub fn change_sticky_color(
    app: AppHandle,
    state: State<'_, AppState>,
    sticky_id: String,
    color: String,
) {
    windows::change_sticky_color(&app, &state, &sticky_id, &color);
}

#[tauri::command]
pub async fn delete_sticky(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    use tauri_plugin_dialog::{MessageDialogButtons, MessageDialogKind};
    let Ok(sticky_id) = id.parse::<u64>() else {
        return Ok(());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .message("关闭后会丢失便签内容")
        .title("schedule-pro")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "删除便签".to_string(),
            "取消".to_string(),
        ))
        .show(move |confirmed| {
            let _ = tx.send(confirmed);
        });
    let confirmed = rx.await.unwrap_or(false);
    if confirmed {
        windows::remove_sticky(&app, &state, sticky_id);
    }
    Ok(())
}

#[tauri::command]
pub fn set_sticky_title(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    val: String,
) {
    if let Some((created_at, updated_at)) = windows::apply_title(&app, &state, &key, &val) {
        emit_message_to_window(
            &app,
            window.label(),
            json!({
                "type": "stickyMetaChange",
                "value": { "createdAt": created_at, "updatedAt": updated_at },
            }),
        );
    }
}

#[tauri::command]
pub fn get_sticky_meta(state: State<'_, AppState>, id: String) -> Option<Value> {
    windows::sticky_meta(&state, &id)
}

#[tauri::command]
pub fn get_stickies_with_content(app: AppHandle, state: State<'_, AppState>) -> Vec<Value> {
    windows::sticky_content_list(&app, &state)
}

#[tauri::command]
pub fn delete_sticky_by_id(app: AppHandle, state: State<'_, AppState>, id: String) -> bool {
    match id.parse::<u64>() {
        Ok(id) => windows::delete_sticky_by_id(&app, &state, id),
        Err(_) => false,
    }
}

#[tauri::command]
pub fn find_sticky_by_file_path(state: State<'_, AppState>, file_path: String) -> Option<String> {
    let target = format!("[file]{}", file_path);
    let map = state.stickies.lock().unwrap();
    for (id, conf) in map.iter() {
        if conf.get("title").and_then(|v| v.as_str()) == Some(target.as_str()) {
            return Some(id.clone());
        }
    }
    None
}

// ---------- 文件模式 ----------

#[tauri::command]
pub fn get_file_mode_settings(state: State<'_, AppState>) -> Value {
    windows::file_mode_paths(&state)
}

#[tauri::command]
pub fn set_file_mode_settings(state: State<'_, AppState>, paths: Value) {
    windows::set_file_mode_paths(&state, paths);
}

#[tauri::command]
pub fn ensure_file_path_in_settings(state: State<'_, AppState>, file_path: String) -> bool {
    windows::ensure_file_path_in_settings(&state, &file_path)
}

fn build_enhanced_path() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut extra: Vec<String> = vec![
        "/usr/local/bin".into(),
        "/opt/homebrew/bin".into(),
        "/opt/homebrew/sbin".into(),
    ];
    if !home.is_empty() {
        for suffix in [
            "/.npm-global/bin",
            "/.volta/bin",
            "/.yarn/bin",
            "/.deno/bin",
            "/bin",
        ] {
            extra.push(format!("{}{}", home, suffix));
        }
        let nvm_dir = format!("{}/.nvm/versions/node", home);
        if let Ok(entries) = fs::read_dir(&nvm_dir) {
            for entry in entries.flatten() {
                extra.push(entry.path().join("bin").to_string_lossy().to_string());
            }
        }
    }
    extra.join(":")
}

fn run_file_mode_command(command: &str, file_path: Option<&str>) -> Result<Value, String> {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(command);
    if let Some(file_path) = file_path {
        if !file_path.is_empty() {
            cmd.env("FILE_PATH", file_path);
            if let Some(parent) = Path::new(file_path).parent() {
                cmd.current_dir(parent);
            }
        }
    }
    let current_path = std::env::var("PATH").unwrap_or_default();
    cmd.env("PATH", format!("{}:{}", current_path, build_enhanced_path()));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut output = String::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_string(&mut output);
        }
        output
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut output = String::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_string(&mut output);
        }
        output
    });
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(30) {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    match status {
        Some(status) if status.success() => Ok(json!({ "stdout": stdout, "stderr": stderr })),
        Some(status) => {
            let payload = json!({
                "error": format!("Command failed with exit code {}", status.code().unwrap_or(-1)),
                "stderr": stderr,
                "stdout": stdout,
            });
            Err(serde_json::to_string(&payload).unwrap_or_else(|_| "命令执行失败".to_string()))
        }
        None => {
            let payload = json!({
                "error": if timed_out { "Command timed out after 30000ms".to_string() } else { "Command failed".to_string() },
                "stderr": stderr,
                "stdout": stdout,
            });
            Err(serde_json::to_string(&payload).unwrap_or_else(|_| "命令执行失败".to_string()))
        }
    }
}

#[tauri::command]
pub async fn execute_file_mode_command(
    command: String,
    file_path: Option<String>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        run_file_mode_command(&command, file_path.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- 用户数据文件 ----------

fn sanitize_data_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err("非法的数据名称".to_string());
    }
    Ok(())
}

#[tauri::command]
pub fn read_user_data(state: State<'_, AppState>, name: String) -> Result<Option<Value>, String> {
    sanitize_data_name(&name)?;
    let path = state.appdata_dir.join(format!("{}.json", name));
    if !path.exists() {
        return Ok(None);
    }
    match fs::read_to_string(&path) {
        Ok(content) => Ok(serde_json::from_str::<Value>(&content).ok()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub fn write_user_data(
    state: State<'_, AppState>,
    name: String,
    value: Value,
) -> Result<(), String> {
    sanitize_data_name(&name)?;
    let path = state.appdata_dir.join(format!("{}.json", name));
    write_json_file(&path, &value)
}

#[tauri::command]
pub fn write_binary_file(path: String, data_base64: String) -> Result<(), String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|e| e.to_string())?;
    if let Some(parent) = Path::new(&path).parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&path, bytes).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_file(path: String) -> Result<(), String> {
    match fs::remove_file(&path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub fn ensure_dir(path: String) -> Result<(), String> {
    fs::create_dir_all(&path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn read_image_data_url(path: String) -> Result<String, String> {
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    let extension = Path::new(&path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    let mime = match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        _ => "image/png",
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("data:{};base64,{}", mime, encoded))
}

#[tauri::command]
pub fn read_file_content(file_path: String) -> Result<String, String> {
    fs::read_to_string(&file_path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn write_file_content(file_path: String, content: String) -> Result<bool, String> {
    if let Some(parent) = Path::new(&file_path).parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&file_path, content).map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
pub fn list_files_in_dir(dir_path: String) -> Result<Vec<Value>, String> {
    let entries = fs::read_dir(&dir_path).map_err(|e| e.to_string())?;
    let mut files: Vec<(String, String)> = Vec::new();
    for entry in entries.flatten() {
        if let Ok(file_type) = entry.file_type() {
            if file_type.is_file() {
                let name = entry.file_name().to_string_lossy().to_string();
                let path = entry.path().to_string_lossy().to_string();
                files.push((name, path));
            }
        }
    }
    files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    Ok(files
        .into_iter()
        .map(|(name, path)| json!({ "name": name, "path": path }))
        .collect())
}

#[tauri::command]
pub async fn show_open_file_dialog(
    app: AppHandle,
    options: Option<Value>,
) -> Result<Option<String>, String> {
    let title = options
        .as_ref()
        .and_then(|o| o.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("选择文件")
        .to_string();
    let mut builder = app.dialog().file().set_title(title);
    if let Some(default_path) = options
        .as_ref()
        .and_then(|o| o.get("defaultPath"))
        .and_then(|v| v.as_str())
    {
        let path = PathBuf::from(default_path);
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().map(|p| p.to_path_buf()).unwrap_or_default()
        };
        if !dir.as_os_str().is_empty() {
            builder = builder.set_directory(dir);
        }
    }
    let custom_filters: Option<Vec<(String, Vec<String>)>> = options
        .as_ref()
        .and_then(|o| o.get("filters"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|filter| {
                    let name = filter.get("name").and_then(|v| v.as_str())?.to_string();
                    let extensions: Vec<String> = filter
                        .get("extensions")
                        .and_then(|v| v.as_array())
                        .map(|exts| {
                            exts.iter()
                                .filter_map(|e| e.as_str())
                                .map(|e| e.trim_start_matches('.').to_string())
                                .collect()
                        })
                        .unwrap_or_default();
                    if name.is_empty() || extensions.is_empty() {
                        None
                    } else {
                        Some((name, extensions))
                    }
                })
                .collect::<Vec<(String, Vec<String>)>>()
        })
        .filter(|filters| !filters.is_empty());
    if let Some(filters) = custom_filters {
        for (name, extensions) in filters {
            let refs: Vec<&str> = extensions.iter().map(|s| s.as_str()).collect();
            builder = builder.add_filter(name, &refs);
        }
    } else {
        builder = builder
            .add_filter(
                "文本文件",
                &[
                    "md", "txt", "json", "js", "ts", "vue", "html", "css", "less", "scss",
                    "yaml", "yml", "xml", "csv",
                ],
            )
            .add_filter("所有文件", &["*"]);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |file| {
        let _ = tx.send(file);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked
        .and_then(|file| file.into_path().ok())
        .map(|path| path.to_string_lossy().to_string()))
}

#[tauri::command]
pub async fn show_folder_dialog(
    app: AppHandle,
    options: Option<Value>,
) -> Result<Option<String>, String> {
    let title = options
        .as_ref()
        .and_then(|o| o.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("选择文件夹")
        .to_string();
    let builder = app.dialog().file().set_title(title);
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_folder(move |folder| {
        let _ = tx.send(folder);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked
        .and_then(|folder| folder.into_path().ok())
        .map(|path| path.to_string_lossy().to_string()))
}

// ---------- 备份 / 导入导出 ----------

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn empty_dir(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    fs::create_dir_all(path)
}

fn perform_backup(state: &AppState) -> bool {
    let backup_dir = state.user_data_dir.join("backup");
    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    if fs::create_dir_all(&backup_dir).is_err() {
        return false;
    }
    if copy_dir_all(&state.appdata_dir, &backup_dir).is_err() {
        return false;
    }
    state.set_setting("lastBackupTime", json!(state::now_ms()));
    true
}

pub fn auto_backup_tick(app: &AppHandle) {
    let state = app.state::<AppState>();
    if !state.setting_bool("autoBackup", false) {
        return;
    }
    let backup_dir = state.user_data_dir.join("backup");
    let has_backup = backup_dir.exists()
        && fs::read_dir(&backup_dir)
            .map(|mut dir| dir.next().is_some())
            .unwrap_or(false);
    let last_backup = state
        .settings
        .lock()
        .unwrap()
        .get("lastBackupTime")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let now = state::now_ms() as i64;
    let should_backup = !has_backup || last_backup == 0 || now - last_backup > 24 * 60 * 60 * 1000;
    if should_backup {
        perform_backup(&state);
    }
}

#[tauri::command]
pub async fn export_data(app: AppHandle, state: State<'_, AppState>) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("选择导出目标文件夹")
        .pick_folder(move |folder| {
            let _ = tx.send(folder);
        });
    let picked = rx.await.map_err(|e| e.to_string())?;
    let Some(folder) = picked.and_then(|f| f.into_path().ok()) else {
        return Ok(false);
    };
    let target = folder.join("schedule-pro-appdata");
    if let Err(error) = fs::create_dir_all(&target)
        .map_err(|e| e.to_string())
        .and_then(|_| copy_dir_all(&state.appdata_dir, &target).map_err(|e| e.to_string()))
    {
        eprintln!("[backup] export failed: {}", error);
        return Ok(false);
    }
    Ok(true)
}

#[tauri::command]
pub async fn import_data(app: AppHandle, state: State<'_, AppState>) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("选择导入源文件夹")
        .pick_folder(move |folder| {
            let _ = tx.send(folder);
        });
    let picked = rx.await.map_err(|e| e.to_string())?;
    let Some(source) = picked.and_then(|f| f.into_path().ok()) else {
        return Ok(false);
    };
    if let Err(error) = empty_dir(&state.appdata_dir)
        .map_err(|e| e.to_string())
        .and_then(|_| copy_dir_all(&source, &state.appdata_dir).map_err(|e| e.to_string()))
    {
        eprintln!("[backup] import failed: {}", error);
        return Ok(false);
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        handle.restart();
    });
    Ok(true)
}

#[tauri::command]
pub fn create_backup(state: State<'_, AppState>) -> bool {
    perform_backup(&state)
}

#[tauri::command]
pub fn restore_data(app: AppHandle, state: State<'_, AppState>) -> Value {
    let backup_dir = state.user_data_dir.join("backup");
    if !backup_dir.exists() {
        return json!({ "success": false, "message": "没有找到备份文件夹" });
    }
    let backup_has_files = fs::read_dir(&backup_dir)
        .map(|mut dir| dir.next().is_some())
        .unwrap_or(false);
    if !backup_has_files {
        return json!({ "success": false, "message": "备份文件夹为空" });
    }
    let current_settings = state.settings_snapshot();
    if let Err(error) = empty_dir(&state.appdata_dir)
        .map_err(|e| e.to_string())
        .and_then(|_| copy_dir_all(&backup_dir, &state.appdata_dir).map_err(|e| e.to_string()))
    {
        return json!({ "success": false, "message": format!("恢复数据失败: {}", error) });
    }
    // 与 Electron 版一致: 保留当前的备份时间与自动备份设置(其余设置沿用备份)
    let _ = write_json_file(&state.settings_path(), &current_settings);
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        handle.restart();
    });
    json!({ "success": true })
}

#[tauri::command]
pub fn check_backup_status(state: State<'_, AppState>) -> Value {
    let backup_dir = state.user_data_dir.join("backup");
    let has_backup = backup_dir.exists()
        && fs::read_dir(&backup_dir)
            .map(|mut dir| dir.next().is_some())
            .unwrap_or(false);
    let settings = state.settings.lock().unwrap();
    let last_backup = settings
        .get("lastBackupTime")
        .cloned()
        .unwrap_or(Value::Null);
    let auto_backup = settings
        .get("autoBackup")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    json!({
        "hasBackup": has_backup,
        "lastBackupTime": last_backup,
        "autoBackup": auto_backup,
    })
}

#[tauri::command]
pub fn set_auto_backup(state: State<'_, AppState>, enabled: bool) -> bool {
    state.set_setting("autoBackup", json!(enabled));
    true
}

#[tauri::command]
pub fn get_auto_backup(state: State<'_, AppState>) -> bool {
    state.setting_bool("autoBackup", false)
}

// ---------- 快捷键 ----------

#[tauri::command]
pub fn set_shortcut(app: AppHandle, window_name: String, key: Vec<String>) {
    windows::register_shortcut(&app, &key, &window_name);
}

#[tauri::command]
pub fn remove_shortcut(app: AppHandle, key: Vec<String>) {
    windows::unregister_shortcut(&app, &key);
}

// ---------- 窗口 / 菜单 ----------

#[tauri::command]
pub fn open_settings_window(app: AppHandle) {
    windows::open_settings_window(&app);
}

// ---------- 更新 ----------

#[tauri::command]
pub fn check_for_update(app: AppHandle) {
    crate::updater::check_for_update(app);
}

#[tauri::command]
pub fn install_cached_update(app: AppHandle, version: Option<String>) {
    crate::updater::install_cached_update(&app, version);
}

#[tauri::command]
pub fn open_release_page(app: AppHandle, version: Option<String>) {
    crate::updater::open_release_page(&app, version);
}

// ---------- MCP 服务 ----------

fn update_mcp_setting(state: &AppState, key: &str, value: Value) {
    {
        let mut settings = state.settings.lock().unwrap();
        if let Some(obj) = settings.as_object_mut() {
            let mcp = obj.entry("mcp").or_insert_with(|| json!({}));
            if !mcp.is_object() {
                *mcp = json!({});
            }
            if let Some(mcp_obj) = mcp.as_object_mut() {
                mcp_obj.insert(key.to_string(), value);
            }
        }
    }
    state.save_settings();
}

#[tauri::command]
pub fn get_mcp_status(state: State<'_, AppState>) -> Value {
    mcp_status(&state)
}

#[tauri::command]
pub async fn set_mcp_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<Value, String> {
    if enabled {
        let started = crate::mcp::start_mcp(&app);
        if started.get("running").and_then(|v| v.as_bool()) == Some(true) {
            update_mcp_setting(&state, "enabled", json!(true));
        }
    } else {
        crate::mcp::stop_mcp(&state);
        update_mcp_setting(&state, "enabled", json!(false));
    }
    let status = mcp_status(&state);
    emit_message(
        &app,
        json!({ "type": "mcpStatusChanged", "value": status }),
    );
    Ok(status)
}

#[tauri::command]
pub async fn set_mcp_strict_mention(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<Value, String> {
    update_mcp_setting(&state, "strictMention", json!(enabled));
    let running = state.mcp.lock().unwrap().running;
    if running {
        crate::mcp::stop_mcp(&state);
        crate::mcp::start_mcp(&app);
    }
    let status = mcp_status(&state);
    emit_message(
        &app,
        json!({ "type": "mcpStatusChanged", "value": status }),
    );
    Ok(status)
}



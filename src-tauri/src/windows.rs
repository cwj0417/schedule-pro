use crate::state::{
    broadcast_stickies, delete_sticky_config_and_file, emit_message, emit_message_to_window,
    ensure_id_in_stickies_config, first_line_title, persist_and_broadcast_stickies,
    read_json_file, to_top, AppState,
};
use serde_json::json;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{
    AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const STICKY_MIN_WIDTH: f64 = 400.0;
const STICKY_MIN_HEIGHT: f64 = 360.0;
const TIMER_WIDGET_SIZE: f64 = 168.0;
pub const WINDOW_CORNER_RADIUS: f64 = 10.0;

// Tauri 的无边框窗口在 macOS 上是直角, 这里给内容视图加圆角并让窗口背景透明, 还原 Electron 的窗口圆角
#[cfg(target_os = "macos")]
fn apply_rounded_corners(window: &WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    let Ok(ns_window) = window.ns_window() else {
        return;
    };
    let ns_window = ns_window as *mut AnyObject;
    unsafe {
        let _: () = msg_send![ns_window, setOpaque: Bool::NO];
        let Some(ns_color) = AnyClass::get(c"NSColor") else {
            return;
        };
        let clear: *mut AnyObject = msg_send![ns_color, clearColor];
        let _: () = msg_send![ns_window, setBackgroundColor: clear];
    }
    set_window_corner_radius(window, WINDOW_CORNER_RADIUS);
    unsafe {
        let _: () = msg_send![ns_window, invalidateShadow];
    }
}

#[cfg(not(target_os = "macos"))]
fn apply_rounded_corners(_window: &WebviewWindow) {}

#[cfg(target_os = "macos")]
pub fn set_window_corner_radius(window: &WebviewWindow, radius: f64) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    let Ok(ns_window) = window.ns_window() else {
        return;
    };
    let ns_window = ns_window as *mut AnyObject;
    unsafe {
        let content_view: *mut AnyObject = msg_send![ns_window, contentView];
        if content_view.is_null() {
            return;
        }
        let _: () = msg_send![content_view, setWantsLayer: Bool::YES];
        let layer: *mut AnyObject = msg_send![content_view, layer];
        if layer.is_null() {
            return;
        }
        let _: () = msg_send![layer, setCornerRadius: radius];
        let _: () = msg_send![layer, setMasksToBounds: Bool::YES];
        let _: () = msg_send![ns_window, invalidateShadow];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_window_corner_radius(_window: &WebviewWindow, _radius: f64) {}

#[cfg(target_os = "macos")]
fn set_window_opacity(window: &WebviewWindow, opacity: f64) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let Ok(ns_window) = window.ns_window() else {
        return;
    };
    unsafe {
        let _: () = msg_send![ns_window as *mut AnyObject, setAlphaValue: opacity];
    }
}

#[cfg(not(target_os = "macos"))]
fn set_window_opacity(_window: &WebviewWindow, _opacity: f64) {}

// 倒计时小球: 加入所有桌面空间 + 可显示在其他应用的全屏空间之上, 且自身不进入全屏
#[cfg(target_os = "macos")]
fn configure_timer_widget_window(window: &WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let Ok(ns_window) = window.ns_window() else {
        return;
    };
    let ns_window = ns_window as *mut AnyObject;
    unsafe {
        let current: usize = msg_send![ns_window, collectionBehavior];
        // NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary
        let next = current | 1 | (1 << 8);
        let _: () = msg_send![ns_window, setCollectionBehavior: next];
    }
}

#[cfg(not(target_os = "macos"))]
fn configure_timer_widget_window(_window: &WebviewWindow) {}

// 防止 macOS App Nap 在应用失焦时压制倒计时 tick 与通知
#[cfg(target_os = "macos")]
pub fn disable_app_nap() {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    unsafe {
        let Some(info_class) = AnyClass::get(c"NSProcessInfo") else {
            return;
        };
        let Some(str_class) = AnyClass::get(c"NSString") else {
            return;
        };
        let info: *mut AnyObject = msg_send![info_class, processInfo];
        if info.is_null() {
            return;
        }
        let reason: *mut AnyObject =
            msg_send![str_class, stringWithUTF8String: c"schedule-pro timers".as_ptr()];
        if reason.is_null() {
            return;
        }
        // NSActivityUserInitiatedAllowingIdleSystemSleep
        let activity: *mut AnyObject =
            msg_send![info, beginActivityWithOptions: 0x00FF_FFFFu64, reason: reason];
        if !activity.is_null() {
            // 故意保留到进程退出: 应用生命周期内维持防 App Nap 状态
            let _: *mut AnyObject = msg_send![activity, retain];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn disable_app_nap() {}

// 原生全局光标坐标(逻辑点, 左上角原点), 避免多显示器混合 DPI 下 Tao 坐标换算偏差
#[cfg(target_os = "macos")]
fn cursor_position_logical() -> Option<(f64, f64)> {
    #[repr(C)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventCreate(source: *const std::ffi::c_void) -> *mut std::ffi::c_void;
        fn CGEventGetLocation(event: *mut std::ffi::c_void) -> CGPoint;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const std::ffi::c_void);
    }
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return None;
        }
        let point = CGEventGetLocation(event);
        CFRelease(event as *const std::ffi::c_void);
        Some((point.x, point.y))
    }
}

#[cfg(not(target_os = "macos"))]
fn cursor_position_logical() -> Option<(f64, f64)> {
    None
}

pub fn create_main_window(app: &AppHandle, initial_route: Option<&str>) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window("main") {
        return Ok(window);
    }
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("schedule-pro")
        .inner_size(970.0, 552.0)
        .min_inner_size(970.0, 552.0)
        .decorations(false)
        .visible(false);
    if let Some(route) = initial_route {
        let route_literal = serde_json::to_string(route).unwrap_or_else(|_| "\"#/home\"".to_string());
        builder = builder.initialization_script(format!(
            "window.__INITIAL_ROUTE__ = {};",
            route_literal
        ));
    }
    let window = builder.build()?;
    apply_rounded_corners(&window);
    Ok(window)
}

pub fn focus_or_create_main(app: &AppHandle, route: &str) {
    if let Some(window) = app.get_webview_window("main") {
        let route_literal = serde_json::to_string(route).unwrap_or_else(|_| "\"#/home\"".to_string());
        let script = format!(
            "if (location.hash !== {0}) {{ location.hash = {0}; }}",
            route_literal
        );
        let _ = window.eval(&script);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    } else if let Ok(window) = create_main_window(app, Some(route)) {
        let _ = window.set_focus();
    }
}

// 点击 Dock 图标时尽量保持主窗口原有页面, 仅重新创建已关闭的主窗口
pub fn focus_or_create_main_preserve_route(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    } else if let Ok(window) = create_main_window(app, Some("#/home")) {
        let _ = window.set_focus();
    }
}

pub fn create_settings_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("settings") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let result = (|| -> tauri::Result<WebviewWindow> {
        let mut builder =
            WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("index.html".into()))
                .title("settings")
                .inner_size(700.0, 650.0)
                .decorations(false)
                .visible(false);
        // 与原 Electron 版一致: 作为主窗口的子窗口, 保持层级并随主窗口关闭
        if let Some(main) = app.get_webview_window("main") {
            builder = builder.parent(&main)?;
        }
        builder.build()
    })();
    match result {
        Ok(window) => apply_rounded_corners(&window),
        Err(error) => eprintln!("[window] create settings failed: {}", error),
    }
}

pub fn create_timer_widget(app: &AppHandle) {
    if app.get_webview_window("timer-widget").is_some() {
        return;
    }
    let (x, y) = match app.primary_monitor() {
        Ok(Some(monitor)) => {
            let scale = monitor.scale_factor();
            let work = monitor.work_area();
            let logical_x = work.position.x as f64 / scale;
            let logical_y = work.position.y as f64 / scale;
            let logical_w = work.size.width as f64 / scale;
            (
                logical_x + logical_w - TIMER_WIDGET_SIZE - 24.0,
                logical_y + 24.0,
            )
        }
        _ => (100.0, 100.0),
    };
    // 透明无边框置顶小球: visible(true) + focused(false) 走 orderFront, 不会抢走当前应用焦点
    let result = WebviewWindowBuilder::new(app, "timer-widget", WebviewUrl::App("index.html".into()))
        .title("schedule-pro")
        .inner_size(TIMER_WIDGET_SIZE, TIMER_WIDGET_SIZE)
        .position(x, y)
        .decorations(false)
        .transparent(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .shadow(false)
        .focused(false)
        .visible(true)
        .visible_on_all_workspaces(true)
        .build();
    match result {
        Ok(window) => {
            let _ = window.set_always_on_top(true);
            let _ = window.set_visible_on_all_workspaces(true);
            configure_timer_widget_window(&window);
        }
        Err(error) => {
            eprintln!("[window] create timer widget failed: {}", error);
        }
    }
}

pub fn close_timer_widget(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("timer-widget") {
        let _ = window.close();
    }
}

pub fn open_settings_window(app: &AppHandle) {
    // 首页设置入口: 已打开时聚焦并通知设置页刷新文件模式区域(原 Electron openSettingsWindow 行为)
    if let Some(window) = app.get_webview_window("settings") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        emit_message_to_window(app, "settings", json!({ "type": "reloadFileModeSettings" }));
        return;
    }
    create_settings_window(app);
}

// ---------- 便签窗口 ----------

pub fn create_sticky_new(app: &AppHandle, state: &AppState) {
    let id = crate::state::now_ms();
    ensure_id_in_stickies_config(state, id);
    persist_and_broadcast_stickies(app, state);
    create_sticky_window(app, state, id);
}

pub fn open_sticky(app: &AppHandle, state: &AppState, id: u64) {
    let label = format!("sticky-{}", id);
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    ensure_id_in_stickies_config(state, id);
    let changed = {
        let mut map = state.stickies.lock().unwrap();
        if let Some(conf) = map.get_mut(&id.to_string()) {
            if conf.get("expended").and_then(|v| v.as_bool()) != Some(true) {
                conf["expended"] = json!(true);
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if changed {
        persist_and_broadcast_stickies(app, state);
    }
    create_sticky_window(app, state, id);
}

pub fn create_sticky_window(app: &AppHandle, state: &AppState, id: u64) {
    let label = format!("sticky-{}", id);
    if app.get_webview_window(&label).is_some() {
        return;
    }
    let changed = ensure_id_in_stickies_config(state, id);
    if changed {
        broadcast_stickies(app, state);
    }
    let (width, height, x, y, expanded) = {
        let map = state.stickies.lock().unwrap();
        let Some(conf) = map.get(&id.to_string()) else {
            return;
        };
        let width = conf
            .get("width")
            .and_then(|v| v.as_f64())
            .unwrap_or(STICKY_MIN_WIDTH)
            .max(STICKY_MIN_WIDTH);
        let height = conf
            .get("height")
            .and_then(|v| v.as_f64())
            .unwrap_or(STICKY_MIN_HEIGHT)
            .max(STICKY_MIN_HEIGHT);
        let x = conf.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = conf.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let expanded = conf.get("expended").and_then(|v| v.as_bool()).unwrap_or(true);
        (width, height, x, y, expanded)
    };
    if !expanded {
        return;
    }

    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into()))
        .title("schedule-pro")
        .inner_size(width, height)
        .position(x, y)
        .min_inner_size(STICKY_MIN_WIDTH, STICKY_MIN_HEIGHT)
        .decorations(false)
        .visible(false);
    // 非 macOS 没有 NSWindow alphaValue, 用透明窗口 + 渲染层 CSS opacity 模拟
    #[cfg(not(target_os = "macos"))]
    let builder = builder.transparent(true);
    let result = builder.build();
    let window = match result {
        Ok(window) => {
            apply_rounded_corners(&window);
            window
        }
        Err(error) => {
            eprintln!("[window] create sticky {} failed: {}", id, error);
            return;
        }
    };

    let app_handle = app.clone();
    window.on_window_event(move |event| {
        match event {
            WindowEvent::Moved(position) => {
                if let Some(win) = app_handle.get_webview_window(&label) {
                    if let Ok(scale) = win.scale_factor() {
                        let state = app_handle.state::<AppState>();
                        {
                            let mut map = state.stickies.lock().unwrap();
                            if let Some(conf) = map.get_mut(&id.to_string()) {
                                conf["x"] = json!(position.x as f64 / scale);
                                conf["y"] = json!(position.y as f64 / scale);
                            }
                        }
                        schedule_sticky_persist(&app_handle, id);
                    }
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(win) = app_handle.get_webview_window(&label) {
                    if let Ok(scale) = win.scale_factor() {
                        let state = app_handle.state::<AppState>();
                        {
                            let mut map = state.stickies.lock().unwrap();
                            if let Some(conf) = map.get_mut(&id.to_string()) {
                                conf["width"] = json!(size.width as f64 / scale);
                                conf["height"] = json!(size.height as f64 / scale);
                            }
                        }
                        schedule_sticky_persist(&app_handle, id);
                    }
                }
            }
            WindowEvent::Focused(focused) => {
                let value = if *focused { json!(id) } else { serde_json::Value::Null };
                emit_message(&app_handle, json!({ "type": "activesticky", "value": value }));
            }
            WindowEvent::Destroyed => {
                let state = app_handle.state::<AppState>();
                if state.is_quitting.load(Ordering::SeqCst) {
                    return;
                }
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    handle_sticky_destroyed(&handle, id);
                });
            }
            _ => {}
        }
    });
}

fn schedule_sticky_persist(app: &AppHandle, id: u64) {
    let state = app.state::<AppState>();
    let key = id.to_string();
    let generation = {
        let mut gens = state.sticky_gen.lock().unwrap();
        let entry = gens.entry(key.clone()).or_insert(0);
        *entry += 1;
        *entry
    };
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let state = handle.state::<AppState>();
        let current = state
            .sticky_gen
            .lock()
            .unwrap()
            .get(&key)
            .copied()
            .unwrap_or(0);
        if current != generation {
            return;
        }
        if let Some(win) = handle.get_webview_window(&format!("sticky-{}", id)) {
            if let Ok(scale) = win.scale_factor() {
                if let (Ok(pos), Ok(size)) = (win.outer_position(), win.outer_size()) {
                    let mut map = state.stickies.lock().unwrap();
                    if let Some(conf) = map.get_mut(&key) {
                        conf["x"] = json!(pos.x as f64 / scale);
                        conf["y"] = json!(pos.y as f64 / scale);
                        conf["width"] = json!(size.width as f64 / scale);
                        conf["height"] = json!(size.height as f64 / scale);
                    }
                }
            }
        }
        persist_and_broadcast_stickies(&handle, &state);
    });
}

fn handle_sticky_destroyed(app: &AppHandle, id: u64) {
    let state = app.state::<AppState>();
    if state.is_quitting.load(Ordering::SeqCst) {
        return;
    }
    let key = id.to_string();
    state
        .simple_fullscreen
        .lock()
        .unwrap()
        .remove(&format!("sticky-{}", id));
    let mut map = state.stickies.lock().unwrap();
    let Some(conf) = map.get_mut(&key) else {
        return;
    };
    let title = conf
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !title.is_empty() {
        conf["expended"] = json!(false);
        drop(map);
        persist_and_broadcast_stickies(app, &state);
        emit_message(app, json!({ "type": "activesticky", "value": null }));
    } else {
        map.remove(&key);
        drop(map);
        persist_and_broadcast_stickies(app, &state);
        let _ = fs::remove_file(state.appdata_dir.join(format!("sticky{}.json", id)));
        emit_message(app, json!({ "type": "activesticky", "value": null }));
    }
}

pub fn remove_sticky(app: &AppHandle, state: &AppState, id: u64) {
    let label = format!("sticky-{}", id);
    if let Some(window) = app.get_webview_window(&label) {
        // 清空标题后关闭, 让关闭事件走"无标题便签"清理分支
        {
            let mut map = state.stickies.lock().unwrap();
            if let Some(conf) = map.get_mut(&id.to_string()) {
                conf["title"] = json!("");
            }
        }
        state.save_stickies();
        let _ = window.close();
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let state = handle.state::<AppState>();
            let exists = state.stickies.lock().unwrap().contains_key(&id.to_string());
            if exists {
                delete_sticky_config_and_file(&handle, &state, id);
            }
        });
    } else {
        delete_sticky_config_and_file(app, state, id);
    }
}

pub fn delete_sticky_by_id(app: &AppHandle, state: &AppState, id: u64) -> bool {
    let exists = state.stickies.lock().unwrap().contains_key(&id.to_string());
    if !exists {
        return false;
    }
    remove_sticky(app, state, id);
    true
}

pub fn open_stickies(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(entries) = fs::read_dir(&state.appdata_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(rest) = name.strip_prefix("sticky") {
            if let Some(id_part) = rest.strip_suffix(".json") {
                if id_part.len() == 13 && id_part.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(id) = id_part.parse::<u64>() {
                        create_sticky_window(app, &state, id);
                    }
                }
            }
        }
    }
}

pub fn switch_to_sticky(app: &AppHandle, next: bool) {
    let state = app.state::<AppState>();
    let keys: Vec<u64> = {
        let items = crate::state::stickies_array(&state);
        items
            .iter()
            .filter_map(|item| {
                let id_str = item.get("id").and_then(|v| v.as_str())?;
                let id = id_str.parse::<u64>().ok()?;
                if app.get_webview_window(&format!("sticky-{}", id)).is_some() {
                    Some(id)
                } else {
                    None
                }
            })
            .collect()
    };
    if keys.is_empty() {
        return;
    }
    let focused_index = keys.iter().position(|id| {
        app.get_webview_window(&format!("sticky-{}", id))
            .map(|win| win.is_focused().unwrap_or(false))
            .unwrap_or(false)
    });
    let index = match focused_index {
        None => {
            if next {
                0
            } else {
                keys.len() - 1
            }
        }
        Some(current) => {
            if next {
                (current + 1) % keys.len()
            } else if current == 0 {
                keys.len() - 1
            } else {
                current - 1
            }
        }
    };
    if let Some(window) = app.get_webview_window(&format!("sticky-{}", keys[index])) {
        let _ = window.set_focus();
    }
}

// 透明模式: 鼠标在可交互区域(标题栏与打开的弹层)时允许交互, 其余区域鼠标穿透
pub fn set_window_transparent(app: &AppHandle, window: &WebviewWindow, is_transparent: bool) {
    let label = window.label().to_string();
    // 用原生窗口透明度(等价 Electron 的 setOpacity), 避免 CSS opacity 叠在 WebView 白底上发灰
    let opacity_window = window.clone();
    let opacity = if is_transparent { 0.7 } else { 1.0 };
    let _ = window.run_on_main_thread(move || {
        set_window_opacity(&opacity_window, opacity);
    });
    let state = app.state::<AppState>();
    let generation = {
        let mut gens = state.transparent_gen.lock().unwrap();
        let entry = gens.entry(label.clone()).or_insert(0);
        *entry += 1;
        *entry
    };
    if !is_transparent {
        state.transparent_regions.lock().unwrap().remove(&label);
        let _ = window.set_ignore_cursor_events(false);
        return;
    }
    // 清掉上一次透明状态残留的区域, 等渲染层重新上报前先使用默认标题栏区域
    state.transparent_regions.lock().unwrap().remove(&label);
    let handle = app.clone();
    let win = window.clone();
    tauri::async_runtime::spawn(async move {
        let mut last_ignore: Option<bool> = None;
        loop {
            if handle.get_webview_window(&label).is_none() {
                break;
            }
            let regions = {
                let state = handle.state::<AppState>();
                let current = state
                    .transparent_gen
                    .lock()
                    .unwrap()
                    .get(&label)
                    .copied()
                    .unwrap_or(0);
                if current != generation {
                    break;
                }
                let current_regions = state.transparent_regions.lock().unwrap().get(&label).cloned();
                current_regions
            };
            let scale = win.scale_factor().unwrap_or(1.0);
            let cursor = cursor_position_logical().or_else(|| {
                win.cursor_position()
                    .ok()
                    .map(|c| (c.x / scale, c.y / scale))
            });
            let interactive = match (cursor, win.inner_position(), win.inner_size()) {
                (Some((cx, cy)), Ok(position), Ok(size)) => {
                    let left = position.x as f64 / scale;
                    let top = position.y as f64 / scale;
                    let width = size.width as f64 / scale;
                    let rel_x = cx - left;
                    let rel_y = cy - top;
                    match regions.as_deref().filter(|r| !r.is_empty()) {
                        Some(regions) => regions.iter().any(|r| {
                            rel_x >= r[0]
                                && rel_x <= r[0] + r[2]
                                && rel_y >= r[1]
                                && rel_y <= r[1] + r[3]
                        }),
                        // 渲染层尚未上报区域时, 至少保留顶部标题栏可交互
                        None => rel_x >= 0.0 && rel_x <= width && rel_y >= 0.0 && rel_y <= 40.0,
                    }
                }
                _ => false,
            };
            let should_ignore = !interactive;
            if last_ignore != Some(should_ignore) {
                let _ = win.set_ignore_cursor_events(should_ignore);
                last_ignore = Some(should_ignore);
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    });
}

// ---------- 菜单 ----------

pub fn setup_menu(app: &AppHandle) -> tauri::Result<()> {
    let settings_item = MenuItem::with_id(app, "settings", "settings", true, Some("CmdOrCtrl+,"))?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 schedule-pro", true, Some("CmdOrCtrl+Q"))?;
    let about_item = PredefinedMenuItem::about(app, Some("关于 schedule-pro"), None)?;
    let services_item = PredefinedMenuItem::services(app, Some("服务"))?;
    let hide_item = PredefinedMenuItem::hide(app, Some("隐藏 schedule-pro"))?;
    let hide_others_item = PredefinedMenuItem::hide_others(app, Some("隐藏其他"))?;
    let show_all_item = PredefinedMenuItem::show_all(app, Some("显示全部"))?;
    let separator = PredefinedMenuItem::separator(app)?;
    let separator2 = PredefinedMenuItem::separator(app)?;
    let separator3 = PredefinedMenuItem::separator(app)?;
    let separator4 = PredefinedMenuItem::separator(app)?;

    let app_menu = Submenu::with_items(
        app,
        "schedule-pro",
        true,
        &[
            &about_item,
            &separator,
            &settings_item,
            &separator2,
            &services_item,
            &separator3,
            &hide_item,
            &hide_others_item,
            &show_all_item,
            &separator4,
            &quit_item,
        ],
    )?;

    let prev_sticky = MenuItem::with_id(
        app,
        "prev_sticky",
        "find prev active sticky",
        true,
        Some("CmdOrCtrl+["),
    )?;
    let next_sticky = MenuItem::with_id(
        app,
        "next_sticky",
        "find next active sticky",
        true,
        Some("CmdOrCtrl+]"),
    )?;
    let new_sticky = MenuItem::with_id(
        app,
        "new_sticky",
        "create stickies",
        true,
        Some("CmdOrCtrl+N"),
    )?;
    let home_item = MenuItem::with_id(
        app,
        "home",
        "goto homepage",
        true,
        Some("CmdOrCtrl+Shift+H"),
    )?;
    let check_update = MenuItem::with_id(app, "check_update", "check for updates", true, None::<&str>)?;
    let devtools_item = MenuItem::with_id(
        app,
        "devtools",
        "toggleDevTools",
        true,
        Some("CmdOrCtrl+Alt+I"),
    )?;
    let close_item = MenuItem::with_id(app, "close_window", "关闭窗口", true, Some("CmdOrCtrl+W"))?;
    let sep_file1 = PredefinedMenuItem::separator(app)?;
    let sep_file2 = PredefinedMenuItem::separator(app)?;

    let file_menu = Submenu::with_items(
        app,
        "File",
        true,
        &[
            &prev_sticky,
            &next_sticky,
            &new_sticky,
            &devtools_item,
            &close_item,
            &sep_file1,
            &check_update,
            &sep_file2,
            &home_item,
        ],
    )?;

    let undo = PredefinedMenuItem::undo(app, Some("撤销"))?;
    let redo = PredefinedMenuItem::redo(app, Some("重做"))?;
    let sep_edit1 = PredefinedMenuItem::separator(app)?;
    let cut = PredefinedMenuItem::cut(app, Some("剪切"))?;
    let copy = PredefinedMenuItem::copy(app, Some("拷贝"))?;
    let paste = PredefinedMenuItem::paste(app, Some("粘贴"))?;
    let select_all = PredefinedMenuItem::select_all(app, Some("全选"))?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[&undo, &redo, &sep_edit1, &cut, &copy, &paste, &select_all],
    )?;

    let minimize = PredefinedMenuItem::minimize(app, Some("最小化"))?;
    let maximize = PredefinedMenuItem::maximize(app, Some("缩放"))?;
    let fullscreen = PredefinedMenuItem::fullscreen(app, Some("切换全屏"))?;
    let window_menu =
        Submenu::with_items(app, "Window", true, &[&minimize, &maximize, &fullscreen])?;

    let menu = Menu::with_items(app, &[&app_menu, &file_menu, &edit_menu, &window_menu])?;
    app.set_menu(menu)?;

    app.on_menu_event(move |app_handle, event| match event.id().as_ref() {
        "settings" => create_settings_window(app_handle),
        "quit" => {
            let state = app_handle.state::<AppState>();
            state.is_quitting.store(true, Ordering::SeqCst);
            app_handle.exit(0);
        }
        "prev_sticky" => switch_to_sticky(app_handle, false),
        "next_sticky" => switch_to_sticky(app_handle, true),
        "new_sticky" => {
            let state = app_handle.state::<AppState>();
            create_sticky_new(app_handle, &state);
        }
        "home" => focus_or_create_main(app_handle, "#/home"),
        "check_update" => crate::updater::check_for_update(app_handle.clone()),
        "devtools" => {
            let focused = app_handle
                .webview_windows()
                .into_iter()
                .find(|(_, window)| window.is_focused().unwrap_or(false))
                .map(|(_, window)| window)
                .or_else(|| app_handle.get_webview_window("main"));
            if let Some(window) = focused {
                if window.is_devtools_open() {
                    window.close_devtools();
                } else {
                    window.open_devtools();
                }
            }
        }
        "close_window" => {
            // 无边框窗口没有原生关闭按钮, 预定义 close 不生效, 这里直接关闭当前聚焦窗口
            if let Some((_, window)) = app_handle
                .webview_windows()
                .into_iter()
                .find(|(_, window)| window.is_focused().unwrap_or(false))
            {
                let _ = window.close();
            }
        }
        "close_timer_widget" => close_timer_widget(app_handle),
        _ => {}
    });
    Ok(())
}

// ---------- 全局快捷键 ----------

const SHORTCUT_DEFAULTS: [(&str, [&str; 3]); 5] = [
    ("timer", ["metaKey", "shiftKey", "i"]),
    ("schedule", ["metaKey", "shiftKey", "j"]),
    ("inspiration", ["metaKey", "shiftKey", "l"]),
    ("stickiesList", ["metaKey", "shiftKey", "k"]),
    ("main", ["metaKey", "shiftKey", "h"]),
];

pub fn keys_to_accelerator(keys: &[String]) -> Option<String> {
    let mut modifiers: Vec<&str> = Vec::new();
    let mut main_key: Option<String> = None;
    for key in keys {
        match key.as_str() {
            "metaKey" => modifiers.push("Command"),
            "ctrlKey" => modifiers.push("Control"),
            "altKey" => modifiers.push("Alt"),
            "shiftKey" => modifiers.push("Shift"),
            "" => {}
            other => main_key = Some(other.to_uppercase()),
        }
    }
    let main_key = main_key?;
    if modifiers.is_empty() {
        Some(main_key)
    } else {
        Some(format!("{}+{}", modifiers.join("+"), main_key))
    }
}

pub fn register_shortcut(app: &AppHandle, keys: &[String], window_name: &str) {
    let Some(accelerator) = keys_to_accelerator(keys) else {
        return;
    };
    let handle = app.clone();
    let target = window_name.to_string();
    let result = app
        .global_shortcut()
        .on_shortcut(accelerator.as_str(), move |_app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                handle_shortcut(&handle, &target);
            }
        });
    if let Err(error) = result {
        eprintln!("[shortcut] register failed {} -> {}: {}", accelerator, window_name, error);
    }
}

pub fn unregister_shortcut(app: &AppHandle, keys: &[String]) {
    if keys.is_empty() {
        return;
    }
    if let Some(accelerator) = keys_to_accelerator(keys) {
        let _ = app.global_shortcut().unregister(accelerator.as_str());
    }
}

pub fn register_initial_shortcuts(app: &AppHandle) {
    let state = app.state::<AppState>();
    let shortcuts = read_json_file(&state.data_file("shortcuts"), json!({}));
    for (name, defaults) in SHORTCUT_DEFAULTS {
        let keys: Vec<String> = shortcuts
            .get(name)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(|s| s.to_string()))
                    .collect::<Vec<String>>()
            })
            .filter(|keys| !keys.is_empty())
            .unwrap_or_else(|| defaults.iter().map(|s| s.to_string()).collect());
        register_shortcut(app, &keys, name);
    }
}

pub fn handle_shortcut(app: &AppHandle, window_name: &str) {
    match window_name {
        "main" => {
            let mut sticky_windows: Vec<WebviewWindow> = app
                .webview_windows()
                .into_iter()
                .filter(|(label, _)| label.starts_with("sticky-"))
                .map(|(_, window)| window)
                .collect();
            sticky_windows.sort_by_key(|window| window.label().to_string());
            for window in sticky_windows {
                let _ = window.set_focus();
            }
            focus_or_create_main(app, "#/home");
        }
        "timer" => focus_or_create_main(app, "#/timer"),
        "schedule" => focus_or_create_main(app, "#/schedule"),
        "inspiration" => focus_or_create_main(app, "#/inspiration"),
        "stickiesList" => focus_or_create_main(app, "#/stickies-list"),
        _ => {}
    }
}

pub fn show_current_window(window: &WebviewWindow) {
    if window.label() == "timer-widget" {
        // 小球窗口创建时即显示且不抢焦点, 这里不再调用 show 以免激活应用
        return;
    }
    let _ = window.show();
    if !window.label().starts_with("sticky-") {
        // 便签只 show(): makeKeyAndOrderFront 不激活应用, 避免 MCP 后台创建便签时抢走其他应用焦点
        let _ = window.set_focus();
    }
}

pub fn apply_title(app: &AppHandle, state: &AppState, key: &str, val: &str) -> Option<(i64, i64)> {
    let mut map = state.stickies.lock().unwrap();
    let conf = map.get_mut(key)?;
    let title = if val.starts_with("[file]") {
        val.to_string()
    } else {
        first_line_title(val)
    };
    let now = crate::state::now_ms() as i64;
    conf["title"] = json!(title);
    conf["updatedAt"] = json!(now);
    let created = conf
        .get("createdAt")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| key.parse::<i64>().unwrap_or(now));
    drop(map);
    persist_and_broadcast_stickies(app, state);
    Some((created, now))
}

pub fn sticky_meta(state: &AppState, id: &str) -> Option<serde_json::Value> {
    let map = state.stickies.lock().unwrap();
    let conf = map.get(id)?;
    let created = conf
        .get("createdAt")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| id.parse::<i64>().unwrap_or(0));
    let updated = conf
        .get("updatedAt")
        .and_then(|v| v.as_i64())
        .unwrap_or(created);
    Some(json!({
        "createdAt": created,
        "updatedAt": updated,
        "fromMcp": conf.get("fromMcp").and_then(|v| v.as_bool()).unwrap_or(false),
        "backgroundColor": conf.get("backgroundColor").cloned().unwrap_or(json!("9")),
    }))
}

pub fn sticky_content_list(app: &AppHandle, state: &AppState) -> Vec<serde_json::Value> {
    let _ = app;
    let items = crate::state::stickies_array(state);
    items
        .into_iter()
        .map(|item| {
            let id_str = item.get("id").and_then(|v| v.as_str()).unwrap_or("0").to_string();
            let id = id_str.parse::<u64>().unwrap_or(0);
            let created = item
                .get("createdAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(id as i64);
            let updated = item
                .get("updatedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(created);
            json!({
                "id": id,
                "title": item.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                "content": crate::state::read_sticky_content(state, id).unwrap_or_default(),
                "backgroundColor": item.get("backgroundColor").cloned().unwrap_or(json!("9")),
                "order": item.get("order").cloned().unwrap_or(json!(0)),
                "expended": item.get("expended").and_then(|v| v.as_bool()).unwrap_or(false),
                "createdAt": created,
                "updatedAt": updated,
                "fromMcp": item.get("fromMcp").and_then(|v| v.as_bool()).unwrap_or(false),
            })
        })
        .collect()
}

pub fn ensure_file_path_in_settings(state: &AppState, file_path: &str) -> bool {
    {
        let mut settings = state.file_mode.lock().unwrap();
        if !settings.is_object() {
            *settings = json!({ "paths": {} });
        }
        let paths = settings
            .as_object_mut()
            .unwrap()
            .entry("paths")
            .or_insert_with(|| json!({}));
        if let Some(obj) = paths.as_object_mut() {
            if !obj.contains_key(file_path) {
                obj.insert(file_path.to_string(), json!([]));
            }
        }
    }
    state.save_file_mode();
    true
}

pub fn file_mode_paths(state: &AppState) -> serde_json::Value {
    let settings = state.file_mode.lock().unwrap();
    settings.get("paths").cloned().unwrap_or_else(|| json!({}))
}

pub fn set_file_mode_paths(state: &AppState, paths: serde_json::Value) {
    {
        let mut settings = state.file_mode.lock().unwrap();
        *settings = json!({ "paths": paths });
    }
    state.save_file_mode();
}

pub fn change_sticky_color(app: &AppHandle, state: &AppState, sticky_id: &str, color: &str) {
    {
        let mut map = state.stickies.lock().unwrap();
        if let Some(conf) = map.get_mut(sticky_id) {
            conf["backgroundColor"] = json!(color);
        }
    }
    persist_and_broadcast_stickies(app, state);
    if let Ok(id) = sticky_id.parse::<u64>() {
        emit_message_to_window(
            app,
            &format!("sticky-{}", id),
            json!({ "type": "changebg", "value": color }),
        );
    }
}

pub fn to_top_and_broadcast(app: &AppHandle, state: &AppState, id: u64) {
    if to_top(state, id) {
        broadcast_stickies(app, state);
    }
}

pub fn resize_sticky_for_file_mode(window: &WebviewWindow, is_file_mode: bool) {
    let Ok(scale) = window.scale_factor() else {
        return;
    };
    let Ok(size) = window.inner_size() else {
        return;
    };
    let width = size.width as f64 / scale;
    let height = size.height as f64 / scale;
    if is_file_mode {
        if width < 700.0 {
            let _ = window.set_size(tauri::LogicalSize::new(700.0, height.max(500.0)));
        }
    } else if width > STICKY_MIN_WIDTH {
        let _ = window.set_size(tauri::LogicalSize::new(STICKY_MIN_WIDTH, STICKY_MIN_HEIGHT));
    }
}



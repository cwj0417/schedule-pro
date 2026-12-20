use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, EventTarget, Manager};

pub const MCP_PORT: u16 = 7243;

#[derive(Clone, Serialize, Deserialize)]
pub struct TimerItem {
    pub id: u64,
    #[serde(rename = "createTime")]
    pub create_time: u64,
    pub cd: f64,
    pub content: String,
    pub end: u64,
    #[serde(rename = "fromMcp", skip_serializing_if = "Option::is_none")]
    pub from_mcp: Option<bool>,
}

#[derive(Default)]
pub struct UpdateState {
    pub checking: bool,
    pub downloading: bool,
    pub latest_version: Option<String>,
    pub zip_path: Option<PathBuf>,
    pub release_notes_html: Option<String>,
    pub release_date: Option<String>,
    pub downloaded: bool,
}

#[derive(Default)]
pub struct McpRuntime {
    pub running: bool,
    pub error: String,
    pub stop: Option<Arc<AtomicBool>>,
    pub thread: Option<std::thread::JoinHandle<()>>,
}

pub struct AppState {
    pub user_data_dir: PathBuf,
    pub appdata_dir: PathBuf,
    pub settings: Mutex<Value>,
    pub stickies: Mutex<Map<String, Value>>,
    pub file_mode: Mutex<Value>,
    pub timers: Mutex<Vec<TimerItem>>,
    pub mcp: Mutex<McpRuntime>,
    pub is_quitting: AtomicBool,
    pub sticky_gen: Mutex<HashMap<String, u64>>,
    pub transparent_gen: Mutex<HashMap<String, u64>>,
    pub transparent_regions: Mutex<HashMap<String, Vec<[f64; 4]>>>,
    pub simple_fullscreen: Mutex<HashSet<String>>,
    pub update: Mutex<UpdateState>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn read_json_file(path: &PathBuf, fallback: Value) -> Value {
    match fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or(fallback),
        Err(_) => fallback,
    }
}

pub fn write_json_file(path: &PathBuf, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let content = serde_json::to_string(value).map_err(|e| e.to_string())?;
    fs::write(path, content).map_err(|e| e.to_string())
}

pub fn default_settings() -> Value {
    json!({
        "theme": "system",
        "autoBackup": true,
        "lastBackupTime": null,
        "homeSections": {
            "schedule": true,
            "timer": true,
            "inspiration": true,
            "sticky": true
        },
        "searchHint": true,
        "wordWrap": true,
        "mcp": {
            "enabled": false,
            "strictMention": false
        }
    })
}

pub fn init_state(app: &AppHandle) -> Result<AppState, String> {
    let data_dir = app.path().data_dir().map_err(|e| e.to_string())?;
    // 与 Electron 版保持一致: ~/Library/Application Support/schedule-pro, 直接兼容旧数据
    let user_data_dir = data_dir.join("schedule-pro");
    let appdata_dir = user_data_dir.join("appdata");
    fs::create_dir_all(&appdata_dir).map_err(|e| e.to_string())?;

    // settings.json: 用默认值补齐缺失字段, 已有字段保持不变
    let settings_path = appdata_dir.join("settings.json");
    let loaded = read_json_file(&settings_path, json!({}));
    let mut settings = default_settings();
    if let Some(obj) = loaded.as_object() {
        if let Some(target) = settings.as_object_mut() {
            for (key, value) in obj {
                target.insert(key.clone(), value.clone());
            }
        }
    }
    if !settings_path.exists() {
        let _ = write_json_file(&settings_path, &settings);
    }

    // stickiesConfig.json
    let stickies_path = appdata_dir.join("stickiesConfig.json");
    let loaded_stickies = read_json_file(&stickies_path, json!({}));
    let mut stickies = loaded_stickies.as_object().cloned().unwrap_or_default();
    let mut stickies_changed = false;
    for (key, value) in stickies.iter_mut() {
        let id = key.parse::<u64>().unwrap_or(0);
        if let Some(conf) = value.as_object_mut() {
            let created = conf.get("createdAt").and_then(|v| v.as_i64()).unwrap_or(0);
            if created == 0 && id > 0 {
                conf.insert("createdAt".into(), json!(id as i64));
                stickies_changed = true;
            }
            let updated = conf.get("updatedAt").and_then(|v| v.as_i64()).unwrap_or(0);
            if updated == 0 {
                let mut updated_at = conf
                    .get("createdAt")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(id as i64);
                if let Ok(meta) = fs::metadata(appdata_dir.join(format!("sticky{}.json", id))) {
                    if let Ok(mtime) = meta.modified() {
                        if let Ok(dur) = mtime.duration_since(UNIX_EPOCH) {
                            updated_at = updated_at.max(dur.as_millis() as i64);
                        }
                    }
                }
                conf.insert("updatedAt".into(), json!(updated_at));
                stickies_changed = true;
            }
        }
    }
    if stickies_changed || !stickies_path.exists() {
        let _ = write_json_file(&stickies_path, &Value::Object(stickies.clone()));
    }

    // fileModeSettings.json
    let file_mode_path = appdata_dir.join("fileModeSettings.json");
    let mut file_mode = read_json_file(&file_mode_path, json!({ "paths": {} }));
    if !file_mode.is_object() {
        file_mode = json!({ "paths": {} });
    }
    if !file_mode.get("paths").map(|v| v.is_object()).unwrap_or(false) {
        file_mode["paths"] = json!({});
    }
    if !file_mode_path.exists() {
        let _ = write_json_file(&file_mode_path, &file_mode);
    }

    Ok(AppState {
        user_data_dir,
        appdata_dir,
        settings: Mutex::new(settings),
        stickies: Mutex::new(stickies),
        file_mode: Mutex::new(file_mode),
        timers: Mutex::new(Vec::new()),
        mcp: Mutex::new(McpRuntime::default()),
        is_quitting: AtomicBool::new(false),
        sticky_gen: Mutex::new(HashMap::new()),
        transparent_gen: Mutex::new(HashMap::new()),
        transparent_regions: Mutex::new(HashMap::new()),
        simple_fullscreen: Mutex::new(HashSet::new()),
        update: Mutex::new(UpdateState::default()),
    })
}

impl AppState {
    pub fn settings_path(&self) -> PathBuf {
        self.appdata_dir.join("settings.json")
    }

    pub fn data_file(&self, name: &str) -> PathBuf {
        self.appdata_dir.join(format!("{}.json", name))
    }

    pub fn settings_snapshot(&self) -> Value {
        self.settings.lock().unwrap().clone()
    }

    pub fn save_settings(&self) {
        let snapshot = self.settings_snapshot();
        let _ = write_json_file(&self.settings_path(), &snapshot);
    }

    pub fn set_setting(&self, key: &str, value: Value) {
        {
            let mut settings = self.settings.lock().unwrap();
            if !settings.is_object() {
                *settings = default_settings();
            }
            if let Some(obj) = settings.as_object_mut() {
                obj.insert(key.to_string(), value);
            }
        }
        self.save_settings();
    }

    pub fn setting_string(&self, key: &str, default: &str) -> String {
        self.settings
            .lock()
            .unwrap()
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn setting_bool(&self, key: &str, default: bool) -> bool {
        self.settings
            .lock()
            .unwrap()
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    pub fn save_stickies(&self) {
        let snapshot = Value::Object(self.stickies.lock().unwrap().clone());
        let _ = write_json_file(&self.appdata_dir.join("stickiesConfig.json"), &snapshot);
    }

    pub fn save_file_mode(&self) {
        let snapshot = self.file_mode.lock().unwrap().clone();
        let _ = write_json_file(&self.appdata_dir.join("fileModeSettings.json"), &snapshot);
    }
}

pub fn emit_message(app: &AppHandle, payload: Value) {
    let _ = app.emit("message", payload);
}

pub fn emit_message_to_window(app: &AppHandle, label: &str, payload: Value) {
    let _ = app.emit_to(EventTarget::webview_window(label), "message", payload);
}

pub fn notify_data_changed(app: &AppHandle, name: &str) {
    emit_message(app, json!({ "type": "userDataChanged", "value": name }));
}

// ---------- 便签配置 ----------

pub fn stickies_array(state: &AppState) -> Vec<Value> {
    let map = state.stickies.lock().unwrap();
    let mut items: Vec<Value> = map
        .iter()
        .map(|(key, value)| {
            let mut obj = value.clone();
            if let Some(conf) = obj.as_object_mut() {
                conf.insert("id".into(), json!(key));
            }
            obj
        })
        .collect();
    items.sort_by(|a, b| {
        let ao = a.get("order").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let bo = b.get("order").and_then(|v| v.as_f64()).unwrap_or(0.0);
        ao.partial_cmp(&bo).unwrap_or(std::cmp::Ordering::Equal)
    });
    items
}

pub fn broadcast_stickies(app: &AppHandle, state: &AppState) {
    emit_message_to_window(
        app,
        "main",
        json!({
            "type": "stickesConfigChange",
            "value": stickies_array(state),
        }),
    );
}

pub fn persist_and_broadcast_stickies(app: &AppHandle, state: &AppState) {
    state.save_stickies();
    broadcast_stickies(app, state);
}

/// 确保便签 id 在配置里存在, 老数据补齐时间戳; 返回是否有改动
pub fn ensure_id_in_stickies_config(state: &AppState, id: u64) -> bool {
    let key = id.to_string();
    let mut map = state.stickies.lock().unwrap();
    if !map.contains_key(&key) {
        let now = now_ms();
        let min_order = map
            .values()
            .filter_map(|v| v.get("order").and_then(|o| o.as_f64()))
            .fold(0.0, f64::min);
        let conf = json!({
            "order": min_order - 1.0,
            "backgroundColor": format!("{}", (now % 9) + 1),
            "width": 400,
            "height": 360,
            "x": 0,
            "y": 0,
            "title": "",
            "expended": true,
            "createdAt": now,
            "updatedAt": now,
        });
        map.insert(key, conf);
        drop(map);
        state.save_stickies();
        true
    } else {
        let conf = map.get_mut(&key).unwrap();
        let mut changed = false;
        let created = conf.get("createdAt").and_then(|v| v.as_i64()).unwrap_or(0);
        if created == 0 {
            conf["createdAt"] = json!(id as i64);
            changed = true;
        }
        let updated = conf.get("updatedAt").and_then(|v| v.as_i64()).unwrap_or(0);
        if updated == 0 {
            let mut updated_at = conf
                .get("createdAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(id as i64);
            if let Ok(meta) = fs::metadata(state.appdata_dir.join(format!("sticky{}.json", id))) {
                if let Ok(mtime) = meta.modified() {
                    if let Ok(dur) = mtime.duration_since(UNIX_EPOCH) {
                        updated_at = updated_at.max(dur.as_millis() as i64);
                    }
                }
            }
            conf["updatedAt"] = json!(updated_at);
            changed = true;
        }
        drop(map);
        if changed {
            state.save_stickies();
        }
        changed
    }
}

pub fn to_top(state: &AppState, id: u64) -> bool {
    let key = id.to_string();
    let mut map = state.stickies.lock().unwrap();
    if !map.contains_key(&key) {
        return false;
    }
    let min_order = map
        .values()
        .filter_map(|v| v.get("order").and_then(|o| o.as_f64()))
        .fold(f64::INFINITY, f64::min);
    let min_order = if min_order.is_finite() { min_order } else { 0.0 };
    if let Some(conf) = map.get_mut(&key) {
        conf["order"] = json!(min_order - 1.0);
    }
    drop(map);
    state.save_stickies();
    true
}

pub fn first_line_title(content: &str) -> String {
    for line in content.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        return line.to_string();
    }
    String::new()
}

pub fn with_mcp_mark(content: &str) -> String {
    // 与 Electron 版一致: 去掉末尾已有的 (from mcp) 标记(连同其前面的空白), 再追加一次
    let trimmed = content.trim_end();
    let without_mark = if trimmed.ends_with("(from mcp)") {
        trimmed[..trimmed.len() - "(from mcp)".len()].trim_end()
    } else {
        trimmed
    };
    format!("{}(from mcp)", without_mark)
}

pub fn read_sticky_content(state: &AppState, id: u64) -> Option<String> {
    let path = state.appdata_dir.join(format!("sticky{}.json", id));
    let value = read_json_file(&path, Value::Null);
    value.get("content").and_then(|v| v.as_str()).map(|s| s.to_string())
}

pub fn list_stickies_mcp(state: &AppState) -> Vec<Value> {
    let items = stickies_array(state);
    items
        .into_iter()
        .filter_map(|item| {
            let id_str = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let id = id_str.parse::<u64>().ok()?;
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("未命名便签")
                .to_string();
            let created = item
                .get("createdAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(id as i64);
            let updated = item
                .get("updatedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(created);
            Some(json!({
                "id": id,
                "title": title,
                "order": item.get("order").cloned().unwrap_or(json!(0)),
                "backgroundColor": item.get("backgroundColor").cloned().unwrap_or(json!("9")),
                "createdAt": created,
                "updatedAt": updated,
            }))
        })
        .collect()
}

pub fn create_sticky_by_content(
    app: &AppHandle,
    state: &AppState,
    content: &str,
    title: Option<&str>,
    id: u64,
    from_mcp: bool,
) -> Value {
    ensure_id_in_stickies_config(state, id);
    let final_title = title
        .map(|t| t.to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| first_line_title(content));
    let now = now_ms();
    {
        let mut map = state.stickies.lock().unwrap();
        if let Some(conf) = map.get_mut(&id.to_string()) {
            if from_mcp {
                conf["fromMcp"] = json!(true);
            }
            conf["title"] = json!(final_title);
            conf["updatedAt"] = json!(now);
        }
    }
    let _ = write_json_file(
        &state.appdata_dir.join(format!("sticky{}.json", id)),
        &json!({ "content": content }),
    );
    persist_and_broadcast_stickies(app, state);
    crate::windows::create_sticky_window(app, state, id);
    json!({ "id": id, "title": final_title })
}

pub fn update_sticky_content(
    app: &AppHandle,
    state: &AppState,
    id: u64,
    content: &str,
    from_mcp: bool,
) -> bool {
    let key = id.to_string();
    let (final_content, is_file_title) = {
        let map = state.stickies.lock().unwrap();
        let Some(conf) = map.get(&key) else {
            return false;
        };
        let was_mcp = conf.get("fromMcp").and_then(|v| v.as_bool()).unwrap_or(false);
        let is_file_title = conf
            .get("title")
            .and_then(|v| v.as_str())
            .map(|t| t.starts_with("[file]"))
            .unwrap_or(false);
        let final_content = if from_mcp && !was_mcp {
            with_mcp_mark(content)
        } else {
            content.to_string()
        };
        (final_content, is_file_title)
    };
    let _ = write_json_file(
        &state.appdata_dir.join(format!("sticky{}.json", id)),
        &json!({ "content": final_content }),
    );
    let now = now_ms();
    {
        let mut map = state.stickies.lock().unwrap();
        if let Some(conf) = map.get_mut(&key) {
            if from_mcp {
                conf["fromMcp"] = json!(true);
            }
            if !is_file_title {
                conf["title"] = json!(first_line_title(&final_content));
            }
            conf["updatedAt"] = json!(now);
        }
    }
    persist_and_broadcast_stickies(app, state);
    emit_message_to_window(
        app,
        &format!("sticky-{}", id),
        json!({
            "type": "stickyContentChanged",
            "value": { "id": id.to_string(), "content": final_content },
        }),
    );
    true
}

pub fn delete_sticky_config_and_file(app: &AppHandle, state: &AppState, id: u64) {
    let removed = {
        let mut map = state.stickies.lock().unwrap();
        map.remove(&id.to_string()).is_some()
    };
    let _ = fs::remove_file(state.appdata_dir.join(format!("sticky{}.json", id)));
    if removed {
        persist_and_broadcast_stickies(app, state);
    }
    emit_message(app, json!({ "type": "activesticky", "value": null }));
}

// ---------- 今日办 / 待办池 ----------

pub fn list_schedule(state: &AppState, day_key: u64) -> Vec<Value> {
    let all = read_json_file(&state.data_file("schedule"), json!({}));
    all.get(day_key.to_string())
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

pub fn add_schedule(app: &AppHandle, state: &AppState, day_key: u64, content: &str) -> Value {
    let mut all = read_json_file(&state.data_file("schedule"), json!({}));
    if !all.is_object() {
        all = json!({});
    }
    let now = now_ms();
    let item = json!({
        "id": now,
        "create_time": now,
        "content": content,
        "done": false,
        "fromMcp": true,
    });
    let key = day_key.to_string();
    let obj = all.as_object_mut().unwrap();
    let list = obj
        .entry(key)
        .or_insert_with(|| json!([]));
    if let Some(arr) = list.as_array_mut() {
        arr.insert(0, item.clone());
    } else {
        *list = json!([item.clone()]);
    }
    let _ = write_json_file(&state.data_file("schedule"), &all);
    notify_data_changed(app, "schedule");
    item
}

pub fn update_schedule(
    app: &AppHandle,
    state: &AppState,
    id: u64,
    content: Option<String>,
    done: Option<bool>,
) -> Option<Value> {
    let mut all = read_json_file(&state.data_file("schedule"), json!({}));
    let obj = all.as_object_mut()?;
    for (day_key, list) in obj.iter_mut() {
        if let Some(arr) = list.as_array_mut() {
            for item in arr.iter_mut() {
                if item.get("id").and_then(|v| v.as_u64()) == Some(id) {
                    if let Some(ref content) = content {
                        item["content"] = json!(content);
                    }
                    if let Some(done) = done {
                        item["done"] = json!(done);
                    }
                    item["fromMcp"] = json!(true);
                    let result = json!({
                        "dayKey": day_key.clone(),
                        "item": item.clone(),
                    });
                    let _ = write_json_file(&state.data_file("schedule"), &all);
                    notify_data_changed(app, "schedule");
                    return Some(result);
                }
            }
        }
    }
    None
}

pub fn delete_schedule(app: &AppHandle, state: &AppState, id: u64) -> bool {
    let mut all = read_json_file(&state.data_file("schedule"), json!({}));
    let Some(obj) = all.as_object_mut() else {
        return false;
    };
    for list in obj.values_mut() {
        if let Some(arr) = list.as_array_mut() {
            let before = arr.len();
            arr.retain(|item| item.get("id").and_then(|v| v.as_u64()) != Some(id));
            if arr.len() != before {
                let _ = write_json_file(&state.data_file("schedule"), &all);
                notify_data_changed(app, "schedule");
                return true;
            }
        }
    }
    false
}

pub fn list_inspiration(state: &AppState) -> Vec<Value> {
    read_json_file(&state.data_file("inspiration"), json!([]))
        .as_array()
        .cloned()
        .unwrap_or_default()
}

pub fn add_inspiration(app: &AppHandle, state: &AppState, content: &str) -> Value {
    let mut list = read_json_file(&state.data_file("inspiration"), json!([]));
    if !list.is_array() {
        list = json!([]);
    }
    let now = now_ms();
    let item = json!({
        "id": now,
        "create_time": now,
        "finish_time": null,
        "content": content,
        "done": false,
        "fromMcp": true,
    });
    if let Some(arr) = list.as_array_mut() {
        arr.insert(0, item.clone());
    }
    let _ = write_json_file(&state.data_file("inspiration"), &list);
    notify_data_changed(app, "inspiration");
    item
}

pub fn update_inspiration(
    app: &AppHandle,
    state: &AppState,
    id: u64,
    content: Option<String>,
    done: Option<bool>,
) -> Option<Value> {
    let mut list = read_json_file(&state.data_file("inspiration"), json!([]));
    let arr = list.as_array_mut()?;
    for item in arr.iter_mut() {
        if item.get("id").and_then(|v| v.as_u64()) == Some(id) {
            let was_done = item.get("done").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(ref content) = content {
                item["content"] = json!(content);
            }
            if let Some(done) = done {
                item["done"] = json!(done);
                if done != was_done {
                    if done {
                        item["finish_time"] = json!(now_ms());
                    } else {
                        item["finish_time"] = Value::Null;
                    }
                }
            }
            item["fromMcp"] = json!(true);
            let result = item.clone();
            let _ = write_json_file(&state.data_file("inspiration"), &list);
            notify_data_changed(app, "inspiration");
            return Some(result);
        }
    }
    None
}

pub fn delete_inspiration(app: &AppHandle, state: &AppState, id: u64) -> bool {
    let mut list = read_json_file(&state.data_file("inspiration"), json!([]));
    let Some(arr) = list.as_array_mut() else {
        return false;
    };
    let before = arr.len();
    arr.retain(|item| item.get("id").and_then(|v| v.as_u64()) != Some(id));
    if arr.len() != before {
        let _ = write_json_file(&state.data_file("inspiration"), &list);
        notify_data_changed(app, "inspiration");
        true
    } else {
        false
    }
}

// ---------- 倒计时 ----------

pub fn list_timers(state: &AppState) -> Vec<Value> {
    let timers = state.timers.lock().unwrap();
    let now = now_ms();
    timers
        .iter()
        .map(|timer| {
            let mut obj = serde_json::to_value(timer).unwrap_or_else(|_| json!({}));
            if let Some(map) = obj.as_object_mut() {
                map.insert("startAt".into(), json!(timer.create_time));
                map.insert("endAt".into(), json!(timer.end));
                let remain = if timer.end > now {
                    ((timer.end - now) as f64 / 1000.0).round() as i64
                } else {
                    0
                };
                map.insert("remainSeconds".into(), json!(remain));
            }
            obj
        })
        .collect()
}

pub fn add_timer(
    app: &AppHandle,
    state: &AppState,
    minutes: f64,
    content: String,
    from_mcp: bool,
) -> TimerItem {
    let id = now_ms();
    let end = id + (minutes.max(0.0) * 60000.0) as u64;
    let item = TimerItem {
        id,
        create_time: id,
        cd: minutes,
        content: content.clone(),
        end,
        from_mcp: if from_mcp { Some(true) } else { None },
    };
    state.timers.lock().unwrap().push(item.clone());
    let app_handle = app.clone();
    let timer_id = id;
    tauri::async_runtime::spawn(async move {
        // 每秒由 Rust 主动推送一次 tick, 避免 WKWebView/App Nap 在窗口失焦时节流渲染层 setInterval
        loop {
            let now = now_ms();
            if now >= end {
                break;
            }
            let sleep_ms = (end - now).min(1000);
            tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
            let state = app_handle.state::<AppState>();
            let (still_exists, is_earliest) = {
                let timers = state.timers.lock().unwrap();
                let exists = timers.iter().any(|t| t.id == timer_id);
                let earliest = timers.iter().min_by_key(|t| t.end).map(|t| t.id) == Some(timer_id);
                (exists, earliest)
            };
            if !still_exists {
                return;
            }
            if now_ms() >= end {
                break;
            }
            if is_earliest {
                emit_message(&app_handle, json!({ "type": "timerTick" }));
            }
        }
        let state = app_handle.state::<AppState>();
        let still_exists = state.timers.lock().unwrap().iter().any(|t| t.id == timer_id);
        if !still_exists {
            return;
        }
        {
            let mut timers = state.timers.lock().unwrap();
            timers.retain(|t| t.id != timer_id);
        }
        {
            use tauri_plugin_notification::NotificationExt;
            let _ = app_handle
                .notification()
                .builder()
                .title("schedule pro")
                .body(&content)
                .show();
        }
        let empty = state.timers.lock().unwrap().is_empty();
        if empty {
            crate::windows::close_timer_widget(&app_handle);
        }
    });
    item
}

pub fn remove_timer(app: &AppHandle, state: &AppState, id: u64) -> bool {
    let removed = {
        let mut timers = state.timers.lock().unwrap();
        let before = timers.len();
        timers.retain(|t| t.id != id);
        timers.len() != before
    };
    let empty = state.timers.lock().unwrap().is_empty();
    if empty {
        crate::windows::close_timer_widget(app);
    }
    removed
}

// ---------- 设置 / MCP 状态 ----------

pub fn mcp_status(state: &AppState) -> Value {
    let running = state.mcp.lock().unwrap().running;
    let error = state.mcp.lock().unwrap().error.clone();
    let settings = state.settings.lock().unwrap();
    let mcp = settings.get("mcp");
    let enabled = mcp
        .and_then(|m| m.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let strict = mcp
        .and_then(|m| m.get("strictMention"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    json!({
        "running": running,
        "enabled": enabled,
        "strictMention": strict,
        "port": MCP_PORT,
        "url": format!("http://127.0.0.1:{}/mcp", MCP_PORT),
        "error": error,
    })
}

pub fn is_strict_mention(state: &AppState) -> bool {
    state
        .settings
        .lock()
        .unwrap()
        .get("mcp")
        .and_then(|m| m.get("strictMention"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub fn get_home_sections(state: &AppState) -> Value {
    let defaults = json!({
        "schedule": true,
        "timer": true,
        "inspiration": true,
        "sticky": true
    });
    let settings = state.settings.lock().unwrap();
    let current = settings.get("homeSections").and_then(|v| v.as_object());
    let mut result = defaults;
    if let (Some(target), Some(current)) = (result.as_object_mut(), current) {
        for (key, value) in current {
            target.insert(key.clone(), value.clone());
        }
    }
    result
}

pub fn get_app_settings(state: &AppState) -> Value {
    let theme = state.setting_string("theme", "system");
    let auto_backup = state.setting_bool("autoBackup", true);
    let search_hint = state.setting_bool("searchHint", true);
    let home_sections = get_home_sections(state);
    let mcp = mcp_status(state);
    json!({
        "theme": theme,
        "autoBackup": auto_backup,
        "homeSections": home_sections,
        "searchHint": search_hint,
        "mcp": mcp,
    })
}

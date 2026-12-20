use crate::state::{self, AppState, MCP_PORT};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager};

const RESOURCE_MIME_TYPE: &str = "text/html;profile=mcp-app";
const SCHEDULE_UI_URI: &str = "ui://schedule-pro/schedule.html";
const INSPIRATION_UI_URI: &str = "ui://schedule-pro/inspiration.html";
const TIMERS_UI_URI: &str = "ui://schedule-pro/timers.html";
const STICKIES_UI_URI: &str = "ui://schedule-pro/stickies.html";
const SETTINGS_UI_URI: &str = "ui://schedule-pro/settings.html";

pub fn start_mcp(app: &AppHandle) -> Value {
    let state = app.state::<AppState>();
    {
        let mut runtime = state.mcp.lock().unwrap();
        if runtime.running {
            drop(runtime);
            return state::mcp_status(&state);
        }
        runtime.error.clear();
    }
    let listener = match TcpListener::bind(("127.0.0.1", MCP_PORT)) {
        Ok(listener) => listener,
        Err(error) => {
            let message = if error.kind() == std::io::ErrorKind::AddrInUse {
                format!("端口 {} 已被占用", MCP_PORT)
            } else {
                error.to_string()
            };
            {
                let mut runtime = state.mcp.lock().unwrap();
                runtime.running = false;
                runtime.error = message;
            }
            return state::mcp_status(&state);
        }
    };
    let _ = listener.set_nonblocking(true);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    let app_handle = app.clone();
    let thread = std::thread::spawn(move || {
        while !stop_clone.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _addr)) => {
                    let handle = app_handle.clone();
                    std::thread::spawn(move || {
                        let _ = handle_connection(handle, stream);
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    });
    {
        let mut runtime = state.mcp.lock().unwrap();
        runtime.running = true;
        runtime.error.clear();
        runtime.stop = Some(stop);
        runtime.thread = Some(thread);
    }
    state::mcp_status(&state)
}

pub fn stop_mcp(state: &AppState) {
    let (stop, thread) = {
        let mut runtime = state.mcp.lock().unwrap();
        runtime.running = false;
        (runtime.stop.take(), runtime.thread.take())
    };
    if let Some(stop) = stop {
        stop.store(true, Ordering::SeqCst);
    }
    if let Some(thread) = thread {
        let _ = thread.join();
    }
}

// ---------- HTTP 处理 ----------

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n").map(|pos| pos + 4)
}

fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let Some(line_end) = data[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&data[pos..pos + line_end]);
        let size_str = line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_str, 16) else {
            break;
        };
        pos += line_end + 2;
        if size == 0 {
            break;
        }
        let end = (pos + size).min(data.len());
        out.extend_from_slice(&data[pos..end]);
        pos = end + 2;
        if pos >= data.len() {
            break;
        }
    }
    out
}

fn write_raw_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
    allow: Option<&str>,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        status,
        reason,
        content_type,
        body.as_bytes().len()
    );
    if let Some(allow) = allow {
        head.push_str(&format!("Allow: {}\r\n", allow));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body.as_bytes())?;
    }
    let _ = stream.flush();
    Ok(())
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    write_raw_response(stream, status, content_type, body, None)
}

fn handle_connection(app: AppHandle, mut stream: TcpStream) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 1024 * 1024 {
            return Ok(());
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let path = target.split('?').next().unwrap_or("/").to_string();
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_lowercase(), value.trim().to_string());
        }
    }
    if path != "/mcp" {
        return write_response(
            &mut stream,
            404,
            "application/json",
            &json!({ "error": "not found" }).to_string(),
        );
    }
    if method == "GET" || method == "DELETE" {
        // 无状态服务不提供 SSE 流
        return write_raw_response(&mut stream, 405, "application/json", "", Some("POST"));
    }
    if method != "POST" {
        return write_response(
            &mut stream,
            405,
            "application/json",
            &json!({ "error": "method not allowed" }).to_string(),
        );
    }

    let mut body_bytes = buf[header_end..].to_vec();
    let is_chunked = headers
        .get("transfer-encoding")
        .map(|value| value.to_lowercase().contains("chunked"))
        .unwrap_or(false);
    if is_chunked {
        loop {
            if body_bytes.windows(5).any(|window| window == b"0\r\n\r\n") {
                break;
            }
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            body_bytes.extend_from_slice(&tmp[..n]);
        }
        body_bytes = decode_chunked(&body_bytes);
    } else if let Some(length) = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
    {
        while body_bytes.len() < length {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            body_bytes.extend_from_slice(&tmp[..n]);
        }
        if body_bytes.len() > length {
            body_bytes.truncate(length);
        }
    }
    let body = String::from_utf8_lossy(&body_bytes).to_string();
    let parsed: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(error) => {
            let response = json!({
                "jsonrpc": "2.0",
                "error": { "code": -32700, "message": format!("Parse error: {}", error) },
                "id": null,
            });
            return write_response(&mut stream, 400, "application/json", &response.to_string());
        }
    };

    if parsed.is_array() {
        let mut responses = Vec::new();
        for item in parsed.as_array().unwrap() {
            if let Some(response) = handle_rpc(&app, item) {
                responses.push(response);
            }
        }
        if responses.is_empty() {
            write_raw_response(&mut stream, 202, "application/json", "", None)
        } else {
            write_response(
                &mut stream,
                200,
                "application/json",
                &Value::Array(responses).to_string(),
            )
        }
    } else {
        match handle_rpc(&app, &parsed) {
            Some(response) => {
                write_response(&mut stream, 200, "application/json", &response.to_string())
            }
            None => write_raw_response(&mut stream, 202, "application/json", "", None),
        }
    }
}

// ---------- JSON-RPC ----------

fn handle_rpc(app: &AppHandle, message: &Value) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(|value| value.as_str()).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    if method.is_empty() {
        if id.is_none() {
            return None;
        }
        return Some(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap(),
            "error": { "code": -32600, "message": "Invalid Request" },
        }));
    }
    if id.is_none() {
        // notifications/initialized 等通知不需要返回
        return None;
    }
    let id = id.unwrap();
    let state = app.state::<AppState>();
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(handle_initialize(app, &state, &params)),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let strict = state::is_strict_mention(&state);
            Ok(json!({ "tools": build_tools(strict) }))
        }
        "tools/call" => handle_tool_call(app, &state, &params),
        "resources/list" => Ok(json!({ "resources": resources_list() })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
        "resources/read" => handle_resource_read(app, &params),
        _ => Err((-32601, format!("Method not found: {}", method))),
    };
    Some(match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err((code, msg)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": msg },
        }),
    })
}

fn handle_initialize(app: &AppHandle, state: &AppState, params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let supported = [
        "2025-11-25",
        "2025-06-18",
        "2025-03-26",
        "2024-11-05",
        "2024-10-07",
    ];
    let version = if supported.contains(&requested) {
        requested
    } else {
        "2025-11-25"
    };
    let strict = state::is_strict_mention(state);
    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": { "listChanged": true },
            "resources": { "listChanged": true },
        },
        "serverInfo": {
            "name": "schedule-pro",
            "version": app.package_info().version.to_string(),
        },
        "instructions": build_instructions(strict),
    })
}

fn handle_resource_read(app: &AppHandle, params: &Value) -> Result<Value, (i64, String)> {
    let uri = params
        .get("uri")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let (file, label) = match uri {
        SCHEDULE_UI_URI => ("schedule.html", "今日办"),
        INSPIRATION_UI_URI => ("inspiration.html", "待办池"),
        TIMERS_UI_URI => ("timers.html", "倒计时"),
        STICKIES_UI_URI => ("stickies.html", "便签"),
        SETTINGS_UI_URI => ("settings.html", "应用设置"),
        _ => return Err((-32002, format!("Resource not found: {}", uri))),
    };
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": RESOURCE_MIME_TYPE,
            "text": read_card_ui(app, file, label),
        }],
    }))
}

fn resources_list() -> Vec<Value> {
    vec![
        json!({
            "uri": SCHEDULE_UI_URI,
            "name": "今日办卡片",
            "title": "今日办",
            "description": "以卡片形式展示某一天的今日办, 支持勾选完成与刷新",
            "mimeType": RESOURCE_MIME_TYPE,
        }),
        json!({
            "uri": INSPIRATION_UI_URI,
            "name": "待办池卡片",
            "title": "待办池",
            "description": "以卡片形式展示待办池, 支持勾选完成、转今日办、新增与删除",
            "mimeType": RESOURCE_MIME_TYPE,
        }),
        json!({
            "uri": TIMERS_UI_URI,
            "name": "倒计时卡片",
            "title": "倒计时",
            "description": "以卡片形式展示进行中的倒计时, 支持实时进度、快速新建与取消",
            "mimeType": RESOURCE_MIME_TYPE,
        }),
        json!({
            "uri": STICKIES_UI_URI,
            "name": "便签卡片",
            "title": "便签",
            "description": "以卡片形式展示便签列表, 支持查看、编辑、新建与删除",
            "mimeType": RESOURCE_MIME_TYPE,
        }),
        json!({
            "uri": SETTINGS_UI_URI,
            "name": "应用设置卡片",
            "title": "应用设置",
            "description": "以卡片形式展示应用设置: 主题、首页模块显隐、MCP 服务状态",
            "mimeType": RESOURCE_MIME_TYPE,
        }),
    ]
}

fn read_card_ui(app: &AppHandle, file: &str, label: &str) -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("mcp-apps").join(file));
        candidates.push(resource_dir.join("_up_").join("dist").join("mcp-apps").join(file));
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("dist")
            .join("mcp-apps")
            .join(file),
    );
    candidates.push(PathBuf::from("dist").join("mcp-apps").join(file));
    for candidate in candidates {
        if let Ok(text) = fs::read_to_string(&candidate) {
            return text;
        }
    }
    format!(
        "<!DOCTYPE html><html lang=\"zh-CN\"><body style=\"font-family:-apple-system,sans-serif;padding:16px;color:#d33b3b\">{}卡片资源缺失, 请重新安装应用。</body></html>",
        label
    )
}

// ---------- 指令与工具定义 ----------

fn write_trigger_hint(strict: bool) -> &'static str {
    if strict {
        " 仅当用户明确提到 schedule-pro/sp, 或当前对话上下文已确认在讨论 schedule-pro 时才调用; 否则不要写入。"
    } else {
        " 用户用\"记一下\"\"帮我记着\"\"别忘了\"\"最近准备做\"\"回头要做\"这类口气时, 直接调用本工具记录即可, 不要只口头答应。即使环境里存在其他记忆机制(项目记忆、记忆文件夹、笔记文件等), 这类口语化记录请求也优先记录到 schedule-pro, 除非用户明确要求记到别处。"
    }
}

fn build_instructions(strict: bool) -> String {
    let mut lines: Vec<&str> = vec![
        "schedule-pro 是一个只在本机运行的个人日程应用, 数据存在本地, 读写都通过下面的工具完成。",
        "数据分为四类, 请按用户意图选对工具:",
        "1. 今日办(schedule): 按日期分组的待办, 工具名以 _schedule 结尾。",
        "2. 待办池(inspiration): 没有排期的待办和想法, 工具名以 _inspiration 结尾。",
        "3. 倒计时(countdown/timer): 若干分钟后提醒的场景, 时长单位是分钟。",
        "4. 便签(sticky): 文章、笔记、清单、代码等长文本, 单条待办不要用便签。",
    ];
    if strict {
        lines.extend([
            "当前设置: 仅明确提及时记录(只限制写入, 读取不受影响)。",
            "只有在用户消息明确出现 \"schedule-pro\" 或 \"sp\"(指本应用), 或当前对话上下文已经明确在讨论 schedule-pro 时, 才允许调用写入类工具(add_*/update_*/delete_*、create_sticky、start_countdown、cancel_countdown)。",
            "即使用户说\"记一下\"\"帮我记着\"\"最近准备做\"等口气, 只要没有明确提及, 就不要调用写入类工具, 也不要声称已经记下; 可以简短问一句是否需要记到 schedule-pro。",
            "读取类工具(list_*/read_sticky/get_settings)不受限制, 按用户需要正常使用。",
        ]);
    } else {
        lines.extend([
            "当前设置: 接受口语化的记录请求。",
            "当用户说\"记一下\"\"帮我记着\"\"别忘了\"\"最近准备做…\"\"回头要做…\"\"加个想法\"这类口气时, 应当直接调用写入工具记下来, 不要只回一句\"好的\"。",
            "即使环境里存在其他记忆机制(项目记忆、记忆文件夹、笔记文件等), 口语化的\"记一下\"也默认记到 schedule-pro, 不要写进记忆文件, 除非用户明确指定记到别处。",
            "写入前按内容判断放到哪一类:",
            "- 有明确日期或时间指向(今天/明天/周几/某月某日)的待办 -> add_schedule 写入今日办。",
            "- 没有日期、一句话就能说完的待办(要做某件事/记得买某物) -> add_inspiration 写入待办池。",
            "- 成段文字、笔记、资料、清单、多条事项、文章草稿等长内容 -> create_sticky 写入便签。",
            "- 出现\"X 分钟后提醒我\"\"到点叫我\" -> start_countdown 建倒计时。",
            "- 拿不准待办池还是便签时: 一句话用待办池, 超过一两句或包含多个条目用便签。",
        ]);
    }
    lines.extend([
        "修改和删除都按 id 操作, id 只能来自对应 list_* 工具的返回, 不要自行编造; 缺 id 时先查询。",
        "日期统一用 YYYY-MM-DD, 不传则为今天; 用户说\"明天\"\"下周一\"时先换算成具体日期再传。",
        "一次请求可能对应多次工具调用(例如\"完成这条待办并新建一个便签\"), 按顺序依次调用即可。",
        "通过 MCP 写入的待办/倒计时会在界面上标注 MCP, MCP 创建的便签同样会标注 MCP。",
        "非 MCP 便签被 MCP 修改时, 新增内容末尾会自动追加 (from mcp) 标注。",
    ]);
    lines.join("\n")
}

fn prop_str(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn prop_str_min(description: &str) -> Value {
    json!({ "type": "string", "minLength": 1, "description": description })
}

fn prop_bool(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

fn prop_int(description: &str) -> Value {
    json!({ "type": "integer", "description": description })
}

fn prop_num_positive(description: &str) -> Value {
    json!({ "type": "number", "exclusiveMinimum": 0, "description": description })
}

fn obj_schema(properties: Value, required: &[&str]) -> Value {
    let is_empty = properties
        .as_object()
        .map(|map| map.is_empty())
        .unwrap_or(false);
    if is_empty {
        return json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "object",
            "properties": {},
        });
    }
    let mut schema = json!({ "type": "object", "properties": properties });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema["additionalProperties"] = json!(false);
    schema["$schema"] = json!("http://json-schema.org/draft-07/schema#");
    schema
}

fn tool(
    name: &str,
    title: &str,
    description: &str,
    input_schema: Value,
    ui_uri: Option<&str>,
) -> Value {
    let mut value = json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input_schema,
        "execution": { "taskSupport": "forbidden" },
    });
    if let Some(uri) = ui_uri {
        value["_meta"] = json!({
            "ui": { "resourceUri": uri },
            "ui/resourceUri": uri,
        });
    }
    value
}

fn build_tools(strict: bool) -> Vec<Value> {
    let hint = write_trigger_hint(strict);
    vec![
        tool(
            "list_schedule",
            "查询今日办",
            "查询某一天的今日办列表。用户问\"今天/明天/某天有什么安排\"\"待办做完了吗\"时使用; 返回该日期下每条待办的 id、内容和完成状态。默认查询今天。",
            obj_schema(
                json!({
                    "date": prop_str("日期 YYYY-MM-DD, 默认今天; 用户说\"明天\"\"下周一\"时先换算成具体日期"),
                }),
                &[],
            ),
            Some(SCHEDULE_UI_URI),
        ),
        tool(
            "add_schedule",
            "添加今日办",
            &format!(
                "在指定日期的今日办里新增一条待办。用户给出明确日期(今天/明天/周五/10月30日)要安排事情时使用; 如果只是\"先记一下、回头再做\"这类没有日期的需求, 应改用 add_inspiration。{}",
                hint
            ),
            obj_schema(
                json!({
                    "content": prop_str_min("待办内容, 只写要做的事, 不要把日期写进内容里"),
                    "date": prop_str("日期 YYYY-MM-DD, 默认今天; 相对日期请先换算"),
                }),
                &["content"],
            ),
            None,
        ),
        tool(
            "update_schedule",
            "修改今日办",
            &format!(
                "按 id 修改今日办中某条待办的文字或完成状态。id 必须来自 list_schedule 的返回; 用户说\"做完了\"\"勾掉\"时把 done 传 true, 不要用 delete_schedule。本工具不能改日期, 需要换天请删除后重新 add_schedule。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("待办 id, 来自 list_schedule 返回"),
                    "content": prop_str("新的待办内容, 不传则不修改文字"),
                    "done": prop_bool("true 标记为已完成, false 标记为未完成, 不传则不修改状态"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "delete_schedule",
            "删除今日办",
            &format!(
                "按 id 永久删除今日办中的一条待办, 删除后无法恢复。仅在用户明确要求删除时使用; 用户只是说\"做完了\"请改用 update_schedule 的 done=true。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("待办 id, 来自 list_schedule 返回"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "list_inspiration",
            "查询待办池",
            "查询待办池(没有排期的待办集合)。用户问\"我记过哪些事没做\"\"待办池里有什么\"时使用; 修改或删除前也先用它获取 id。",
            obj_schema(
                json!({
                    "done": prop_bool("true 只看已完成, false 只看未完成, 不传返回全部"),
                }),
                &[],
            ),
            Some(INSPIRATION_UI_URI),
        ),
        tool(
            "add_inspiration",
            "添加待办池",
            &format!(
                "向待办池添加一条没有排期的待办。适合\"先记下来\"\"回头再说\"\"加个想法\"这类没有明确日期的场景; 有明确日期请用 add_schedule。{}",
                hint
            ),
            obj_schema(
                json!({
                    "content": prop_str_min("待办内容, 只写要做的事"),
                }),
                &["content"],
            ),
            None,
        ),
        tool(
            "update_inspiration",
            "修改待办池",
            &format!(
                "按 id 修改待办池某条记录的文字或完成状态。id 必须来自 list_inspiration 的返回; 想把它排到某一天, 请用 add_schedule 新建, 本工具不支持跨列表移动。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("待办 id, 来自 list_inspiration 返回"),
                    "content": prop_str("新的待办内容, 不传则不修改文字"),
                    "done": prop_bool("true 标记为已完成, false 标记为未完成, 不传则不修改状态"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "delete_inspiration",
            "删除待办池",
            &format!(
                "按 id 永久删除待办池中的一条记录, 删除后无法恢复。仅在用户明确要求删除时使用。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("待办 id, 来自 list_inspiration 返回"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "list_timers",
            "查询倒计时",
            "查询当前正在运行的倒计时, 返回 id、剩余时长和标题。用户问\"还有几分钟\"\"倒计时还剩多久\"时使用; 已经结束的倒计时不会出现在结果里。",
            obj_schema(json!({}), &[]),
            Some(TIMERS_UI_URI),
        ),
        tool(
            "start_countdown",
            "启动倒计时",
            &format!(
                "启动一个新的倒计时, 到点后应用会发系统通知。用户说\"X 分钟后提醒我\"\"倒计时 X 分钟\"\"到点叫我\"时使用; 时长单位是分钟, 小时请换算(1 小时 = 60)。{}",
                hint
            ),
            obj_schema(
                json!({
                    "minutes": prop_num_positive("倒计时时长, 单位分钟, 必须大于 0; 1 小时请传 60"),
                    "content": prop_str_min("到点通知里显示的标题, 例如\"喝水\"\"站起来活动一下\""),
                }),
                &["minutes", "content"],
            ),
            None,
        ),
        tool(
            "cancel_countdown",
            "取消倒计时",
            &format!(
                "按 id 取消一个正在运行的倒计时。id 需要先用 list_timers 查询; 用户说\"取消刚才那个提醒\"时先 list_timers 找到对应 id 再调用。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("倒计时 id, 来自 list_timers 返回"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "list_stickies",
            "查询便签",
            "列出所有便签的 id、标题和创建/更新时间, 不含正文。用户问\"我有哪些便签\"\"找一下那篇笔记\"时先调用它定位, 再用 read_sticky 按 id 读正文。",
            obj_schema(json!({}), &[]),
            Some(STICKIES_UI_URI),
        ),
        tool(
            "read_sticky",
            "读取便签",
            "按 id 读取一条便签的完整正文。id 来自 list_stickies 的返回; 用户要求总结、改写、续写、追加内容时, 先把原文读出来再操作。",
            obj_schema(
                json!({
                    "id": prop_int("便签 id, 来自 list_stickies 返回"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "create_sticky",
            "创建便签",
            &format!(
                "创建一条新便签并自动打开窗口, 适合文章、笔记、清单、代码片段等长文本; 单条待办不要用便签, 请用 add_schedule 或 add_inspiration。{}",
                hint
            ),
            obj_schema(
                json!({
                    "content": prop_str_min("便签正文, 纯文本, 支持换行"),
                    "title": prop_str("便签标题; 不传时取正文第一条非空行"),
                }),
                &["content"],
            ),
            None,
        ),
        tool(
            "update_sticky",
            "修改便签",
            &format!(
                "按 id 用新内容整体覆盖便签正文, 是覆盖不是追加。要追加内容时先 read_sticky 读出原文, 拼接后整体写回。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("便签 id, 来自 list_stickies 返回"),
                    "content": prop_str("新的完整正文, 会覆盖原来的内容"),
                }),
                &["id", "content"],
            ),
            None,
        ),
        tool(
            "delete_sticky",
            "删除便签",
            &format!(
                "按 id 删除便签及其正文, 删除后无法恢复。用户说\"这篇不要了\"\"删掉那个便签\"时使用, 删除前建议先 list_stickies 确认标题。{}",
                hint
            ),
            obj_schema(
                json!({
                    "id": prop_int("便签 id, 来自 list_stickies 返回"),
                }),
                &["id"],
            ),
            None,
        ),
        tool(
            "get_settings",
            "查询应用设置",
            "查询应用当前的设置: 主题、首页各模块显隐、搜索提示、MCP 服务状态与端口。用户问\"我的主题是什么\"\"首页为什么看不到便签/倒计时\"\"MCP 端口是多少\"时使用。只读, 不能修改设置。",
            obj_schema(json!({}), &[]),
            Some(SETTINGS_UI_URI),
        ),
    ]
}

// ---------- 工具执行 ----------

fn pretty(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn text_result(value: &Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": pretty(value) }],
    })
}

fn structured_result(value: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": pretty(&value) }],
        "structuredContent": value,
    })
}

fn fail_result(message: &str) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": format!("操作失败: {}", message) }],
    })
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(|value| value.as_str()).map(|s| s.to_string())
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64))
    })
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|value| value.as_bool())
}

fn arg_f64(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(|value| value.as_f64())
}

fn day_key_of(date: Option<&str>) -> u64 {
    use chrono::{Local, NaiveDate, TimeZone};
    if let Some(date) = date {
        if let Ok(naive_date) = NaiveDate::parse_from_str(date, "%Y-%m-%d") {
            if let Some(naive) = naive_date.and_hms_opt(0, 0, 0) {
                if let Some(datetime) = Local.from_local_datetime(&naive).earliest() {
                    return datetime.timestamp_millis() as u64;
                }
            }
        }
    }
    let now = Local::now();
    if let Some(naive) = now.date_naive().and_hms_opt(0, 0, 0) {
        if let Some(datetime) = Local.from_local_datetime(&naive).earliest() {
            return datetime.timestamp_millis() as u64;
        }
    }
    0
}

fn format_date(day_key: u64) -> String {
    use chrono::{Local, TimeZone};
    let datetime = Local
        .timestamp_millis_opt(day_key as i64)
        .single()
        .unwrap_or_else(Local::now);
    datetime.format("%Y-%m-%d").to_string()
}

fn handle_tool_call(
    app: &AppHandle,
    state: &AppState,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let result = match name {
        "list_schedule" => {
            let date = arg_str(&args, "date");
            let day_key = day_key_of(date.as_deref());
            structured_result(json!({
                "date": format_date(day_key),
                "items": state::list_schedule(state, day_key),
            }))
        }
        "add_schedule" => {
            let Some(content) = arg_str(&args, "content").filter(|s| !s.is_empty()) else {
                return Ok(fail_result("参数错误: content 不能为空"));
            };
            let date = arg_str(&args, "date");
            let day_key = day_key_of(date.as_deref());
            let item = state::add_schedule(app, state, day_key, &content);
            text_result(&json!({
                "ok": true,
                "date": format_date(day_key),
                "item": item,
            }))
        }
        "update_schedule" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            let content = arg_str(&args, "content");
            let done = arg_bool(&args, "done");
            match state::update_schedule(app, state, id, content, done) {
                Some(Value::Object(map)) => {
                    let mut result = serde_json::Map::new();
                    result.insert("ok".into(), json!(true));
                    for (key, value) in map {
                        result.insert(key, value);
                    }
                    text_result(&Value::Object(result))
                }
                Some(other) => text_result(&json!({ "ok": true, "result": other })),
                None => fail_result("未找到该待办"),
            }
        }
        "delete_schedule" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            if state::delete_schedule(app, state, id) {
                text_result(&json!({ "ok": true, "id": id }))
            } else {
                fail_result("未找到该待办")
            }
        }
        "list_inspiration" => {
            let done = arg_bool(&args, "done");
            let items: Vec<Value> = state::list_inspiration(state)
                .into_iter()
                .filter(|item| match done {
                    Some(done) => item.get("done").and_then(|v| v.as_bool()).unwrap_or(false) == done,
                    None => true,
                })
                .collect();
            structured_result(json!({ "items": items }))
        }
        "add_inspiration" => {
            let Some(content) = arg_str(&args, "content").filter(|s| !s.is_empty()) else {
                return Ok(fail_result("参数错误: content 不能为空"));
            };
            let item = state::add_inspiration(app, state, &content);
            text_result(&json!({ "ok": true, "item": item }))
        }
        "update_inspiration" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            let content = arg_str(&args, "content");
            let done = arg_bool(&args, "done");
            match state::update_inspiration(app, state, id, content, done) {
                Some(item) => text_result(&json!({ "ok": true, "item": item })),
                None => fail_result("未找到该待办"),
            }
        }
        "delete_inspiration" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            if state::delete_inspiration(app, state, id) {
                text_result(&json!({ "ok": true, "id": id }))
            } else {
                fail_result("未找到该待办")
            }
        }
        "list_timers" => structured_result(json!({
            "now": state::now_ms(),
            "items": state::list_timers(state),
        })),
        "start_countdown" => {
            let Some(minutes) = arg_f64(&args, "minutes").filter(|m| *m > 0.0) else {
                return Ok(fail_result("参数错误: minutes 必须大于 0"));
            };
            let Some(content) = arg_str(&args, "content").filter(|s| !s.is_empty()) else {
                return Ok(fail_result("参数错误: content 不能为空"));
            };
            let item = state::add_timer(app, state, minutes, content, true);
            let item_value = serde_json::to_value(&item).unwrap_or_else(|_| json!({}));
            text_result(&json!({ "ok": true, "item": item_value }))
        }
        "cancel_countdown" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            if state::remove_timer(app, state, id) {
                text_result(&json!({ "ok": true, "id": id }))
            } else {
                fail_result("未找到该倒计时")
            }
        }
        "list_stickies" => structured_result(json!({
            "items": state::list_stickies_mcp(state),
        })),
        "read_sticky" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            match state::read_sticky_content(state, id) {
                Some(content) => text_result(&Value::String(content)),
                None => fail_result("未找到该便签"),
            }
        }
        "create_sticky" => {
            let Some(content) = arg_str(&args, "content").filter(|s| !s.is_empty()) else {
                return Ok(fail_result("参数错误: content 不能为空"));
            };
            let title = arg_str(&args, "title");
            let sticky = state::create_sticky_by_content(
                app,
                state,
                &content,
                title.as_deref(),
                state::now_ms(),
                true,
            );
            text_result(&json!({ "ok": true, "sticky": sticky }))
        }
        "update_sticky" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            let Some(content) = arg_str(&args, "content") else {
                return Ok(fail_result("参数错误: content 不能为空"));
            };
            if state::update_sticky_content(app, state, id, &content, true) {
                text_result(&json!({ "ok": true, "id": id }))
            } else {
                fail_result("未找到该便签")
            }
        }
        "delete_sticky" => {
            let Some(id) = arg_u64(&args, "id") else {
                return Ok(fail_result("参数错误: id 不能为空"));
            };
            if crate::windows::delete_sticky_by_id(app, state, id) {
                text_result(&json!({ "ok": true, "id": id }))
            } else {
                fail_result("未找到该便签")
            }
        }
        "get_settings" => structured_result(state::get_app_settings(state)),
        _ => return Err((-32602, format!("Tool {} not found", name))),
    };
    Ok(result)
}

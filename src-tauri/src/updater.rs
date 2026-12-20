use crate::state::{emit_message, now_ms, AppState};
use pulldown_cmark::{html, Options, Parser};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const REPO: &str = "cwj0417/schedule-pro";
const CACHE_DIR_NAME: &str = "schedule-pro-updater";

pub fn check_for_update(app: AppHandle) {
    {
        let state = app.state::<AppState>();
        let mut update = state.update.lock().unwrap();
        if update.checking || update.downloading {
            return;
        }
        update.checking = true;
    }
    emit_message(&app, json!({ "type": "checking-for-update" }));
    std::thread::spawn(move || {
        let result = do_check_and_download(&app);
        {
            let state = app.state::<AppState>();
            state.update.lock().unwrap().checking = false;
        }
        if let Err(message) = result {
            emit_message(&app, json!({ "type": "update-error", "value": message }));
        }
    });
}

fn parse_version(value: &str) -> Vec<u64> {
    value
        .trim_start_matches('v')
        .split('.')
        .map(|part| {
            part.split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or("0")
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

fn version_greater(a: &str, b: &str) -> bool {
    let va = parse_version(a);
    let vb = parse_version(b);
    let len = va.len().max(vb.len());
    for index in 0..len {
        let x = *va.get(index).unwrap_or(&0);
        let y = *vb.get(index).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn markdown_to_html(markdown: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let parser = Parser::new_ext(markdown, options);
    let mut output = String::new();
    html::push_html(&mut output, parser);
    output
}

fn cache_pending_dir(app: &AppHandle) -> PathBuf {
    let base = app.path().cache_dir().unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join("Library").join("Caches")
    });
    base.join(CACHE_DIR_NAME).join("pending")
}

fn download_file(
    agent: &ureq::Agent,
    url: &str,
    target: &Path,
    app: &AppHandle,
) -> Result<(), String> {
    let response = agent
        .get(url)
        .set("User-Agent", "schedule-pro")
        .call()
        .map_err(|e| format!("下载更新失败: {}", e))?;
    let total = response
        .header("Content-Length")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = response.into_reader();
    let mut file = File::create(target).map_err(|e| format!("创建更新文件失败: {}", e))?;
    let mut buffer = [0u8; 65536];
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now();
    loop {
        let n = reader
            .read(&mut buffer)
            .map_err(|e| format!("下载更新失败: {}", e))?;
        if n == 0 {
            break;
        }
        file.write_all(&buffer[..n])
            .map_err(|e| format!("写入更新文件失败: {}", e))?;
        downloaded += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(120) {
            let percent = if total > 0 {
                downloaded as f64 / total as f64 * 100.0
            } else {
                0.0
            };
            emit_message(
                app,
                json!({ "type": "download-progress", "value": { "percent": percent } }),
            );
            last_emit = Instant::now();
        }
    }
    let _ = file.flush();
    let percent = if total > 0 {
        downloaded as f64 / total as f64 * 100.0
    } else {
        100.0
    };
    emit_message(
        app,
        json!({ "type": "download-progress", "value": { "percent": percent } }),
    );
    Ok(())
}

fn do_check_and_download(app: &AppHandle) -> Result<(), String> {
    let current = app.package_info().version.to_string();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .build();
    let url = format!("https://api.github.com/repos/{}/releases/latest", REPO);
    let response = agent
        .get(&url)
        .set("User-Agent", "schedule-pro")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("检查更新失败: {}", e))?;
    let release: Value = response
        .into_json()
        .map_err(|e| format!("解析更新信息失败: {}", e))?;
    let tag = release
        .get("tag_name")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    if tag.is_empty() {
        return Err("检查更新失败: 未获取到版本号".to_string());
    }
    if !version_greater(&tag, &current) {
        emit_message(app, json!({ "type": "update-not-available" }));
        return Ok(());
    }
    let release_date = release
        .get("published_at")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let notes_markdown = release
        .get("body")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let notes_html = markdown_to_html(notes_markdown);
    emit_message(
        app,
        json!({
            "type": "update-available",
            "value": { "version": tag, "releaseDate": release_date },
        }),
    );

    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let assets = release
        .get("assets")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let is_zip = |asset: &&Value| {
        asset
            .get("name")
            .and_then(|value| value.as_str())
            .map(|name| name.ends_with(".zip"))
            .unwrap_or(false)
    };
    let zip_asset = assets
        .iter()
        .find(|asset| {
            let name = asset.get("name").and_then(|value| value.as_str()).unwrap_or("");
            name.ends_with(".zip") && name.contains(arch)
        })
        .or_else(|| assets.iter().find(is_zip));

    let mut zip_path: Option<PathBuf> = None;
    if let Some(asset) = zip_asset {
        let name = asset
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or("update.zip")
            .to_string();
        let download_url = asset
            .get("browser_download_url")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let cache_dir = cache_pending_dir(app);
        fs::create_dir_all(&cache_dir).map_err(|e| format!("创建更新缓存目录失败: {}", e))?;
        let target = cache_dir.join(&name);
        let temp = cache_dir.join(format!("{}.download", name));
        {
            let state = app.state::<AppState>();
            state.update.lock().unwrap().downloading = true;
        }
        let download_result = download_file(&agent, &download_url, &temp, app);
        {
            let state = app.state::<AppState>();
            state.update.lock().unwrap().downloading = false;
        }
        download_result?;
        let _ = fs::rename(&temp, &target);
        zip_path = Some(target);
    }

    {
        let state = app.state::<AppState>();
        let mut update = state.update.lock().unwrap();
        update.latest_version = Some(tag.clone());
        update.zip_path = zip_path;
        update.release_notes_html = Some(notes_html.clone());
        update.release_date = Some(release_date.clone());
        update.downloaded = true;
    }
    emit_message(
        app,
        json!({
            "type": "update-downloaded",
            "value": {
                "version": tag,
                "releaseDate": release_date,
                "releaseNotes": notes_html,
            },
        }),
    );
    Ok(())
}

pub fn open_release_page(app: &AppHandle, version: Option<String>) {
    let tag = version
        .unwrap_or_default()
        .trim_start_matches('v')
        .to_string();
    let url = if tag.is_empty() {
        format!("https://github.com/{}/releases/latest", REPO)
    } else {
        format!("https://github.com/{}/releases/tag/v{}", REPO, tag)
    };
    use tauri_plugin_opener::OpenerExt;
    if let Err(error) = app.opener().open_url(url, None::<&str>) {
        eprintln!("[updater] open release page failed: {}", error);
    }
}

fn find_cached_update_zip(app: &AppHandle, version: Option<&str>) -> Option<PathBuf> {
    if let Some(state) = app.try_state::<AppState>() {
        let path = state.update.lock().unwrap().zip_path.clone();
        if let Some(path) = path {
            if path.exists() {
                let matched = match version {
                    Some(version) => path
                        .file_name()
                        .map(|name| name.to_string_lossy().contains(version))
                        .unwrap_or(false),
                    None => true,
                };
                if matched {
                    return Some(path);
                }
            }
        }
    }
    let cache_dir = cache_pending_dir(app);
    let entries = fs::read_dir(&cache_dir).ok()?;
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("zip") {
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            files.push((path, modified));
        }
    }
    if let Some(version) = version {
        let matched = files.iter().find(|(path, _)| {
            path.file_name()
                .map(|name| {
                    let name = name.to_string_lossy();
                    name.contains(&format!("-{}-", version))
                        || name.contains(&format!("-{}.", version))
                        || name.contains(&format!("-{}_", version))
                })
                .unwrap_or(false)
        });
        if let Some((path, _)) = matched {
            return Some(path.clone());
        }
    }
    files.sort_by(|a, b| b.1.cmp(&a.1));
    files.into_iter().next().map(|(path, _)| path)
}

pub fn install_cached_update(app: &AppHandle, version: Option<String>) {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = version;
        emit_message(
            app,
            json!({
                "type": "update-error",
                "value": { "message": "当前平台不支持覆盖安装, 请下载安装包手动安装" },
            }),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let zip_path = find_cached_update_zip(app, version.as_deref());
        let Some(zip_path) = zip_path else {
            emit_message(
                app,
                json!({
                    "type": "update-error",
                    "value": { "message": "未找到已下载的安装包, 请点击下载安装包手动安装" },
                }),
            );
            return;
        };
        if let Err(error) = do_install_macos(app, &zip_path, version.as_deref()) {
            eprintln!("[updater] install from cache failed: {}", error);
            emit_message(
                app,
                json!({
                    "type": "update-error",
                    "value": { "message": "复用安装包安装失败, 请点击下载安装包手动安装" },
                }),
            );
        }
    }
}

#[cfg(target_os = "macos")]
fn do_install_macos(app: &AppHandle, zip_path: &Path, version: Option<&str>) -> Result<(), String> {
    let temp_dir = std::env::temp_dir().join(format!("schedule-pro-update-{}", now_ms()));
    fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;
    let status = Command::new("ditto")
        .args(["-x", "-k"])
        .arg(zip_path)
        .arg(&temp_dir)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("ditto extract failed".to_string());
    }
    let app_name = fs::read_dir(&temp_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .find_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".app") {
                Some(name)
            } else {
                None
            }
        })
        .ok_or_else(|| format!("update zip has no app bundle: {}", zip_path.display()))?;
    let new_app = temp_dir.join(&app_name);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let current_app = exe
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .map(|path| path.to_path_buf())
        .ok_or_else(|| "无法定位当前应用路径".to_string())?;
    let install_dir = current_app
        .parent()
        .map(|path| path.to_path_buf())
        .ok_or_else(|| "无法定位安装目录".to_string())?;
    let mut writable = current_app.to_string_lossy().ends_with(".app");
    if writable {
        let install_path = std::ffi::CString::new(install_dir.to_string_lossy().as_bytes())
            .map_err(|e| e.to_string())?;
        let access_ok = unsafe { libc::access(install_path.as_ptr(), libc::W_OK) } == 0;
        if !access_ok {
            writable = false;
        }
    }
    if !writable {
        let downloads = app.path().download_dir().map_err(|e| e.to_string())?;
        let dest_dir = downloads.join(format!(
            "schedule-pro-update-{}",
            version.unwrap_or("new")
        ));
        fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let dest_app = dest_dir.join(&app_name);
        let status = Command::new("ditto")
            .arg(&new_app)
            .arg(&dest_app)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("ditto copy failed".to_string());
        }
        let _ = Command::new("open").arg("-R").arg(&dest_app).status();
        emit_message(
            app,
            json!({
                "type": "update-install-fallback",
                "value": {
                    "message": format!("已解压到下载目录, 请把 {} 拖入\"应用程序\"覆盖安装", app_name),
                },
            }),
        );
        return Ok(());
    }

    let script_path = temp_dir.join("install.sh");
    let script = [
        "#!/bin/sh",
        "PID=\"$1\"; TARGET=\"$2\"; SRC=\"$3\"",
        "while kill -0 \"$PID\" 2>/dev/null; do sleep 0.3; done",
        "BACKUP=\"${TARGET}.old\"",
        "rm -rf \"$BACKUP\"",
        "mv \"$TARGET\" \"$BACKUP\" || exit 1",
        "if /usr/bin/ditto \"$SRC\" \"$TARGET\"; then",
        "  rm -rf \"$BACKUP\"",
        "else",
        "  rm -rf \"$TARGET\"",
        "  mv \"$BACKUP\" \"$TARGET\"",
        "fi",
        "/usr/bin/xattr -cr \"$TARGET\" 2>/dev/null",
        "/usr/bin/open \"$TARGET\"",
        "rm -rf \"$(dirname \"$0\")\"",
    ]
    .join("\n");
    fs::write(&script_path, script).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    emit_message(
        app,
        json!({
            "type": "update-installing",
            "value": { "message": "正在安装更新, 应用即将重启…" },
        }),
    );
    {
        let state = app.state::<AppState>();
        state.is_quitting.store(true, Ordering::SeqCst);
    }
    use std::os::unix::process::CommandExt;
    let mut command = Command::new("/bin/sh");
    command
        .arg(&script_path)
        .arg(std::process::id().to_string())
        .arg(&current_app)
        .arg(&new_app)
        .current_dir(&temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn().map_err(|e| e.to_string())?;
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        handle.exit(0);
    });
    Ok(())
}

use crate::config::{
    app_data_dir, dir_size_bytes, library_storage_dir, project_root_dir, save_config,
    set_windows_startup, AppConfig, FitMode, MonitorMode, Settings, WallpaperItem, WallpaperKind,
};
use crate::engine::WallpaperEngine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_HTTP_BODY: usize = 8 * 1024 * 1024;
const MAX_COPY_FILES: usize = 4096;
const MAX_COPY_BYTES: u64 = 600 * 1024 * 1024;

pub struct SharedState {
    pub config: AppConfig,
    pub engine: WallpaperEngine,
}

#[derive(Serialize)]
struct StateResponse<'a> {
    config: &'a AppConfig,
    monitors: &'a [crate::desktop::MonitorInfo],
    global_paused: bool,
    auto_paused: bool,
    app_stopped: bool,
    smart_muted: bool,
    pause_reason: &'a Option<String>,
    gpu_adapter: &'a str,
    mpv_available: bool,
    last_error: Option<String>,
    storage_dir: String,
    total_storage_bytes: u64,
    item_storage_bytes: HashMap<String, u64>,
}

#[derive(Deserialize)]
struct OnlineDownloadReq {
    url: String,
    title: Option<String>,
}

#[derive(Deserialize)]
struct ApplyReq {
    item_id: String,
    target: String,
}

#[derive(Deserialize)]
struct UpdateItemReq {
    id: String,
    fav: Option<bool>,
    fit: Option<FitMode>,
    speed: Option<f32>,
    volume: Option<u32>,
}

#[derive(Deserialize)]
struct ItemIdReq {
    id: String,
}

#[derive(Deserialize)]
struct SaveThumbReq {
    id: String,
    data_url: String,
}

#[derive(Deserialize)]
struct ModeReq {
    mode: MonitorMode,
}

#[derive(Deserialize)]
struct ImportPathReq {
    path: String,
}

pub fn start_server(shared: Arc<Mutex<SharedState>>) -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Failed binding IPC port: {}", e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared_c = shared.clone();
            thread::spawn(move || handle_client(stream, shared_c));
        }
    });

    Ok(port)
}

fn handle_client(mut stream: TcpStream, shared: Arc<Mutex<SharedState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let (raw_path, query_str) = match parts[1].split_once('?') {
        Some((p, q)) => (p, q),
        None => (parts[1], ""),
    };

    let mut content_len = 0usize;
    let mut header_count = 0usize;
    loop {
        header_count += 1;
        if header_count > 128 {
            send_error(&mut stream, 400, "Too many headers");
            return;
        }
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }

    if content_len > MAX_HTTP_BODY {
        send_error(&mut stream, 413, "Payload too large");
        return;
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    match (method, raw_path) {
        ("GET", "/") | ("GET", "/index.html") => serve_ui_html(&mut stream),
        ("GET", p) if p.starts_with("/assets/") => {
            let rel = p.trim_start_matches("/assets/");
            serve_safe_file(&mut stream, &project_root_dir().join("design").join("assets"), rel);
        }
        ("GET", p) if p.starts_with("/thumbs/") => {
            let rel = p.trim_start_matches("/thumbs/");
            serve_safe_file(&mut stream, &app_data_dir().join("thumbs"), rel);
        }
        ("GET", p) if p.starts_with("/web-preview/") => {
            serve_web_preview(&mut stream, &shared, p.trim_start_matches("/web-preview/"));
        }
        ("GET", "/api/state") => {
            let mut st = shared.lock().unwrap();
            st.engine.refresh_monitors();
            let last_error = st.engine.get_last_error();
            let storage_root = library_storage_dir();
            let mut item_storage_bytes = HashMap::new();
            let mut total_storage_bytes = 0u64;
            for item in &st.config.items {
                if let Some(ref mdir) = item.managed_dir {
                    let sz = dir_size_bytes(Path::new(mdir));
                    item_storage_bytes.insert(item.id.clone(), sz);
                    total_storage_bytes = total_storage_bytes.saturating_add(sz);
                }
            }
            let resp = StateResponse {
                config: &st.config,
                monitors: &st.engine.monitors,
                global_paused: st.engine.global_paused,
                auto_paused: st.engine.auto_paused,
                app_stopped: st.engine.app_stopped,
                smart_muted: st.engine.smart_muted,
                pause_reason: &st.engine.pause_reason,
                gpu_adapter: &st.engine.gpu_adapter,
                mpv_available: st.engine.mpv_available,
                last_error,
                storage_dir: storage_root.to_string_lossy().into_owned(),
                total_storage_bytes,
                item_storage_bytes,
            };
            send_json(&mut stream, 200, &resp);
        }
        ("POST", "/api/apply") => {
            if let Ok(req) = serde_json::from_slice::<ApplyReq>(&body) {
                let mut st = shared.lock().unwrap();
                st.engine.refresh_monitors();
                if req.target == "all" {
                    let ids: Vec<String> = st.engine.monitors.iter().map(|m| m.id.clone()).collect();
                    for id in ids {
                        st.config.assignments.insert(id, req.item_id.clone());
                    }
                } else {
                    st.config.assignments.insert(req.target, req.item_id);
                }
                let _ = save_config(&st.config);
                let cfg_clone = st.config.clone();
                st.engine.sync_from_config(&cfg_clone);
                send_ok(&mut stream);
            } else {
                send_error(&mut stream, 400, "Invalid apply payload");
            }
        }
        ("POST", "/api/pause") => {
            let mut st = shared.lock().unwrap();
            let next = !st.engine.global_paused;
            let cfg_c = st.config.clone();
            st.engine.set_global_paused(next, &cfg_c);
            send_json(&mut stream, 200, &serde_json::json!({ "global_paused": next }));
        }
        ("POST", "/api/next") => {
            let mut st = shared.lock().unwrap();
            st.engine.refresh_monitors();
            let mons = st.engine.monitors.clone();
            let picked = crate::scheduler::advance_next_wallpaper(&mut st.config, &mons);
            if picked.is_some() {
                let _ = save_config(&st.config);
                let cfg_c = st.config.clone();
                st.engine.sync_from_config(&cfg_c);
            }
            send_json(&mut stream, 200, &serde_json::json!({ "ok": true, "item_id": picked }));
        }
        ("GET", "/api/online/search") => {
            let mut q = String::new();
            let mut page = 1u32;
            for pair in query_str.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    let dec = crate::web_backend::percent_decode(&v.replace('+', " "));
                    if k == "q" {
                        q = dec;
                    } else if k == "page" {
                        page = dec.parse().unwrap_or(1);
                    }
                }
            }
            match crate::online::search_wallhaven(&q, page) {
                Ok(items) => send_json(&mut stream, 200, &serde_json::json!({ "items": items })),
                Err(e) => send_error(&mut stream, 502, &e),
            }
        }
        ("POST", "/api/online/download") => {
            if let Ok(req) = serde_json::from_slice::<OnlineDownloadReq>(&body) {
                match import_online_download(&shared, &req.url, req.title.as_deref()) {
                    Ok(item) => send_json(&mut stream, 200, &item),
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid online download payload");
            }
        }
        ("POST", "/api/stop-all") => {
            let mut st = shared.lock().unwrap();
            st.config.assignments.clear();
            let _ = save_config(&st.config);
            st.engine.stop_all();
            send_ok(&mut stream);
        }
        ("POST", "/api/item/update") => {
            if let Ok(req) = serde_json::from_slice::<UpdateItemReq>(&body) {
                let mut st = shared.lock().unwrap();
                if let Some(item) = st.config.items.iter_mut().find(|i| i.id == req.id) {
                    if let Some(v) = req.fav {
                        item.fav = v;
                    }
                    if let Some(v) = req.fit {
                        item.fit = v;
                    }
                    if let Some(v) = req.speed {
                        item.speed = v.clamp(0.25, 2.0);
                    }
                    if let Some(v) = req.volume {
                        item.volume = v.min(100);
                    }
                }
                let _ = save_config(&st.config);
                let cfg_clone = st.config.clone();
                st.engine.sync_from_config(&cfg_clone);
                send_ok(&mut stream);
            } else {
                send_error(&mut stream, 400, "Invalid update payload");
            }
        }
        ("POST", "/api/item/thumb") => {
            if let Ok(req) = serde_json::from_slice::<SaveThumbReq>(&body) {
                match save_captured_thumb(&shared, &req.id, &req.data_url) {
                    Ok(thumb_url) => {
                        send_json(&mut stream, 200, &serde_json::json!({ "ok": true, "thumb": thumb_url }))
                    }
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid thumb payload");
            }
        }
        ("POST", "/api/item/reveal") => {
            if let Ok(req) = serde_json::from_slice::<ItemIdReq>(&body) {
                match reveal_item_in_explorer(&shared, &req.id) {
                    Ok(()) => send_ok(&mut stream),
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid reveal payload");
            }
        }
        ("POST", "/api/storage/open") => {
            let dir = library_storage_dir();
            let _ = fs::create_dir_all(&dir);
            open_in_explorer_dir(&dir);
            send_ok(&mut stream);
        }
        ("POST", "/api/item/migrate") => {
            if let Ok(req) = serde_json::from_slice::<ItemIdReq>(&body) {
                match migrate_item_to_library(&shared, &req.id) {
                    Ok(bytes) => {
                        send_json(&mut stream, 200, &serde_json::json!({ "ok": true, "bytes": bytes }))
                    }
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid migrate payload");
            }
        }
        ("POST", "/api/item/delete") => {
            if let Ok(req) = serde_json::from_slice::<ItemIdReq>(&body) {
                match delete_item_permanently(&shared, &req.id) {
                    Ok((freed_bytes, deleted_disk)) => send_json(
                        &mut stream,
                        200,
                        &serde_json::json!({
                            "ok": true,
                            "freed_bytes": freed_bytes,
                            "deleted_disk": deleted_disk
                        }),
                    ),
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid delete payload");
            }
        }
        ("POST", "/api/monitors/mode") => {
            if let Ok(req) = serde_json::from_slice::<ModeReq>(&body) {
                let mut st = shared.lock().unwrap();
                st.config.monitor_mode = req.mode;
                let _ = save_config(&st.config);
                let cfg_clone = st.config.clone();
                st.engine.sync_from_config(&cfg_clone);
                send_ok(&mut stream);
            } else {
                send_error(&mut stream, 400, "Invalid monitor mode");
            }
        }
        ("POST", "/api/settings") => {
            if let Ok(new_settings) = serde_json::from_slice::<Settings>(&body) {
                let mut st = shared.lock().unwrap();
                let startup_changed = st.config.settings.run_startup != new_settings.run_startup;
                let igpu_changed = st.config.settings.igpu_first != new_settings.igpu_first;
                if startup_changed {
                    let _ = set_windows_startup(new_settings.run_startup);
                }
                st.config.settings = new_settings;
                if igpu_changed {
                    let igpu = st.config.settings.igpu_first;
                    st.engine.refresh_gpu_info(igpu);
                }
                let _ = save_config(&st.config);
                let cfg_clone = st.config.clone();
                st.engine.sync_from_config(&cfg_clone);
                send_ok(&mut stream);
            } else {
                send_error(&mut stream, 400, "Invalid settings payload");
            }
        }
        ("POST", "/api/import/pick") => {
            let picked = rfd::FileDialog::new()
                .set_title("Select Wallpaper File - Rust-WPP")
                .add_filter(
                    "All Wallpapers",
                    &[
                        "mp4", "webm", "mkv", "mov", "avi", "m4v", "wmv", "flv", "ts", "m2ts",
                        "ogv", "gif", "apng", "html", "htm", "zip", "pkg", "json", "wgsl", "jpg",
                        "jpeg", "png", "webp", "bmp", "tif", "tiff", "avif", "heic",
                    ],
                )
                .pick_file();
            match picked {
                Some(path) => match register_local_file(&shared, &path) {
                    Ok(item) => send_json(&mut stream, 200, &item),
                    Err(e) => send_error(&mut stream, 400, &e),
                },
                None => send_json(&mut stream, 200, &serde_json::json!({ "cancelled": true })),
            }
        }
        ("POST", "/api/import/path") => {
            if let Ok(req) = serde_json::from_slice::<ImportPathReq>(&body) {
                let raw = req.path.trim().trim_matches('"');
                let res = if raw.starts_with("http://") || raw.starts_with("https://") {
                    register_remote_url(&shared, raw)
                } else {
                    register_local_file(&shared, &PathBuf::from(raw))
                };
                match res {
                    Ok(item) => send_json(&mut stream, 200, &item),
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid import path payload");
            }
        }
        _ => send_error(&mut stream, 404, "Not found"),
    }
}

fn normalize_explorer_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('/', "\\")
}

/// Opens Explorer at a directory using raw_arg so paths with spaces never fall back to Documents.
fn open_in_explorer_dir(dir: &Path) {
    let clean = normalize_explorer_path(dir);
    let _ = Command::new("explorer.exe")
        .raw_arg(format!("\"{}\"", clean))
        .spawn();
}

/// Opens Explorer highlighting a specific file; quotes must come AFTER /select, for explorer.exe.
fn open_in_explorer_select(file: &Path) {
    let clean = normalize_explorer_path(file);
    let _ = Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", clean))
        .spawn();
}

fn reveal_item_in_explorer(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<(), String> {
    let (source_path, managed_dir) = {
        let st = shared.lock().unwrap();
        let item = st
            .config
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| "Item tidak ditemukan.".to_string())?;
        (item.source_path.clone(), item.managed_dir.clone())
    };

    if let Some(ref mdir) = managed_dir {
        let p = PathBuf::from(&source_path);
        if p.is_file() {
            open_in_explorer_select(&p);
            return Ok(());
        }
        let d = PathBuf::from(mdir);
        if d.is_dir() {
            open_in_explorer_dir(&d);
            return Ok(());
        }
    }

    let p = PathBuf::from(&source_path);
    if p.is_file() {
        open_in_explorer_select(&p);
        Ok(())
    } else if p.is_dir() {
        open_in_explorer_dir(&p);
        Ok(())
    } else {
        Err("File fisik tidak ditemukan di disk.".into())
    }
}

/// Strictly verifies a path is a direct child of Rust-WPP's owned vault before permanent deletion.
fn is_safe_managed_dir(candidate: &Path) -> bool {
    let Ok(canon) = fs::canonicalize(candidate) else {
        return false;
    };
    let allowed_roots = [
        library_storage_dir(),
        app_data_dir().join("library"),
        app_data_dir().join("web"),
    ];
    for root in allowed_roots {
        if let Ok(root_canon) = fs::canonicalize(&root) {
            if canon != root_canon && canon.parent() == Some(root_canon.as_path()) {
                return true;
            }
        }
    }
    false
}

fn delete_item_permanently(
    shared: &Arc<Mutex<SharedState>>,
    id: &str,
) -> Result<(u64, bool), String> {
    let (removed_item, thumb_rel) = {
        let mut st = shared.lock().unwrap();
        let item = st
            .config
            .items
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .ok_or_else(|| "Wallpaper tidak ditemukan.".to_string())?;

        // Stop any running wallpaper workers first so Windows releases file handles before removal.
        st.config.assignments.retain(|_, v| v != id);
        let cfg_stop = st.config.clone();
        st.engine.sync_from_config(&cfg_stop);

        st.config.items.retain(|i| i.id != id);
        let _ = save_config(&st.config);

        let thumb_rel = item
            .thumb
            .strip_prefix("/thumbs/")
            .map(|s| s.to_string());
        (item, thumb_rel)
    };

    let mut freed = 0u64;
    let mut deleted_disk = false;

    if !removed_item.builtin {
        if let Some(ref mdir) = removed_item.managed_dir {
            let p = PathBuf::from(mdir);
            if p.exists() && is_safe_managed_dir(&p) {
                freed = freed.saturating_add(dir_size_bytes(&p));
                // Retry briefly in case libmpv/WebView2 takes a few milliseconds to close handles.
                for attempt in 0..4 {
                    if fs::remove_dir_all(&p).is_ok() {
                        deleted_disk = true;
                        break;
                    }
                    if attempt < 3 {
                        thread::sleep(Duration::from_millis(120));
                    }
                }
            }
        }

        if let Some(rel) = thumb_rel {
            if !rel.contains("..") && !rel.contains('\\') && !rel.contains('/') && !rel.contains(':') {
                let tf = app_data_dir().join("thumbs").join(rel);
                if tf.is_file() {
                    freed = freed.saturating_add(fs::metadata(&tf).map(|m| m.len()).unwrap_or(0));
                    let _ = fs::remove_file(&tf);
                }
            }
        }
    }

    Ok((freed, deleted_disk))
}

fn migrate_item_to_library(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<u64, String> {
    let item = {
        let st = shared.lock().unwrap();
        st.config
            .items
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .ok_or_else(|| "Item tidak ditemukan.".to_string())?
    };
    if item.builtin {
        return Err("Wallpaper bawaan sudah tersimpan di folder aplikasi.".into());
    }
    if item.managed_dir.is_some() {
        return Ok(dir_size_bytes(Path::new(item.managed_dir.as_deref().unwrap_or(""))));
    }
    if item.source_path.starts_with("http://") || item.source_path.starts_with("https://") {
        let vault_dir = library_storage_dir().join(&item.id);
        fs::create_dir_all(&vault_dir).map_err(|e| e.to_string())?;
        let _ = fs::write(vault_dir.join("url.txt"), &item.source_path);
        let bytes = dir_size_bytes(&vault_dir);
        let mut st = shared.lock().unwrap();
        if let Some(it) = st.config.items.iter_mut().find(|i| i.id == id) {
            it.managed_dir = Some(vault_dir.to_string_lossy().into_owned());
        }
        let _ = save_config(&st.config);
        return Ok(bytes);
    }

    let src = PathBuf::from(&item.source_path);
    if !src.exists() {
        return Err("File asli sudah tidak ditemukan di lokasi lama.".into());
    }
    let vault_dir = library_storage_dir().join(&item.id);
    let new_entry = copy_into_vault(&src, &item.kind, &vault_dir)?;
    let bytes = dir_size_bytes(&vault_dir);

    let mut st = shared.lock().unwrap();
    if let Some(it) = st.config.items.iter_mut().find(|i| i.id == id) {
        it.source_path = new_entry.to_string_lossy().into_owned();
        it.managed_dir = Some(vault_dir.to_string_lossy().into_owned());
    }
    let _ = save_config(&st.config);
    let cfg_clone = st.config.clone();
    st.engine.sync_from_config(&cfg_clone);
    Ok(bytes)
}

fn save_captured_thumb(
    shared: &Arc<Mutex<SharedState>>,
    id: &str,
    data_url: &str,
) -> Result<String, String> {
    if id.contains("..") || id.contains('/') || id.contains('\\') || id.contains(':') {
        return Err("Invalid item id".into());
    }
    let (ext, b64) = if let Some(rest) = data_url.strip_prefix("data:image/jpeg;base64,") {
        ("jpg", rest)
    } else if let Some(rest) = data_url.strip_prefix("data:image/png;base64,") {
        ("png", rest)
    } else if let Some(rest) = data_url.strip_prefix("data:image/webp;base64,") {
        ("webp", rest)
    } else {
        return Err("Unsupported image data URL".into());
    };

    let bytes = decode_base64(b64).ok_or_else(|| "Invalid base64 image data".to_string())?;
    if bytes.len() < 128 || bytes.len() > 2 * 1024 * 1024 {
        return Err("Thumbnail size out of bounds".into());
    }

    let thumb_name = format!("{}.{}", id, ext);
    let thumb_file = app_data_dir().join("thumbs").join(&thumb_name);
    fs::write(&thumb_file, &bytes).map_err(|e| e.to_string())?;
    let thumb_url = format!("/thumbs/{}", thumb_name);

    let mut st = shared.lock().unwrap();
    if let Some(item) = st.config.items.iter_mut().find(|i| i.id == id) {
        item.thumb = thumb_url.clone();
        let _ = save_config(&st.config);
    }
    Ok(thumb_url)
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

fn register_remote_url(
    shared: &Arc<Mutex<SharedState>>,
    url: &str,
) -> Result<WallpaperItem, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("web-{}", stamp);
    let host = url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("Web Wallpaper");

    let vault_dir = library_storage_dir().join(&id);
    fs::create_dir_all(&vault_dir).map_err(|e| e.to_string())?;
    let _ = fs::write(vault_dir.join("url.txt"), url);

    let mut st = shared.lock().unwrap();
    let next_order = st
        .config
        .items
        .iter()
        .map(|i| i.added_order)
        .max()
        .unwrap_or(0)
        + 1;

    let item = WallpaperItem {
        id,
        title: host.to_string(),
        desc: format!("URL Web tersimpan: {}", url),
        kind: WallpaperKind::Web,
        source_path: url.to_string(),
        thumb: "/assets/orbital-eclipse.jpg".into(),
        res: "Web URL".into(),
        res_rank: 3,
        fps: 60,
        ratio: "16:9".into(),
        added_order: next_order,
        fav: false,
        fit: FitMode::Cover,
        speed: 1.0,
        volume: 0,
        ambient_a: "rgba(216, 108, 62, 0.24)".into(),
        ambient_b: "rgba(56, 72, 96, 0.24)".into(),
        managed_dir: Some(vault_dir.to_string_lossy().into_owned()),
        builtin: false,
    };
    st.config.items.insert(0, item.clone());
    let _ = save_config(&st.config);
    Ok(item)
}

fn find_first_html(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("index.html");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase());
            if matches!(ext.as_deref(), Some("html" | "htm")) {
                return Some(p);
            }
        } else if p.is_dir() {
            subdirs.push(p);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_first_html(&sub) {
            return Some(found);
        }
    }
    None
}

fn is_generic_user_dir(dir: &Path) -> bool {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.is_empty()
        || matches!(
            name.as_str(),
            "downloads" | "desktop" | "documents" | "pictures" | "videos" | "music" | "temp" | "tmp"
        )
    {
        return true;
    }
    if let Some(home) = dirs::home_dir() {
        if dir == home {
            return true;
        }
    }
    dir.parent().is_none()
}

fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    files_copied: &mut usize,
    bytes_copied: &mut u64,
) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let entries = fs::read_dir(src).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let ft = entry.file_type().map_err(|e| e.to_string())?;
        if ft.is_symlink() {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive(&sp, &dp, files_copied, bytes_copied)?;
        } else if ft.is_file() {
            *files_copied += 1;
            if *files_copied > MAX_COPY_FILES {
                return Err("Folder terlalu besar (>4096 file) untuk disalin ke library.".into());
            }
            let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
            *bytes_copied = bytes_copied.saturating_add(sz);
            if *bytes_copied > MAX_COPY_BYTES {
                return Err("Ukuran folder melebihi batas aman 600 MB.".into());
            }
            fs::copy(&sp, &dp).map_err(|e| format!("Gagal menyalin {}: {}", sp.display(), e))?;
        }
    }
    Ok(())
}

/// Copies an imported media file or dedicated web folder into Rust-WPP's managed vault directory.
fn copy_into_vault(entry: &Path, kind: &WallpaperKind, vault_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(vault_dir).map_err(|e| e.to_string())?;
    let file_name = entry
        .file_name()
        .ok_or_else(|| "Nama file tidak valid.".to_string())?;

    if *kind == WallpaperKind::Web {
        let parent = entry.parent().unwrap_or_else(|| Path::new("."));
        if !is_generic_user_dir(parent) {
            let mut files = 0usize;
            let mut bytes = 0u64;
            if copy_dir_recursive(parent, vault_dir, &mut files, &mut bytes).is_ok() {
                let target = vault_dir.join(file_name);
                if target.is_file() {
                    return Ok(target);
                }
            }
        }
    }

    let target = vault_dir.join(file_name);
    fs::copy(entry, &target).map_err(|e| format!("Gagal menyimpan ke penyimpanan aplikasi: {}", e))?;
    Ok(target)
}

pub fn import_dropped_paths(
    shared: &Arc<Mutex<SharedState>>,
    paths: Vec<PathBuf>,
) -> (usize, Option<String>) {
    let mut imported = 0usize;
    let mut first_id: Option<String> = None;
    for p in paths {
        if let Ok(item) = register_local_file(shared, &p) {
            if first_id.is_none() {
                first_id = Some(item.id);
            }
            imported += 1;
        }
    }
    (imported, first_id)
}

fn import_online_download(
    shared: &Arc<Mutex<SharedState>>,
    url: &str,
    custom_title: Option<&str>,
) -> Result<WallpaperItem, String> {
    let url_path = url.split('?').next().unwrap_or(url);
    let ext = Path::new(url_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "jpg".to_string());
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "mp4" | "webm" | "gif") {
        return Err(format!("Unsupported online file extension .{}", ext));
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let tmp_dir = std::env::temp_dir().join("rust-wpp-dl");
    let safe_stem: String = custom_title
        .unwrap_or("online-wallpaper")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(48)
        .collect();
    let tmp_file = tmp_dir.join(format!("{}-{}.{}", safe_stem, stamp, ext));
    crate::online::download_online_file(url, &tmp_file)?;
    let res = register_local_file(shared, &tmp_file);
    let _ = fs::remove_file(&tmp_file);
    res
}

fn probe_video_dimensions(path: &Path) -> Option<(u32, u32)> {
    let out = Command::new("ffprobe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=s=x:p=0",
            &path.to_string_lossy(),
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (w, h) = text.trim().split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn maybe_transcode_4k_into_vault(src: &Path, vault_dir: &Path) -> Option<PathBuf> {
    let (w, h) = probe_video_dimensions(src)?;
    if w <= 1920 && h <= 1080 {
        return None;
    }
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper");
    fs::create_dir_all(vault_dir).ok()?;
    let out_path = vault_dir.join(format!("{}-1080p.mp4", stem));
    let ok = Command::new("ffmpeg")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-y",
            "-i",
            &src.to_string_lossy(),
            "-vf",
            "scale='min(1920,iw)':-2",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "20",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-c:a",
            "copy",
            &out_path.to_string_lossy(),
        ])
        .status()
        .map(|s| s.success() && out_path.is_file())
        .unwrap_or(false);
    if ok {
        Some(out_path)
    } else {
        let _ = fs::remove_file(&out_path);
        None
    }
}

fn is_animated_webp(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 64];
    let n = f.read(&mut buf).unwrap_or(0);
    buf[..n].windows(4).any(|w| w == b"ANIM")
}

fn register_local_file(
    shared: &Arc<Mutex<SharedState>>,
    raw_path: &Path,
) -> Result<WallpaperItem, String> {
    if !raw_path.exists() {
        return Err(format!("File tidak ditemukan: {}", raw_path.display()));
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("local-{}", stamp);
    let vault_dir = library_storage_dir().join(&id);

    let mut path = raw_path.to_path_buf();
    let mut custom_title: Option<String> = None;
    let mut already_in_vault = false;

    if path.is_dir() {
        let pj = path.join("project.json");
        if pj.is_file() {
            path = pj;
        } else if let Some(html) = find_first_html(&path) {
            path = html;
        } else {
            return Err("Folder tidak berisi project.json atau index.html.".into());
        }
    }

    let initial_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if initial_ext == "json" {
        let raw_json = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let val: serde_json::Value =
            serde_json::from_str(&raw_json).map_err(|e| format!("project.json tidak valid: {}", e))?;
        if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
            custom_title = Some(t.to_string());
        }
        let rel_file = val
            .get("file")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "project.json tidak memiliki field 'file'.".to_string())?;
        path = path.parent().unwrap_or_else(|| Path::new(".")).join(rel_file);
        if !path.is_file() {
            return Err(format!("File target di project.json tidak ditemukan: {}", path.display()));
        }
    } else if initial_ext == "zip" {
        fs::create_dir_all(&vault_dir).map_err(|e| e.to_string())?;
        let ok = Command::new("tar.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-xf", &path.to_string_lossy(), "-C", &vault_dir.to_string_lossy()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = fs::remove_dir_all(&vault_dir);
            return Err("Gagal mengekstrak arsip .zip wallpaper.".into());
        }
        custom_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.replace(['-', '_'], " "));
        match find_first_html(&vault_dir) {
            Some(found) => {
                path = found;
                already_in_vault = true;
            }
            None => {
                let _ = fs::remove_dir_all(&vault_dir);
                return Err("Archive .zip does not contain an .html / index.html entry.".into());
            }
        }
    } else if initial_ext == "pkg" {
        custom_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.replace(['-', '_'], " "));
        match crate::pkg::unpack_pkg_to_dir(&path, &vault_dir) {
            Ok(found) => {
                path = found;
                already_in_vault = true;
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&vault_dir);
                return Err(e);
            }
        }
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let kind = match ext.as_str() {
        "mp4" | "webm" | "mkv" | "mov" | "avi" | "m4v" | "wmv" | "flv" | "ts" | "m2ts" | "ogv"
        | "gif" | "apng" | "bmp" | "tif" | "tiff" | "avif" | "heic" => WallpaperKind::Video,
        "webp" if is_animated_webp(&path) => WallpaperKind::Video,
        "html" | "htm" => WallpaperKind::Web,
        "wgsl" => WallpaperKind::Shader,
        "jpg" | "jpeg" | "png" | "webp" => WallpaperKind::Image,
        _ => {
            if already_in_vault {
                let _ = fs::remove_dir_all(&vault_dir);
            }
            return Err(format!(
                "Format .{} tidak didukung. Gunakan video, .gif, .html/.zip, project.json, .wgsl, atau gambar.",
                ext
            ));
        }
    };

    let downscale_4k = {
        let st = shared.lock().unwrap();
        st.config.settings.downscale_4k_on_import
    };
    let mut downscaled_1080p = false;

    // Copy (or optionally downscale 4K video -> 1080p) into managed vault so Downloads can be deleted safely.
    if !already_in_vault {
        if kind == WallpaperKind::Video && downscale_4k {
            if let Some(transcoded) = maybe_transcode_4k_into_vault(&path, &vault_dir) {
                path = transcoded;
                downscaled_1080p = true;
                already_in_vault = true;
            }
        }
    }
    if !already_in_vault {
        match copy_into_vault(&path, &kind, &vault_dir) {
            Ok(stored_path) => {
                path = stored_path;
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&vault_dir);
                return Err(e);
            }
        }
    }

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper Baru");
    let title = custom_title.unwrap_or_else(|| stem.replace(['-', '_'], " "));

    let (thumb, res) = match kind {
        WallpaperKind::Video => {
            let thumb_name = format!("{}.jpg", id);
            let thumb_file = app_data_dir().join("thumbs").join(&thumb_name);
            let extracted = Command::new("ffmpeg")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "-y",
                    "-ss",
                    "00:00:01",
                    "-i",
                    &path.to_string_lossy(),
                    "-vframes",
                    "1",
                    "-vf",
                    "scale=480:-1",
                    &thumb_file.to_string_lossy(),
                ])
                .output()
                .map(|o| o.status.success() && thumb_file.exists())
                .unwrap_or(false);
            let extracted = if extracted {
                true
            } else {
                Command::new("ffmpeg")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "-y",
                        "-i",
                        &path.to_string_lossy(),
                        "-vframes",
                        "1",
                        "-vf",
                        "scale=480:-1",
                        &thumb_file.to_string_lossy(),
                    ])
                    .output()
                    .map(|o| o.status.success() && thumb_file.exists())
                    .unwrap_or(false)
            };
            let t_url = if extracted {
                format!("/thumbs/{}", thumb_name)
            } else {
                "/assets/basalt-coast.jpg".into()
            };
            let res_label = if downscaled_1080p {
                "1080p Opt".to_string()
            } else {
                format!(".{} Local", ext.to_uppercase())
            };
            (t_url, res_label)
        }
        WallpaperKind::Image => {
            let thumb_name = format!("{}.{}", id, ext);
            let thumb_file = app_data_dir().join("thumbs").join(&thumb_name);
            let copied = fs::copy(&path, &thumb_file).is_ok();
            let dims = image::image_dimensions(&path)
                .map(|(w, h)| format!("{}x{}", w, h))
                .unwrap_or_else(|_| "Gambar".into());
            let t_url = if copied {
                format!("/thumbs/{}", thumb_name)
            } else {
                "/assets/kyoto-rain.jpg".into()
            };
            (t_url, dims)
        }
        WallpaperKind::Web => {
            let web_dir = path.parent().unwrap_or_else(|| Path::new("."));
            let t_url = if let Some(img_path) = find_web_preview_image(web_dir) {
                let p_ext = img_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("jpg");
                let thumb_name = format!("{}.{}", id, p_ext);
                let thumb_file = app_data_dir().join("thumbs").join(&thumb_name);
                if fs::copy(&img_path, &thumb_file).is_ok() {
                    format!("/thumbs/{}", thumb_name)
                } else {
                    "/assets/orbital-eclipse.jpg".into()
                }
            } else if let Some((p_ext, img_bytes)) = extract_embedded_html_image(&path) {
                let thumb_name = format!("{}.{}", id, p_ext);
                let thumb_file = app_data_dir().join("thumbs").join(&thumb_name);
                if fs::write(&thumb_file, img_bytes).is_ok() {
                    format!("/thumbs/{}", thumb_name)
                } else {
                    "/assets/orbital-eclipse.jpg".into()
                }
            } else {
                "/assets/orbital-eclipse.jpg".into()
            };
            (t_url, "Web HTML".into())
        }
        WallpaperKind::Shader => ("/assets/glass-waves.jpg".into(), "Native GPU".into()),
    };

    let mut st = shared.lock().unwrap();
    let next_order = st
        .config
        .items
        .iter()
        .map(|i| i.added_order)
        .max()
        .unwrap_or(0)
        + 1;

    let item = WallpaperItem {
        id,
        title,
        desc: format!(
            "Tersimpan di aplikasi: {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        kind: kind.clone(),
        source_path: path.to_string_lossy().into(),
        thumb,
        res,
        res_rank: 3,
        fps: 60,
        ratio: "16:9".into(),
        added_order: next_order,
        fav: false,
        fit: FitMode::Cover,
        speed: 1.0,
        volume: 0,
        ambient_a: "rgba(216, 108, 62, 0.24)".into(),
        ambient_b: "rgba(56, 72, 96, 0.24)".into(),
        managed_dir: Some(vault_dir.to_string_lossy().into_owned()),
        builtin: false,
    };

    st.config.items.insert(0, item.clone());
    let _ = save_config(&st.config);
    Ok(item)
}

fn extract_embedded_html_image(html_path: &Path) -> Option<(&'static str, Vec<u8>)> {
    let raw = fs::read_to_string(html_path).ok()?;
    let prefixes = [
        ("data:image/jpeg;base64,", "jpg"),
        ("data:image/jpg;base64,", "jpg"),
        ("data:image/png;base64,", "png"),
        ("data:image/webp;base64,", "webp"),
    ];
    let mut best: Option<(&'static str, Vec<u8>)> = None;
    for (prefix, ext) in prefixes {
        let mut search_from = 0usize;
        while let Some(rel_idx) = raw[search_from..].find(prefix) {
            let start = search_from + rel_idx + prefix.len();
            let rest = &raw[start..];
            let end_rel = rest
                .find(|c: char| matches!(c, '"' | '\'' | ')' | ' ' | '\n' | '\r'))
                .unwrap_or(rest.len());
            let b64 = &rest[..end_rel];
            if b64.len() >= 2000 && b64.len() <= 8 * 1024 * 1024 {
                if let Some(bytes) = decode_base64(b64) {
                    if best.as_ref().map(|b| bytes.len() > b.1.len()).unwrap_or(true) {
                        best = Some((ext, bytes));
                    }
                }
            }
            search_from = start + end_rel;
            if search_from >= raw.len() {
                break;
            }
        }
    }
    best
}

fn find_web_preview_image(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        if visited > 80 {
            break;
        }
        visited += 1;
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase());
            if !matches!(ext.as_deref(), Some("jpg" | "jpeg" | "png" | "webp" | "gif")) {
                continue;
            }
            let name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            if name.contains("preview") || name.contains("cover") || name.contains("thumb") {
                return Some(p);
            }
            if size >= 10_000 && best.as_ref().map(|b| size > b.0).unwrap_or(true) {
                best = Some((size, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.contains("..") && !rel.contains('\\') && !rel.contains(':') && !rel.starts_with('/')
}

fn serve_web_preview(stream: &mut TcpStream, shared: &Arc<Mutex<SharedState>>, tail: &str) {
    let Some((item_id, rel)) = tail.split_once('/') else {
        send_error(stream, 404, "Not found");
        return;
    };
    let decoded_rel = crate::web_backend::percent_decode(rel);
    if !is_safe_rel_path(&decoded_rel) {
        send_error(stream, 403, "Forbidden");
        return;
    }
    let source_path = {
        let st = shared.lock().unwrap();
        st.config
            .items
            .iter()
            .find(|i| i.id == item_id && i.kind == WallpaperKind::Web)
            .map(|i| i.source_path.clone())
    };
    let Some(src) = source_path else {
        send_error(stream, 404, "Web item not found");
        return;
    };
    let entry = PathBuf::from(&src);
    let root_dir = entry.parent().unwrap_or_else(|| Path::new("."));
    let target_rel = if decoded_rel.is_empty() || decoded_rel == "__entry__" {
        entry
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("index.html")
    } else {
        decoded_rel.as_str()
    };
    let full = root_dir.join(target_rel);
    if let (Ok(root_c), Ok(full_c)) = (fs::canonicalize(root_dir), fs::canonicalize(&full)) {
        if !full_c.starts_with(&root_c) {
            send_error(stream, 403, "Forbidden");
            return;
        }
    }
    match fs::read(&full) {
        Ok(bytes) => send_raw(stream, 200, crate::web_backend::mime_for_path(&full), &bytes),
        Err(_) => send_error(stream, 404, "Preview file not found"),
    }
}

fn serve_ui_html(stream: &mut TcpStream) {
    let ui_path = project_root_dir().join("ui").join("index.html");
    match fs::read(&ui_path) {
        Ok(bytes) => send_raw(stream, 200, "text/html; charset=utf-8", &bytes),
        Err(_) => send_error(stream, 404, "ui/index.html not found"),
    }
}

fn serve_safe_file(stream: &mut TcpStream, base: &Path, rel: &str) {
    if !is_safe_rel_path(rel) {
        send_error(stream, 403, "Forbidden");
        return;
    }
    let full = base.join(rel);
    if let (Ok(base_c), Ok(full_c)) = (fs::canonicalize(base), fs::canonicalize(&full)) {
        if !full_c.starts_with(&base_c) {
            send_error(stream, 403, "Forbidden");
            return;
        }
    }
    match fs::read(&full) {
        Ok(bytes) => {
            let mime = match full.extension().and_then(|e| e.to_str()).unwrap_or("") {
                "jpg" | "jpeg" => "image/jpeg",
                "png" => "image/png",
                "webp" => "image/webp",
                "svg" => "image/svg+xml",
                "css" => "text/css; charset=utf-8",
                "js" => "application/javascript; charset=utf-8",
                _ => "application/octet-stream",
            };
            send_raw(stream, 200, mime, &bytes);
        }
        Err(_) => send_error(stream, 404, "Asset not found"),
    }
}

fn send_ok(stream: &mut TcpStream) {
    send_json(stream, 200, &serde_json::json!({ "ok": true }));
}

fn send_json<T: Serialize>(stream: &mut TcpStream, status: u16, value: &T) {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    send_raw(stream, status, "application/json; charset=utf-8", &bytes);
}

fn send_error(stream: &mut TcpStream, status: u16, msg: &str) {
    let bytes = serde_json::to_vec(&serde_json::json!({ "error": msg }))
        .unwrap_or_else(|_| b"{\"error\":\"internal\"}".to_vec());
    send_raw(stream, status, "application/json; charset=utf-8", &bytes);
}

fn send_raw(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        reason,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

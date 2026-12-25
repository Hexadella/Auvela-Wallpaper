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
const MAX_HTTP_LINE: usize = 8 * 1024;
const MAX_COPY_FILES: usize = 4096;
const MAX_COPY_BYTES: u64 = 600 * 1024 * 1024;

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(
        h_algorithm: *mut std::ffi::c_void,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> i32;
}

#[derive(Clone)]
struct ApiServerCtx {
    api_port: u16,
    preview_port: u16,
    token: Arc<String>,
}

#[derive(Clone, Copy)]
struct PreviewServerCtx {
    api_port: u16,
    preview_port: u16,
}

fn generate_session_token() -> Result<String, String> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let mut bytes = [0u8; 16];
    // SAFETY: `bytes` is a valid 16-byte writable buffer; passing a null algorithm handle with
    // BCRYPT_USE_SYSTEM_PREFERRED_RNG instructs Windows CNG to fill it from the OS CSPRNG.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(format!(
            "BCryptGenRandom failed with NTSTATUS 0x{:08X}",
            status as u32
        ));
    }
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    Ok(hex)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Default)]
struct ParsedHeaders {
    content_len: usize,
    host: Option<String>,
    origin: Option<String>,
    sec_fetch_site: Option<String>,
    sec_fetch_dest: Option<String>,
    content_type: Option<String>,
    token: Option<String>,
}

fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    max_bytes: usize,
) -> Result<Option<String>, (u16, &'static str)> {
    let mut line = String::new();
    let n = reader
        .take((max_bytes + 1) as u64)
        .read_line(&mut line)
        .map_err(|_| (400u16, "Malformed HTTP line"))?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > max_bytes {
        return Err((431, "Request header or line too large"));
    }
    Ok(Some(line))
}

fn read_http_headers(
    reader: &mut BufReader<TcpStream>,
) -> Result<ParsedHeaders, (u16, &'static str)> {
    let mut hdrs = ParsedHeaders::default();
    let mut header_count = 0usize;
    let mut seen_content_len = false;
    loop {
        header_count += 1;
        if header_count > 128 {
            return Err((400, "Too many headers"));
        }
        let Some(line) = read_bounded_line(reader, MAX_HTTP_LINE)? else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            return Err((400, "Malformed header"));
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("content-length") {
            if seen_content_len {
                return Err((400, "Duplicate Content-Length"));
            }
            seen_content_len = true;
            hdrs.content_len = val.parse().map_err(|_| (400u16, "Invalid Content-Length"))?;
        } else if key.eq_ignore_ascii_case("host") {
            if hdrs.host.is_some() {
                return Err((400, "Duplicate Host header"));
            }
            hdrs.host = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("origin") {
            if hdrs.origin.is_some() {
                return Err((400, "Duplicate Origin header"));
            }
            hdrs.origin = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("sec-fetch-site") {
            hdrs.sec_fetch_site = Some(val.to_ascii_lowercase());
        } else if key.eq_ignore_ascii_case("sec-fetch-dest") {
            hdrs.sec_fetch_dest = Some(val.to_ascii_lowercase());
        } else if key.eq_ignore_ascii_case("content-type") {
            hdrs.content_type = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("x-auvela-token") {
            if hdrs.token.is_some() {
                return Err((400, "Duplicate token header"));
            }
            hdrs.token = Some(val.to_string());
        }
    }
    Ok(hdrs)
}

fn is_valid_host(host: Option<&str>, expected_port: u16) -> bool {
    let expected = format!("127.0.0.1:{}", expected_port);
    host.map(|h| h.eq_ignore_ascii_case(&expected))
        .unwrap_or(false)
}

fn is_json_content_type(ct: Option<&str>) -> bool {
    ct.map(|raw| {
        raw.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/json")
    })
    .unwrap_or(false)
}

pub struct SharedState {
    pub config: AppConfig,
    pub engine: WallpaperEngine,
    pub storage_cache: Option<(HashMap<String, u64>, u64)>,
}

impl SharedState {
    pub fn invalidate_storage_cache(&mut self) {
        self.storage_cache = None;
    }

    pub fn ensure_storage_cache(&mut self) {
        if self.storage_cache.is_some() {
            return;
        }
        let stats = compute_storage_stats(&self.config.items);
        self.storage_cache = Some(stats);
    }
}

fn compute_storage_stats(items: &[WallpaperItem]) -> (HashMap<String, u64>, u64) {
    let mut item_storage_bytes = HashMap::new();
    let mut total_storage_bytes = 0u64;
    for item in items {
        if let Some(ref mdir) = item.managed_dir {
            let sz = dir_size_bytes(Path::new(mdir));
            item_storage_bytes.insert(item.id.clone(), sz);
            total_storage_bytes = total_storage_bytes.saturating_add(sz);
        }
    }
    (item_storage_bytes, total_storage_bytes)
}

#[derive(Serialize)]
struct StateResponse<'a> {
    app_version: &'static str,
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
    item_storage_bytes: &'a HashMap<String, u64>,
    host_ram_bytes: u64,
    worker_ram_bytes: u64,
    active_workers: usize,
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
    shader_hue: Option<f32>,
    shader_brightness: Option<f32>,
    shader_intensity: Option<f32>,
    video_brightness: Option<i32>,
    video_contrast: Option<i32>,
    video_saturation: Option<i32>,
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

#[derive(Deserialize)]
struct OpenReleaseReq {
    url: String,
}

#[derive(Deserialize)]
struct TrimLoopReq {
    id: String,
    start_sec: f32,
    duration_sec: f32,
    #[serde(default = "default_trim_crossfade")]
    crossfade: bool,
}

fn default_trim_crossfade() -> bool {
    true
}

pub fn start_server(shared: Arc<Mutex<SharedState>>) -> Result<(u16, String), String> {
    let (api_port, _, token) = start_server_with_info(shared)?;
    Ok((api_port, token))
}

fn start_server_with_info(
    shared: Arc<Mutex<SharedState>>,
) -> Result<(u16, u16, String), String> {
    let token = generate_session_token()?;
    let api_listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Failed binding IPC port: {}", e))?;
    let api_port = api_listener.local_addr().map_err(|e| e.to_string())?.port();

    let preview_listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed binding preview port: {}", e))?;
    let preview_port = preview_listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();

    let api_ctx = ApiServerCtx {
        api_port,
        preview_port,
        token: Arc::new(token.clone()),
    };
    let preview_ctx = PreviewServerCtx {
        api_port,
        preview_port,
    };

    let shared_api = shared.clone();
    thread::spawn(move || {
        for stream in api_listener.incoming().flatten() {
            let shared_c = shared_api.clone();
            let ctx_c = api_ctx.clone();
            thread::spawn(move || handle_api_client(stream, shared_c, ctx_c));
        }
    });

    thread::spawn(move || {
        for stream in preview_listener.incoming().flatten() {
            let shared_c = shared.clone();
            thread::spawn(move || handle_preview_client(stream, shared_c, preview_ctx));
        }
    });

    Ok((api_port, preview_port, token))
}

fn handle_preview_client(
    mut stream: TcpStream,
    shared: Arc<Mutex<SharedState>>,
    ctx: PreviewServerCtx,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let request_line = match read_bounded_line(&mut reader, MAX_HTTP_LINE) {
        Ok(Some(l)) => l,
        Ok(None) => return,
        Err((code, msg)) => {
            send_preview_error(&mut stream, ctx.api_port, code, msg);
            return;
        }
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let raw_path = parts[1].split_once('?').map(|(p, _)| p).unwrap_or(parts[1]);

    let hdrs = match read_http_headers(&mut reader) {
        Ok(h) => h,
        Err((code, msg)) => {
            send_preview_error(&mut stream, ctx.api_port, code, msg);
            return;
        }
    };

    if !is_valid_host(hdrs.host.as_deref(), ctx.preview_port) {
        send_preview_error(&mut stream, ctx.api_port, 403, "Forbidden host");
        return;
    }

    if method != "GET" {
        send_preview_error(&mut stream, ctx.api_port, 405, "Method not allowed");
        return;
    }

    if let Some(tail) = raw_path.strip_prefix("/web-preview/") {
        serve_web_preview(&mut stream, &shared, tail, ctx.api_port);
    } else {
        send_preview_error(&mut stream, ctx.api_port, 404, "Not found");
    }
}

fn handle_api_client(
    mut stream: TcpStream,
    shared: Arc<Mutex<SharedState>>,
    ctx: ApiServerCtx,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let request_line = match read_bounded_line(&mut reader, MAX_HTTP_LINE) {
        Ok(Some(l)) => l,
        Ok(None) => return,
        Err((code, msg)) => {
            send_error(&mut stream, code, msg);
            return;
        }
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let (raw_path, query_str) = match parts[1].split_once('?') {
        Some((p, q)) => (p, q),
        None => (parts[1], ""),
    };

    let hdrs = match read_http_headers(&mut reader) {
        Ok(h) => h,
        Err((code, msg)) => {
            send_error(&mut stream, code, msg);
            return;
        }
    };

    if !is_valid_host(hdrs.host.as_deref(), ctx.api_port) {
        send_error(&mut stream, 403, "Forbidden host");
        return;
    }

    let expected_origin = format!("http://127.0.0.1:{}", ctx.api_port);

    if raw_path.starts_with("/api/") {
        if method != "GET" && method != "POST" {
            send_error(&mut stream, 405, "Method not allowed");
            return;
        }
        let token_ok = hdrs
            .token
            .as_deref()
            .map(|t| constant_time_eq(t.as_bytes(), ctx.token.as_bytes()))
            .unwrap_or(false);
        if !token_ok {
            send_error(&mut stream, 403, "Missing or invalid session token");
            return;
        }
        if let Some(ref origin) = hdrs.origin {
            if !origin.eq_ignore_ascii_case(&expected_origin) {
                send_error(&mut stream, 403, "Forbidden origin");
                return;
            }
        }
        if let Some(ref site) = hdrs.sec_fetch_site {
            if site != "same-origin" && site != "none" {
                send_error(&mut stream, 403, "Forbidden fetch site");
                return;
            }
        }
        if method == "POST" && !is_json_content_type(hdrs.content_type.as_deref()) {
            send_error(&mut stream, 415, "Content-Type must be application/json");
            return;
        }
    } else if raw_path == "/" || raw_path == "/index.html" {
        if let Some(ref origin) = hdrs.origin {
            if !origin.eq_ignore_ascii_case(&expected_origin) {
                send_error(&mut stream, 403, "Forbidden origin");
                return;
            }
        }
        if let Some(ref site) = hdrs.sec_fetch_site {
            if site != "same-origin" && site != "none" {
                send_error(&mut stream, 403, "Forbidden fetch site");
                return;
            }
        }
        if let Some(ref dest) = hdrs.sec_fetch_dest {
            if dest != "document" {
                send_error(&mut stream, 403, "UI cannot be embedded");
                return;
            }
        }
    }

    if hdrs.content_len > MAX_HTTP_BODY {
        send_error(&mut stream, 413, "Payload too large");
        return;
    }

    let mut body = vec![0u8; hdrs.content_len];
    if hdrs.content_len > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    match (method, raw_path) {
        ("GET", "/") | ("GET", "/index.html") => serve_ui_html(&mut stream, &ctx),
        ("GET", p) if p.starts_with("/assets/") => {
            let rel = p.trim_start_matches("/assets/");
            serve_safe_file(&mut stream, &project_root_dir().join("design").join("assets"), rel);
        }
        ("GET", p) if p.starts_with("/thumbs/") => {
            let rel = p.trim_start_matches("/thumbs/");
            serve_safe_file(&mut stream, &app_data_dir().join("thumbs"), rel);
        }
        ("GET", "/api/state") => {
            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
            st.engine.refresh_monitors();
            let last_error = st.engine.get_last_error();
            let storage_root = library_storage_dir();
            st.ensure_storage_cache();
            let empty_map = HashMap::new();
            let (item_storage_bytes, total_storage_bytes) = match st.storage_cache.as_ref() {
                Some((map, total)) => (map, *total),
                None => (&empty_map, 0),
            };
            let (host_ram_bytes, worker_ram_bytes, active_workers) = st.engine.active_ram_bytes();
            let resp = StateResponse {
                app_version: env!("CARGO_PKG_VERSION"),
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
                host_ram_bytes,
                worker_ram_bytes,
                active_workers,
            };
            send_json(&mut stream, 200, &resp);
        }
        ("GET", "/api/metrics") => {
            let st = shared.lock().unwrap_or_else(|e| e.into_inner());
            let (host_ram_bytes, worker_ram_bytes, active_workers) = st.engine.active_ram_bytes();
            send_json(
                &mut stream,
                200,
                &serde_json::json!({
                    "host_ram_bytes": host_ram_bytes,
                    "worker_ram_bytes": worker_ram_bytes,
                    "active_workers": active_workers,
                    "auto_paused": st.engine.auto_paused,
                    "app_stopped": st.engine.app_stopped,
                    "igpu_first": st.config.settings.igpu_first,
                    "pause_fullscreen": st.config.settings.pause_fullscreen,
                }),
            );
        }
        ("POST", "/api/apply") => {
            if let Ok(req) = serde_json::from_slice::<ApplyReq>(&body) {
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
            let next = !st.engine.global_paused;
            let cfg_c = st.config.clone();
            st.engine.set_global_paused(next, &cfg_c);
            send_json(&mut stream, 200, &serde_json::json!({ "global_paused": next }));
        }
        ("POST", "/api/next") => {
            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
            let mut source = String::new();
            for pair in query_str.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    let dec = crate::web_backend::percent_decode(&v.replace('+', " "));
                    if k == "q" {
                        q = dec;
                    } else if k == "page" {
                        page = dec.parse().unwrap_or(1);
                    } else if k == "source" {
                        source = dec;
                    }
                }
            }
            let res = if source.eq_ignore_ascii_case("videos") {
                crate::online::search_online_videos(&q, page)
            } else {
                crate::online::search_wallhaven(&q, page)
            };
            match res {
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
            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
            st.config.assignments.clear();
            let _ = save_config(&st.config);
            st.engine.stop_all();
            send_ok(&mut stream);
        }
        ("POST", "/api/item/update") => {
            if let Ok(req) = serde_json::from_slice::<UpdateItemReq>(&body) {
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
                    if let Some(v) = req.shader_hue {
                        if v.is_finite() {
                            item.shader_hue = v.clamp(-180.0, 180.0);
                        }
                    }
                    if let Some(v) = req.shader_brightness {
                        if v.is_finite() {
                            item.shader_brightness = v.clamp(0.3, 1.7);
                        }
                    }
                    if let Some(v) = req.shader_intensity {
                        if v.is_finite() {
                            item.shader_intensity = v.clamp(0.0, 2.0);
                        }
                    }
                    if let Some(v) = req.video_brightness {
                        item.video_brightness = v.clamp(-100, 100);
                    }
                    if let Some(v) = req.video_contrast {
                        item.video_contrast = v.clamp(-100, 100);
                    }
                    if let Some(v) = req.video_saturation {
                        item.video_saturation = v.clamp(-100, 100);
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
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
                .set_title("Select Wallpaper File - Auvela Wallpaper")
                .add_filter(
                    "All Wallpapers",
                    &[
                        "mp4", "webm", "mkv", "mov", "avi", "m4v", "wmv", "flv", "ts", "m2ts",
                        "ogv", "gif", "apng", "html", "htm", "zip", "pkg", "auvela", "json",
                        "wgsl", "jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "avif", "heic",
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
                let lower = raw.to_ascii_lowercase();
                let res = if lower.starts_with("http://") {
                    Err("Hanya URL https:// yang diizinkan (http:// tidak didukung).".into())
                } else if lower.starts_with("https://") {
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
        ("POST", "/api/update/check") => {
            match crate::online::check_github_release(env!("CARGO_PKG_VERSION")) {
                Ok(res) => send_json(&mut stream, 200, &res),
                Err(e) => send_error(&mut stream, 502, &e),
            }
        }
        ("POST", "/api/update/open") => {
            if let Ok(req) = serde_json::from_slice::<OpenReleaseReq>(&body) {
                if !crate::online::is_valid_release_url(&req.url) {
                    send_error(&mut stream, 400, "Only official Auvela Wallpaper GitHub release URLs can be opened.");
                } else {
                    let _ = Command::new(system_explorer_path()).arg(&req.url).spawn();
                    send_json(&mut stream, 200, &serde_json::json!({ "ok": true }));
                }
            } else {
                send_error(&mut stream, 400, "Invalid release URL payload");
            }
        }
        ("POST", "/api/backup/export") => {
            let picked = rfd::FileDialog::new()
                .set_title("Export Backup - Auvela Wallpaper")
                .add_filter("Auvela Backup (.zip)", &["zip"])
                .set_file_name("auvela-wallpaper-backup.zip")
                .save_file();
            match picked {
                Some(dest) => {
                    let cfg_snapshot = {
                        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
                        st.config.clone()
                    };
                    match crate::backup::export_backup_zip(&cfg_snapshot, &dest) {
                        Ok(summary) => send_json(&mut stream, 200, &summary),
                        Err(e) => send_error(&mut stream, 400, &e),
                    }
                }
                None => send_json(&mut stream, 200, &serde_json::json!({ "cancelled": true })),
            }
        }
        ("POST", "/api/backup/restore") => {
            let picked = rfd::FileDialog::new()
                .set_title("Restore Backup - Auvela Wallpaper")
                .add_filter("Auvela Backup (.zip)", &["zip"])
                .pick_file();
            match picked {
                Some(src) => {
                    // Stop running workers first so locked media files in library/ can be overwritten cleanly.
                    {
                        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                        st.engine.stop_all();
                    }
                    let root = project_root_dir();
                    match crate::backup::restore_backup_zip(&src, &root) {
                        Ok((restored_cfg, summary)) => {
                            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                            let run_startup = restored_cfg.settings.run_startup;
                            let igpu = restored_cfg.settings.igpu_first;
                            st.config = restored_cfg;
                            st.invalidate_storage_cache();
                            let _ = set_windows_startup(run_startup);
                            let _ = save_config(&st.config);
                            st.engine.refresh_gpu_info(igpu);
                            let cfg_clone = st.config.clone();
                            st.engine.sync_from_config(&cfg_clone);
                            send_json(&mut stream, 200, &summary);
                        }
                        Err(e) => {
                            // Restore active wallpapers from existing config if restore failed.
                            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                            let cfg_clone = st.config.clone();
                            st.engine.sync_from_config(&cfg_clone);
                            send_error(&mut stream, 400, &e);
                        }
                    }
                }
                None => send_json(&mut stream, 200, &serde_json::json!({ "cancelled": true })),
            }
        }
        ("POST", "/api/video/trim-loop") => {
            if let Ok(req) = serde_json::from_slice::<TrimLoopReq>(&body) {
                match create_trimmed_loop_item(&shared, &req) {
                    Ok(item) => send_json(&mut stream, 200, &item),
                    Err(e) => send_error(&mut stream, 400, &e),
                }
            } else {
                send_error(&mut stream, 400, "Invalid trim-loop payload");
            }
        }
        ("POST", "/api/pack/export") => {
            if let Ok(req) = serde_json::from_slice::<ItemIdReq>(&body) {
                let item_opt = {
                    let st = shared.lock().unwrap_or_else(|e| e.into_inner());
                    st.config.items.iter().find(|i| i.id == req.id).cloned()
                };
                match item_opt {
                    Some(item) => {
                        let safe_name: String = item
                            .title
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                            .take(48)
                            .collect();
                        let default_file = format!(
                            "{}.auvela",
                            if safe_name.trim_matches('-').is_empty() { "wallpaper" } else { safe_name.trim_matches('-') }
                        );
                        let picked = rfd::FileDialog::new()
                            .set_title("Export Auvela Pack (.auvela)")
                            .add_filter("Auvela Wallpaper Pack (.auvela)", &["auvela"])
                            .set_file_name(&default_file)
                            .save_file();
                        match picked {
                            Some(dest) => match crate::backup::export_auvela_pack(&item, &project_root_dir(), &dest) {
                                Ok(summary) => send_json(&mut stream, 200, &summary),
                                Err(e) => send_error(&mut stream, 400, &e),
                            },
                            None => send_json(&mut stream, 200, &serde_json::json!({ "cancelled": true })),
                        }
                    }
                    None => send_error(&mut stream, 404, "Wallpaper tidak ditemukan."),
                }
            } else {
                send_error(&mut stream, 400, "Invalid pack export payload");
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

fn system_explorer_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("explorer.exe")
}

/// Opens Explorer at a directory using raw_arg so paths with spaces never fall back to Documents.
fn open_in_explorer_dir(dir: &Path) {
    let clean = normalize_explorer_path(dir);
    let _ = Command::new(system_explorer_path())
        .raw_arg(format!("\"{}\"", clean))
        .spawn();
}

/// Opens Explorer highlighting a specific file; quotes must come AFTER /select, for explorer.exe.
fn open_in_explorer_select(file: &Path) {
    let clean = normalize_explorer_path(file);
    let _ = Command::new(system_explorer_path())
        .raw_arg(format!("/select,\"{}\"", clean))
        .spawn();
}

fn reveal_item_in_explorer(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<(), String> {
    let (source_path, managed_dir) = {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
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

/// Strictly verifies a path is a direct child of Auvela Wallpaper's owned vault before permanent deletion.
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
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
        st.invalidate_storage_cache();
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

fn is_safe_item_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains("..")
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains(':')
        && !id.contains('\0')
}

fn migrate_item_to_library(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<u64, String> {
    if !is_safe_item_id(id) {
        return Err("ID item tidak valid.".into());
    }
    let item = {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.config
            .items
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .ok_or_else(|| "Item tidak ditemukan.".to_string())?
    };
    if !is_safe_item_id(&item.id) {
        return Err("ID item tidak valid.".into());
    }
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
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(it) = st.config.items.iter_mut().find(|i| i.id == id) {
            it.managed_dir = Some(vault_dir.to_string_lossy().into_owned());
        }
        st.invalidate_storage_cache();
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

    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(it) = st.config.items.iter_mut().find(|i| i.id == id) {
        it.source_path = new_entry.to_string_lossy().into_owned();
        it.managed_dir = Some(vault_dir.to_string_lossy().into_owned());
    }
    st.invalidate_storage_cache();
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
    if !is_safe_item_id(id) {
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

    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
    if !url.to_ascii_lowercase().starts_with("https://")
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Hanya URL https:// yang valid yang diizinkan.".into());
    }
    let after_scheme = &url[8..];
    let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.contains('@') || host.contains('\\') {
        return Err("Host URL https:// tidak valid.".into());
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("web-{}", stamp);

    let vault_dir = library_storage_dir().join(&id);
    fs::create_dir_all(&vault_dir).map_err(|e| e.to_string())?;
    let _ = fs::write(vault_dir.join("url.txt"), url);

    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
        shader_hue: 0.0,
        shader_brightness: 1.0,
        shader_intensity: 1.0,
        video_brightness: 0,
        video_contrast: 0,
        video_saturation: 0,
    };
    st.config.items.insert(0, item.clone());
    st.invalidate_storage_cache();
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

/// Copies an imported media file or dedicated web folder into Auvela Wallpaper's managed vault directory.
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
    let tmp_dir = std::env::temp_dir().join("auvela-wallpaper-dl");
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

const FFMPEG_PROTOCOL_WHITELIST: [&str; 2] = ["-protocol_whitelist", "file,crypto,data"];

fn build_ffmpeg_trim_loop_args(
    src: &Path,
    out: &Path,
    start_sec: f32,
    duration_sec: f32,
    crossfade: bool,
) -> Result<Vec<String>, String> {
    if !start_sec.is_finite() || !(0.0..=86_400.0).contains(&start_sec) {
        return Err("Waktu mulai (start_sec) tidak valid.".into());
    }
    if !duration_sec.is_finite() || !(2.0..=60.0).contains(&duration_sec) {
        return Err("Durasi loop harus antara 2 sampai 60 detik.".into());
    }
    let src_str = src.to_string_lossy().into_owned();
    let out_str = out.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec![
        FFMPEG_PROTOCOL_WHITELIST[0].to_string(),
        FFMPEG_PROTOCOL_WHITELIST[1].to_string(),
        "-y".to_string(),
    ];

    if crossfade {
        let fade = 0.50f32;
        let fetch_dur = duration_sec + fade;
        let xfade_offset = (duration_sec - fade).max(0.5);
        let filter = format!(
            "[0:v]split[v1][v2];[v1]trim=start={fade:.2}:duration={dur:.2},setpts=PTS-STARTPTS[main];[v2]trim=start=0:duration={fade:.2},setpts=PTS-STARTPTS[head];[main][head]xfade=transition=fade:duration={fade:.2}:offset={off:.2},format=yuv420p[outv]",
            fade = fade,
            dur = duration_sec,
            off = xfade_offset
        );
        args.extend([
            "-ss".to_string(),
            format!("{:.2}", start_sec),
            "-t".to_string(),
            format!("{:.2}", fetch_dur),
            "-i".to_string(),
            src_str,
            "-filter_complex".to_string(),
            filter,
            "-map".to_string(),
            "[outv]".to_string(),
            "-c:v".to_string(),
            "libx264".to_string(),
            "-preset".to_string(),
            "veryfast".to_string(),
            "-crf".to_string(),
            "20".to_string(),
            "-an".to_string(),
            "-movflags".to_string(),
            "+faststart".to_string(),
            out_str,
        ]);
    } else {
        args.extend([
            "-ss".to_string(),
            format!("{:.2}", start_sec),
            "-t".to_string(),
            format!("{:.2}", duration_sec),
            "-i".to_string(),
            src_str,
            "-c:v".to_string(),
            "libx264".to_string(),
            "-preset".to_string(),
            "veryfast".to_string(),
            "-crf".to_string(),
            "20".to_string(),
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "128k".to_string(),
            "-movflags".to_string(),
            "+faststart".to_string(),
            out_str,
        ]);
    }
    Ok(args)
}

fn create_trimmed_loop_item(
    shared: &Arc<Mutex<SharedState>>,
    req: &TrimLoopReq,
) -> Result<WallpaperItem, String> {
    let (src_path, orig_title) = {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
        let item = st
            .config
            .items
            .iter()
            .find(|i| i.id == req.id)
            .ok_or_else(|| "Wallpaper video tidak ditemukan.".to_string())?;
        if item.kind != WallpaperKind::Video {
            return Err("Trim & Seamless Loop hanya tersedia untuk wallpaper Video.".into());
        }
        (PathBuf::from(&item.source_path), item.title.clone())
    };
    if !src_path.is_file() {
        return Err("File video sumber tidak ditemukan di disk.".into());
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let tmp_dir = std::env::temp_dir().join("auvela-trim");
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Gagal membuat folder temp trim: {}", e))?;
    let tmp_out = tmp_dir.join(format!("loop-{}.mp4", stamp));

    let args = build_ffmpeg_trim_loop_args(
        &src_path,
        &tmp_out,
        req.start_sec,
        req.duration_sec,
        req.crossfade,
    )?;

    let status = Command::new("ffmpeg")
        .creation_flags(CREATE_NO_WINDOW)
        .args(&args)
        .status()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "FFmpeg tidak ditemukan di PATH. Pasang FFmpeg terlebih dahulu untuk Trim & Seamless Loop.".to_string()
            } else {
                format!("Gagal menjalankan FFmpeg: {}", e)
            }
        })?;

    if !status.success() || !tmp_out.is_file() {
        let _ = fs::remove_file(&tmp_out);
        return Err("FFmpeg gagal memproses video (pastikan durasi video cukup panjang).".into());
    }

    let res = register_local_file(shared, &tmp_out);
    let _ = fs::remove_file(&tmp_out);

    let mut item = res?;
    let loop_title = if req.crossfade {
        format!("{} (Seamless Loop)", orig_title)
    } else {
        format!("{} (Trimmed)", orig_title)
    };
    {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stored) = st.config.items.iter_mut().find(|i| i.id == item.id) {
            stored.title = loop_title.clone();
            item.title = loop_title;
        }
        let _ = save_config(&st.config);
    }
    Ok(item)
}

fn probe_video_dimensions(path: &Path) -> Option<(u32, u32)> {
    let out = Command::new("ffprobe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(FFMPEG_PROTOCOL_WHITELIST)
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
        .args(FFMPEG_PROTOCOL_WHITELIST)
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

fn resolve_safe_project_file(project_dir: &Path, rel_file: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    let trimmed = rel_file.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return Err("Path 'file' di project.json tidak valid atau tidak diizinkan.".into());
    }

    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return Err("Path 'file' di project.json tidak boleh absolut.".into());
    }

    let mut clean_rel = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => clean_rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Path 'file' di project.json keluar dari folder proyek.".into());
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err("Path 'file' di project.json kosong.".into());
    }

    let canon_root = fs::canonicalize(project_dir)
        .map_err(|_| "Folder project.json tidak valid.".to_string())?;
    let candidate = canon_root.join(&clean_rel);
    let canon_target = fs::canonicalize(&candidate)
        .map_err(|_| "File target di project.json tidak ditemukan.".to_string())?;

    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err("File target di project.json berada di luar folder proyek.".into());
    }
    Ok(canon_target)
}

struct ZipEntryMeta {
    rel_path: PathBuf,
    is_dir: bool,
    method: u16,
    comp_size: u64,
    uncomp_size: u64,
    local_header_offset: u64,
}

/// Parses and validates a ZIP archive's offset-0 signature and Central Directory before extraction
/// to block polyglot archives, Zip Bombs, Zip Slip path traversal, encryption, and UNIX symlinks.
fn parse_and_validate_zip_entries(file: &mut fs::File) -> Result<(u64, Vec<ZipEntryMeta>), String> {
    use std::io::{Seek, SeekFrom};
    use std::path::Component;

    let file_len = file
        .metadata()
        .map_err(|e| format!("Gagal membaca metadata .zip: {}", e))?
        .len();
    if file_len < 22 {
        return Err("Arsip .zip tidak valid atau terlalu pendek.".into());
    }

    // Require Local File Header signature PK\x03\x04 at offset 0 to reject polyglot archives (.tar.gz/.7z + ZIP tail).
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if magic != [0x50, 0x4B, 0x03, 0x04] {
        return Err("Header awal .zip tidak valid (bukan arsip ZIP murni di offset 0).".into());
    }

    let tail_len = file_len.min(65_557) as usize;
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).map_err(|e| e.to_string())?;

    let mut eocd_rel: Option<usize> = None;
    for i in (0..=tail_len.saturating_sub(22)).rev() {
        if tail[i..i + 4] == [0x50, 0x4B, 0x05, 0x06] {
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            if i + 22 + comment_len == tail_len {
                eocd_rel = Some(i);
                break;
            }
        }
    }
    let eocd_idx =
        eocd_rel.ok_or_else(|| "Header Central Directory .zip tidak ditemukan.".to_string())?;
    let eocd = &tail[eocd_idx..eocd_idx + 22];
    let eocd_abs = tail_start + eocd_idx as u64;

    let disk_num = u16::from_le_bytes([eocd[4], eocd[5]]);
    let cd_start_disk = u16::from_le_bytes([eocd[6], eocd[7]]);
    let entries_on_disk = u16::from_le_bytes([eocd[8], eocd[9]]);
    let total_entries = u16::from_le_bytes([eocd[10], eocd[11]]);
    let cd_size = u64::from(u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]));
    let cd_offset = u64::from(u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]));

    if disk_num != 0 || cd_start_disk != 0 || entries_on_disk != total_entries {
        return Err("Arsip .zip multi-disk tidak didukung.".into());
    }
    if total_entries == 0
        || total_entries == u16::MAX
        || cd_size == u64::from(u32::MAX)
        || cd_offset == u64::from(u32::MAX)
    {
        return Err("Arsip .zip kosong atau memakai ekstensi ZIP64 yang tidak didukung.".into());
    }
    if usize::from(total_entries) > MAX_COPY_FILES {
        return Err("Jumlah file di dalam arsip .zip melebihi batas aman 4096 file.".into());
    }
    if cd_size > 16 * 1024 * 1024
        || cd_offset
            .checked_add(cd_size)
            .map(|end| end > eocd_abs)
            .unwrap_or(true)
    {
        return Err("Struktur Central Directory .zip rusak atau melebihi batas.".into());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| e.to_string())?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd).map_err(|e| e.to_string())?;

    let mut entries = Vec::with_capacity(usize::from(total_entries));
    let mut pos = 0usize;
    let mut total_uncompressed = 0u64;
    for _ in 0..total_entries {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4B, 0x01, 0x02] {
            return Err("Entry Central Directory .zip rusak.".into());
        }
        let version_made_by = u16::from_le_bytes([cd[pos + 4], cd[pos + 5]]);
        let flags = u16::from_le_bytes([cd[pos + 8], cd[pos + 9]]);
        let method = u16::from_le_bytes([cd[pos + 10], cd[pos + 11]]);
        let comp_size = u64::from(u32::from_le_bytes([
            cd[pos + 20],
            cd[pos + 21],
            cd[pos + 22],
            cd[pos + 23],
        ]));
        let uncomp_size = u64::from(u32::from_le_bytes([
            cd[pos + 24],
            cd[pos + 25],
            cd[pos + 26],
            cd[pos + 27],
        ]));
        let name_len = usize::from(u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]));
        let extra_len = usize::from(u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]));
        let comment_len = usize::from(u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]));
        let ext_attr = u32::from_le_bytes([
            cd[pos + 38],
            cd[pos + 39],
            cd[pos + 40],
            cd[pos + 41],
        ]);
        let local_header_offset = u64::from(u32::from_le_bytes([
            cd[pos + 42],
            cd[pos + 43],
            cd[pos + 44],
            cd[pos + 45],
        ]));

        if (flags & 0x0001) != 0 {
            return Err("Arsip .zip terenkripsi tidak didukung.".into());
        }
        if !matches!(method, 0 | 8) {
            return Err(format!(
                "Metode kompresi .zip ({}) tidak didukung (hanya Store/Deflate).",
                method
            ));
        }
        if comp_size == u64::from(u32::MAX)
            || uncomp_size == u64::from(u32::MAX)
            || local_header_offset == u64::from(u32::MAX)
        {
            return Err("Entry .zip berukuran ZIP64 tidak didukung.".into());
        }
        if local_header_offset >= cd_offset {
            return Err("Offset Local File Header .zip tidak valid.".into());
        }
        if method == 0 && comp_size != uncomp_size {
            return Err("Ukuran entry Store .zip tidak konsisten.".into());
        }
        let host_os = version_made_by >> 8;
        let unix_mode = (ext_attr >> 16) & 0o170000;
        if host_os == 3
            && matches!(
                unix_mode,
                0o120000 | 0o060000 | 0o020000 | 0o010000 | 0o140000
            )
        {
            return Err("Arsip .zip mengandung symlink atau file khusus yang tidak diizinkan.".into());
        }

        let name_end = pos
            .checked_add(46)
            .and_then(|v| v.checked_add(name_len))
            .ok_or_else(|| "Offset nama entry .zip overflow.".to_string())?;
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "Offset entry .zip overflow.".to_string())?;
        if next_pos > cd.len() {
            return Err("Header entry .zip terpotong.".into());
        }

        let name = std::str::from_utf8(&cd[pos + 46..name_end])
            .map_err(|_| "Nama file di dalam .zip bukan UTF-8 valid.".to_string())?;
        if name.is_empty()
            || name.starts_with('/')
            || name.starts_with('\\')
            || name.contains(':')
            || name.contains('\0')
        {
            return Err("Arsip .zip mengandung path berbahaya.".into());
        }
        let is_dir = name.ends_with('/') || name.ends_with('\\');
        let norm = name.replace('\\', "/");
        let mut clean_rel = PathBuf::new();
        for comp in Path::new(&norm).components() {
            match comp {
                Component::Normal(part) => clean_rel.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err("Arsip .zip mengandung path traversal (..).".into());
                }
            }
        }
        if clean_rel.as_os_str().is_empty() {
            return Err("Nama entry .zip kosong setelah normalisasi.".into());
        }

        total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
        if total_uncompressed > MAX_COPY_BYTES {
            return Err("Ukuran ekstraksi arsip .zip melebihi batas aman 600 MB.".into());
        }

        entries.push(ZipEntryMeta {
            rel_path: clean_rel,
            is_dir,
            method,
            comp_size,
            uncomp_size,
            local_header_offset,
        });
        pos = next_pos;
    }

    Ok((file_len, entries))
}

#[cfg(test)]
fn validate_zip_archive(zip_path: &Path) -> Result<(), String> {
    let mut file = fs::File::open(zip_path).map_err(|e| format!("Gagal membuka .zip: {}", e))?;
    parse_and_validate_zip_entries(&mut file)?;
    Ok(())
}

fn stream_bounded_zip_entry<R: Read>(
    reader: &mut R,
    out_file: &mut fs::File,
    claimed_uncomp: u64,
    total_written: &mut u64,
) -> Result<(), String> {
    let mut buf = [0u8; 65_536];
    let mut entry_written = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Gagal mendekompresi entry .zip: {}", e))?;
        if n == 0 {
            break;
        }
        let chunk = n as u64;
        entry_written = entry_written.saturating_add(chunk);
        *total_written = total_written.saturating_add(chunk);
        if entry_written > claimed_uncomp {
            return Err(
                "Ukuran dekompresi entry .zip melebihi header (terindikasi Zip Bomb).".into(),
            );
        }
        if *total_written > MAX_COPY_BYTES {
            return Err("Total ukuran ekstraksi arsip .zip melebihi batas aman 600 MB.".into());
        }
        out_file
            .write_all(&buf[..n])
            .map_err(|e| format!("Gagal menulis file ekstraksi .zip: {}", e))?;
    }
    if entry_written != claimed_uncomp {
        return Err("Ukuran dekompresi entry .zip tidak cocok dengan header.".into());
    }
    Ok(())
}

/// Pure-Rust streaming ZIP extractor replacing external tar.exe: enforces offset-0 ZIP header,
/// strict entry/path validation, and hard byte caps during live DEFLATE decompression.
pub(crate) fn extract_zip_safely(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};

    let mut file = fs::File::open(zip_path).map_err(|e| format!("Gagal membuka .zip: {}", e))?;
    let (file_len, entries) = parse_and_validate_zip_entries(&mut file)?;
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    let extract_res: Result<(), String> = (|| {
        let canon_dest = fs::canonicalize(dest_dir)
            .map_err(|e| format!("Folder tujuan ekstraksi .zip tidak valid: {}", e))?;
        let mut total_written = 0u64;
        let mut file_count = 0usize;

        for entry in &entries {
            let target = canon_dest.join(&entry.rel_path);
            if entry.is_dir {
                fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                continue;
            }

            file_count += 1;
            if file_count > MAX_COPY_FILES {
                return Err("Jumlah file ekstraksi .zip melebihi batas aman 4096 file.".into());
            }

            file.seek(SeekFrom::Start(entry.local_header_offset))
                .map_err(|e| e.to_string())?;
            let mut lfh = [0u8; 30];
            file.read_exact(&mut lfh)
                .map_err(|_| "Local File Header .zip terpotong.".to_string())?;
            if lfh[0..4] != [0x50, 0x4B, 0x03, 0x04] {
                return Err("Signature Local File Header .zip tidak valid.".into());
            }
            let lfh_flags = u16::from_le_bytes([lfh[6], lfh[7]]);
            let lfh_method = u16::from_le_bytes([lfh[8], lfh[9]]);
            let lfh_comp = u64::from(u32::from_le_bytes([lfh[18], lfh[19], lfh[20], lfh[21]]));
            let lfh_uncomp = u64::from(u32::from_le_bytes([lfh[22], lfh[23], lfh[24], lfh[25]]));
            let lfh_name_len = u64::from(u16::from_le_bytes([lfh[26], lfh[27]]));
            let lfh_extra_len = u64::from(u16::from_le_bytes([lfh[28], lfh[29]]));

            if (lfh_flags & 0x0001) != 0 || lfh_method != entry.method {
                return Err("Header lokal .zip tidak cocok dengan Central Directory.".into());
            }
            if (lfh_flags & 0x0008) == 0
                && (lfh_comp != entry.comp_size || lfh_uncomp != entry.uncomp_size)
            {
                return Err("Ukuran header lokal .zip tidak cocok dengan Central Directory.".into());
            }

            let data_start = entry
                .local_header_offset
                .checked_add(30)
                .and_then(|v| v.checked_add(lfh_name_len))
                .and_then(|v| v.checked_add(lfh_extra_len))
                .ok_or_else(|| "Offset data entry .zip overflow.".to_string())?;
            let data_end = data_start
                .checked_add(entry.comp_size)
                .ok_or_else(|| "Ukuran data entry .zip overflow.".to_string())?;
            if data_end > file_len {
                return Err("Data terkompresi entry .zip melebihi ukuran file.".into());
            }

            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                let canon_parent = fs::canonicalize(parent)
                    .map_err(|_| "Folder target ekstraksi .zip tidak valid.".to_string())?;
                if !canon_parent.starts_with(&canon_dest) {
                    return Err("Path ekstraksi .zip keluar dari folder vault.".into());
                }
            }

            file.seek(SeekFrom::Start(data_start))
                .map_err(|e| e.to_string())?;
            let mut out_file = fs::File::create(&target)
                .map_err(|e| format!("Gagal membuat file hasil ekstraksi .zip: {}", e))?;

            let mut limited = (&mut file).take(entry.comp_size);
            match entry.method {
                0 => {
                    stream_bounded_zip_entry(
                        &mut limited,
                        &mut out_file,
                        entry.uncomp_size,
                        &mut total_written,
                    )?;
                }
                8 => {
                    let mut decoder = flate2::read::DeflateDecoder::new(limited);
                    stream_bounded_zip_entry(
                        &mut decoder,
                        &mut out_file,
                        entry.uncomp_size,
                        &mut total_written,
                    )?;
                }
                _ => {
                    return Err("Metode kompresi .zip tidak didukung.".into());
                }
            }
        }

        verify_extracted_vault(dest_dir)
    })();

    if let Err(e) = extract_res {
        let _ = fs::remove_dir_all(dest_dir);
        return Err(e);
    }
    Ok(())
}

fn verify_extracted_vault(dir: &Path) -> Result<(), String> {
    let mut stack = vec![dir.to_path_buf()];
    let mut files = 0usize;
    let mut bytes = 0u64;
    while let Some(cur) = stack.pop() {
        let entries = fs::read_dir(&cur).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let ft = entry.file_type().map_err(|e| e.to_string())?;
            if ft.is_symlink() {
                return Err("Hasil ekstraksi mengandung symlink yang tidak diizinkan.".into());
            }
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                files += 1;
                if files > MAX_COPY_FILES {
                    return Err("Hasil ekstraksi .zip melebihi batas 4096 file.".into());
                }
                let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
                bytes = bytes.saturating_add(sz);
                if bytes > MAX_COPY_BYTES {
                    return Err("Hasil ekstraksi .zip melebihi batas aman 600 MB.".into());
                }
            }
        }
    }
    Ok(())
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

    if initial_ext == "auvela" {
        let next_order = {
            let st = shared.lock().unwrap_or_else(|e| e.into_inner());
            st.config
                .items
                .iter()
                .map(|i| i.added_order)
                .max()
                .unwrap_or(0)
                + 1
        };
        let item = crate::backup::import_auvela_pack(&path, &id, &vault_dir, next_order)?;
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.config.items.insert(0, item.clone());
        st.invalidate_storage_cache();
        let _ = save_config(&st.config);
        return Ok(item);
    }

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
        let project_dir = path.parent().unwrap_or_else(|| Path::new("."));
        path = resolve_safe_project_file(project_dir, rel_file)?;
    } else if initial_ext == "zip" {
        extract_zip_safely(&path, &vault_dir)?;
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
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
                .args(FFMPEG_PROTOCOL_WHITELIST)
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
                    .args(FFMPEG_PROTOCOL_WHITELIST)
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

    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
        shader_hue: 0.0,
        shader_brightness: 1.0,
        shader_intensity: 1.0,
        video_brightness: 0,
        video_contrast: 0,
        video_saturation: 0,
    };

    st.config.items.insert(0, item.clone());
    st.invalidate_storage_cache();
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

fn serve_web_preview(
    stream: &mut TcpStream,
    shared: &Arc<Mutex<SharedState>>,
    tail: &str,
    api_port: u16,
) {
    let Some((item_id, rel)) = tail.split_once('/') else {
        send_preview_error(stream, api_port, 404, "Not found");
        return;
    };
    let decoded_rel = crate::web_backend::percent_decode(rel);
    if !is_safe_rel_path(&decoded_rel) {
        send_preview_error(stream, api_port, 403, "Forbidden");
        return;
    }
    let source_path = {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.config
            .items
            .iter()
            .find(|i| i.id == item_id && i.kind == WallpaperKind::Web)
            .map(|i| i.source_path.clone())
    };
    let Some(src) = source_path else {
        send_preview_error(stream, api_port, 404, "Web item not found");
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
    let (Ok(root_c), Ok(full_c)) = (fs::canonicalize(root_dir), fs::canonicalize(&full)) else {
        send_preview_error(stream, api_port, 404, "Preview file not found");
        return;
    };
    if !full_c.starts_with(&root_c) || !full_c.is_file() {
        send_preview_error(stream, api_port, 403, "Forbidden");
        return;
    }
    match fs::read(&full_c) {
        Ok(bytes) => send_preview_raw(
            stream,
            api_port,
            200,
            crate::web_backend::mime_for_path(&full_c),
            &bytes,
        ),
        Err(_) => send_preview_error(stream, api_port, 404, "Preview file not found"),
    }
}

fn serve_ui_html(stream: &mut TcpStream, ctx: &ApiServerCtx) {
    let ui_path = project_root_dir().join("ui").join("index.html");
    match fs::read_to_string(&ui_path) {
        Ok(raw) => {
            let preview_origin = format!("http://127.0.0.1:{}", ctx.preview_port);
            // Never embed ctx.token in HTTP responses; UiSession injects it into the WebView2 main frame directly.
            let rendered = raw.replace("__AUVELA_PREVIEW_ORIGIN__", &preview_origin);
            let csp = format!(
                "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' https: data:; connect-src 'self'; frame-src {} https:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
                preview_origin
            );
            send_raw_with_headers(
                stream,
                200,
                "text/html; charset=utf-8",
                rendered.as_bytes(),
                Some(&csp),
                true,
            );
        }
        Err(_) => send_error(stream, 404, "ui/index.html not found"),
    }
}

fn serve_safe_file(stream: &mut TcpStream, base: &Path, rel: &str) {
    if !is_safe_rel_path(rel) {
        send_error(stream, 403, "Forbidden");
        return;
    }
    let full = base.join(rel);
    let (Ok(base_c), Ok(full_c)) = (fs::canonicalize(base), fs::canonicalize(&full)) else {
        send_error(stream, 404, "Asset not found");
        return;
    };
    if !full_c.starts_with(&base_c) || !full_c.is_file() {
        send_error(stream, 403, "Forbidden");
        return;
    }
    match fs::read(&full_c) {
        Ok(bytes) => {
            let mime = match full_c.extension().and_then(|e| e.to_str()).unwrap_or("") {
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

fn send_preview_error(stream: &mut TcpStream, api_port: u16, status: u16, msg: &str) {
    let bytes = serde_json::to_vec(&serde_json::json!({ "error": msg }))
        .unwrap_or_else(|_| b"{\"error\":\"internal\"}".to_vec());
    send_preview_raw(
        stream,
        api_port,
        status,
        "application/json; charset=utf-8",
        &bytes,
    );
}

fn send_preview_raw(
    stream: &mut TcpStream,
    api_port: u16,
    status: u16,
    content_type: &str,
    body: &[u8],
) {
    let csp = format!("frame-ancestors http://127.0.0.1:{}", api_port);
    send_raw_with_headers(stream, status, content_type, body, Some(&csp), false);
}

fn send_raw(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    send_raw_with_headers(
        stream,
        status,
        content_type,
        body,
        Some("default-src 'none'; frame-ancestors 'none'"),
        true,
    );
}

fn send_raw_with_headers(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    csp: Option<&str>,
    deny_framing: bool,
) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        _ => "Error",
    };
    let mut header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n",
        status,
        reason,
        content_type,
        body.len()
    );
    if deny_framing {
        header.push_str("X-Frame-Options: DENY\r\n");
    }
    if let Some(policy) = csp {
        header.push_str("Content-Security-Policy: ");
        header.push_str(policy);
        header.push_str("\r\n");
    }
    header.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_config;

    fn send_http(port: u16, req: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        stream.write_all(req.as_bytes()).expect("write request");
        stream.flush().expect("flush");
        let mut resp = Vec::new();
        let _ = stream.read_to_end(&mut resp);
        let text = String::from_utf8_lossy(&resp).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, head.to_string(), body.to_string())
    }

    fn spawn_test_servers() -> (u16, u16, String, PathBuf) {
        let tmp_dir = std::env::temp_dir().join(format!(
            "rwpp-test-web-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp_dir).expect("create temp web dir");
        let html_path = tmp_dir.join("index.html");
        fs::write(&html_path, "<!doctype html><h1>preview-ok</h1>").expect("write test html");

        let mut cfg = load_config(&project_root_dir());
        cfg.items.push(WallpaperItem {
            id: "test-web-1".into(),
            title: "Test Web".into(),
            desc: "Test".into(),
            kind: WallpaperKind::Web,
            source_path: html_path.to_string_lossy().into_owned(),
            thumb: "/assets/orbital-eclipse.jpg".into(),
            res: "HTML".into(),
            res_rank: 3,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 1,
            fav: false,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(0,0,0,0)".into(),
            ambient_b: "rgba(0,0,0,0)".into(),
            managed_dir: None,
            builtin: false,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        });
        let eng = WallpaperEngine::new(true);
        let shared = Arc::new(Mutex::new(SharedState {
            config: cfg,
            engine: eng,
            storage_cache: None,
        }));
        let (api_port, preview_port, token) =
            start_server_with_info(shared).expect("start test servers");
        (api_port, preview_port, token, tmp_dir)
    }

    #[test]
    fn session_token_is_128bit_hex_and_unique() {
        let a = generate_session_token().expect("token a");
        let b = generate_session_token().expect("token b");
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(constant_time_eq(a.as_bytes(), a.as_bytes()));
        assert!(!constant_time_eq(a.as_bytes(), b.as_bytes()));
    }

    #[test]
    fn host_header_validation_blocks_dns_rebinding_and_mismatch() {
        let (api_port, preview_port, token, tmp_dir) = spawn_test_servers();

        let (st_evil, _, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: evil.example:{}\r\nX-Auvela-Token: {}\r\n\r\n",
                api_port, token
            ),
        );
        assert_eq!(st_evil, 403);

        let (st_localhost, _, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: localhost:{}\r\nX-Auvela-Token: {}\r\n\r\n",
                api_port, token
            ),
        );
        assert_eq!(st_localhost, 403);

        let (st_missing, _, _) = send_http(
            api_port,
            &format!("GET /api/state HTTP/1.1\r\nX-Auvela-Token: {}\r\n\r\n", token),
        );
        assert_eq!(st_missing, 403);

        let (st_prev_bad, _, _) = send_http(
            preview_port,
            &format!(
                "GET /web-preview/test-web-1/__entry__ HTTP/1.1\r\nHost: evil.example:{}\r\n\r\n",
                preview_port
            ),
        );
        assert_eq!(st_prev_bad, 403);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn api_enforces_token_origin_fetch_site_and_json_content_type() {
        let (api_port, preview_port, token, tmp_dir) = spawn_test_servers();

        // Missing token
        let (st_no_tok, _, _) = send_http(
            api_port,
            &format!("GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", api_port),
        );
        assert_eq!(st_no_tok, 403);

        // Wrong token
        let (st_bad_tok, _, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Auvela-Token: 00000000000000000000000000000000\r\n\r\n",
                api_port
            ),
        );
        assert_eq!(st_bad_tok, 403);

        // Cross-origin from preview port even with valid token
        let (st_xorig, _, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nX-Auvela-Token: {}\r\n\r\n",
                api_port, preview_port, token
            ),
        );
        assert_eq!(st_xorig, 403);

        // Same-site / cross-site Sec-Fetch-Site rejected
        let (st_site, _, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nSec-Fetch-Site: same-site\r\nX-Auvela-Token: {}\r\n\r\n",
                api_port, token
            ),
        );
        assert_eq!(st_site, 403);

        // POST with text/plain rejected (415)
        let (st_ct, _, _) = send_http(
            api_port,
            &format!(
                "POST /api/pause HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nX-Auvela-Token: {}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}",
                api_port, api_port, token
            ),
        );
        assert_eq!(st_ct, 415);

        // Valid GET /api/state succeeds
        let (st_ok, head_ok, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nSec-Fetch-Site: same-origin\r\nX-Auvela-Token: {}\r\n\r\n",
                api_port, api_port, token
            ),
        );
        assert_eq!(st_ok, 200);
        assert!(head_ok.contains("X-Content-Type-Options: nosniff"));
        assert!(head_ok.contains("X-Frame-Options: DENY"));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn preview_and_api_are_isolated_across_ports_and_token_never_leaks() {
        let (api_port, preview_port, token, tmp_dir) = spawn_test_servers();

        // /web-preview/ is gone from api_port
        let (st_api_prev, _, _) = send_http(
            api_port,
            &format!(
                "GET /web-preview/test-web-1/__entry__ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                api_port
            ),
        );
        assert_eq!(st_api_prev, 404);

        // /api/state is unreachable on preview_port
        let (st_prev_api, _, _) = send_http(
            preview_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Auvela-Token: {}\r\n\r\n",
                preview_port, token
            ),
        );
        assert_eq!(st_prev_api, 404);

        // POST is rejected on preview_port
        let (st_prev_post, _, _) = send_http(
            preview_port,
            &format!(
                "POST /web-preview/test-web-1/__entry__ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 0\r\n\r\n",
                preview_port
            ),
        );
        assert_eq!(st_prev_post, 405);

        // Valid preview works, sets frame-ancestors to api_port only, and contains no token
        let (st_prev_ok, head_prev, body_prev) = send_http(
            preview_port,
            &format!(
                "GET /web-preview/test-web-1/__entry__ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                preview_port
            ),
        );
        assert_eq!(st_prev_ok, 200);
        assert!(body_prev.contains("preview-ok"));
        assert!(!body_prev.contains(&token));
        assert!(head_prev.contains(&format!(
            "Content-Security-Policy: frame-ancestors http://127.0.0.1:{}",
            api_port
        )));

        // UI HTML cannot be fetched inside an iframe or from same-site (preview_port)
        let (st_ui_iframe, _, _) = send_http(
            api_port,
            &format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nSec-Fetch-Dest: iframe\r\n\r\n",
                api_port
            ),
        );
        assert_eq!(st_ui_iframe, 403);

        let (st_ui_samesite, _, _) = send_http(
            api_port,
            &format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nSec-Fetch-Site: same-site\r\n\r\n",
                api_port
            ),
        );
        assert_eq!(st_ui_samesite, 403);

        // Valid top-level GET / returns UI with preview origin, CSP, no allow-same-origin, and NEVER leaks session token
        let (st_ui_ok, head_ui, body_ui) = send_http(
            api_port,
            &format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nSec-Fetch-Site: none\r\nSec-Fetch-Dest: document\r\n\r\n",
                api_port
            ),
        );
        assert_eq!(st_ui_ok, 200);
        assert!(head_ui.contains("X-Frame-Options: DENY"));
        assert!(head_ui.contains("Content-Security-Policy:"));
        assert!(!head_ui.contains("https: http:"));
        assert!(!head_ui.contains(&token));
        assert!(!body_ui.contains(&token));
        assert!(body_ui.contains(&format!("http://127.0.0.1:{}", preview_port)));
        assert!(!body_ui.contains("allow-same-origin"));

        // Non-browser local TCP client calling GET / without Origin/Sec-Fetch-* also never receives the token
        let (st_raw_ui, head_raw_ui, body_raw_ui) = send_http(
            api_port,
            &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", api_port),
        );
        assert_eq!(st_raw_ui, 200);
        assert!(!head_raw_ui.contains(&token));
        assert!(!body_raw_ui.contains(&token));

        // Plaintext http:// remote URL import is rejected with 400
        let http_body = r#"{"path":"http://insecure.example/wallpaper.html"}"#;
        let (st_http_rej, _, _) = send_http(
            api_port,
            &format!(
                "POST /api/import/path HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nX-Auvela-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                api_port,
                api_port,
                token,
                http_body.len(),
                http_body
            ),
        );
        assert_eq!(st_http_rej, 400);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn project_json_file_field_blocks_traversal_absolute_and_unc() {
        let base = std::env::temp_dir().join(format!(
            "rwpp-test-proj-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let proj_dir = base.join("my-wallpaper");
        let sub_dir = proj_dir.join("scene");
        fs::create_dir_all(&sub_dir).expect("create project dirs");
        let inside_root = proj_dir.join("index.html");
        let inside_sub = sub_dir.join("main.html");
        let outside = base.join("secret.html");
        fs::write(&inside_root, "<h1>ok</h1>").expect("write root html");
        fs::write(&inside_sub, "<h1>sub ok</h1>").expect("write sub html");
        fs::write(&outside, "<h1>outside</h1>").expect("write outside html");

        // Valid relative paths inside project_dir succeed
        let ok1 = resolve_safe_project_file(&proj_dir, "index.html").expect("valid root file");
        assert_eq!(ok1, fs::canonicalize(&inside_root).unwrap());
        let ok2 =
            resolve_safe_project_file(&proj_dir, "./scene/main.html").expect("valid nested file");
        assert_eq!(ok2, fs::canonicalize(&inside_sub).unwrap());

        // Traversal blocked
        assert!(resolve_safe_project_file(&proj_dir, "..\\secret.html").is_err());
        assert!(resolve_safe_project_file(&proj_dir, "../secret.html").is_err());
        assert!(resolve_safe_project_file(&proj_dir, "scene/../../secret.html").is_err());

        // Absolute Windows & root paths blocked
        assert!(resolve_safe_project_file(&proj_dir, &outside.to_string_lossy()).is_err());
        assert!(resolve_safe_project_file(&proj_dir, r"C:\Windows\win.ini").is_err());
        assert!(resolve_safe_project_file(&proj_dir, "/Windows/win.ini").is_err());

        // UNC SMB path blocked before touching filesystem
        assert!(resolve_safe_project_file(&proj_dir, r"\\attacker.invalid\share\scene.mp4").is_err());

        // Empty / NUL / directory target blocked
        assert!(resolve_safe_project_file(&proj_dir, "").is_err());
        assert!(resolve_safe_project_file(&proj_dir, "scene").is_err());
        assert!(resolve_safe_project_file(&proj_dir, "index.html\0.txt").is_err());

        let _ = fs::remove_dir_all(&base);
    }

    fn build_synthetic_zip(entries: &[(&str, u32, u32, u16, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, comp_size, uncomp_size, ver_made, ext_attr) in entries {
            let local_off = out.len() as u32;
            let nb = name.as_bytes();
            // Minimal local file header (30 bytes + name)
            out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);

            // Central directory header (46 bytes + name)
            cd.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            cd.extend_from_slice(&ver_made.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&comp_size.to_le_bytes());
            cd.extend_from_slice(&uncomp_size.to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&ext_attr.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // End of Central Directory (22 bytes)
        out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn zip_validator_blocks_zip_bomb_traversal_and_symlinks() {
        let dir = std::env::temp_dir().join(format!(
            "rwpp-test-zip-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp zip dir");

        let ok_zip = dir.join("ok.zip");
        fs::write(&ok_zip, build_synthetic_zip(&[("index.html", 128, 128, 20, 0)])).unwrap();
        assert!(validate_zip_archive(&ok_zip).is_ok());

        let trav_zip = dir.join("trav.zip");
        fs::write(&trav_zip, build_synthetic_zip(&[("../evil.html", 10, 10, 20, 0)])).unwrap();
        assert!(validate_zip_archive(&trav_zip).is_err());

        let abs_zip = dir.join("abs.zip");
        fs::write(&abs_zip, build_synthetic_zip(&[(r"C:\Windows\evil.html", 10, 10, 20, 0)])).unwrap();
        assert!(validate_zip_archive(&abs_zip).is_err());

        let bomb_zip = dir.join("bomb.zip");
        fs::write(
            &bomb_zip,
            build_synthetic_zip(&[("a.bin", 100, 400 * 1024 * 1024, 20, 0), ("b.bin", 100, 300 * 1024 * 1024, 20, 0)]),
        )
        .unwrap();
        assert!(validate_zip_archive(&bomb_zip).is_err());

        let sym_zip = dir.join("symlink.zip");
        let unix_ver = (3u16 << 8) | 20u16;
        let unix_symlink_attr = (0o120777u32) << 16;
        fs::write(
            &sym_zip,
            build_synthetic_zip(&[("link.html", 10, 10, unix_ver, unix_symlink_attr)]),
        )
        .unwrap();
        assert!(validate_zip_archive(&sym_zip).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_tool_paths_are_absolute_and_ffmpeg_whitelist_is_restricted() {
        let exp = system_explorer_path();
        assert!(exp.is_absolute());
        assert_eq!(exp.file_name().and_then(|n| n.to_str()), Some("explorer.exe"));

        assert_eq!(FFMPEG_PROTOCOL_WHITELIST, ["-protocol_whitelist", "file,crypto,data"]);
    }

    #[test]
    fn ffmpeg_trim_loop_args_enforce_protocol_whitelist_and_crossfade_math() {
        let src = Path::new(r"C:\Temp\in.mp4");
        let out = Path::new(r"C:\Temp\out.mp4");

        let args = build_ffmpeg_trim_loop_args(src, out, 3.5, 10.0, true).expect("valid crossfade");
        assert_eq!(args[0], "-protocol_whitelist");
        assert_eq!(args[1], "file,crypto,data");
        assert!(args.iter().any(|a| a.contains("xfade=transition=fade:duration=0.50:offset=9.50")));

        let plain = build_ffmpeg_trim_loop_args(src, out, 0.0, 5.0, false).expect("valid trim");
        assert_eq!(plain[0], "-protocol_whitelist");
        assert!(!plain.iter().any(|a| a.contains("xfade")));

        assert!(build_ffmpeg_trim_loop_args(src, out, -1.0, 10.0, true).is_err());
        assert!(build_ffmpeg_trim_loop_args(src, out, 0.0, 1.0, true).is_err());
        assert!(build_ffmpeg_trim_loop_args(src, out, 0.0, 90.0, true).is_err());
    }

    fn build_real_zip(entries: &[(&str, u16, &[u8], u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, method, payload, claimed_uncomp) in entries {
            let local_off = out.len() as u32;
            let nb = name.as_bytes();
            let comp_len = payload.len() as u32;
            out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&claimed_uncomp.to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(payload);

            cd.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&claimed_uncomp.to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn zip_extractor_blocks_polyglot_spoofed_bomb_and_extracts_valid_store_and_deflate() {
        use flate2::write::DeflateEncoder;
        use flate2::Compression;

        let dir = std::env::temp_dir().join(format!(
            "auvela-test-zip-extract-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");

        // 1. Polyglot: gzip/tar prefix at offset 0 followed by a valid mini ZIP tail
        let mut polyglot = b"\x1F\x8B\x08\x00fake-tar-gz-prefix-0123456789".to_vec();
        let mini_tail = build_real_zip(&[("index.html", 0, b"<h1>hi</h1>", 11)]);
        // Adjust cd_offset in EOCD and local_off in CD by prefix length so tail looks valid by itself
        let prefix_len = polyglot.len() as u32;
        let mut shifted_tail = mini_tail.clone();
        let eocd_pos = shifted_tail.len() - 22;
        let orig_cd_off = u32::from_le_bytes([
            shifted_tail[eocd_pos + 16],
            shifted_tail[eocd_pos + 17],
            shifted_tail[eocd_pos + 18],
            shifted_tail[eocd_pos + 19],
        ]);
        shifted_tail[eocd_pos + 16..eocd_pos + 20]
            .copy_from_slice(&(orig_cd_off + prefix_len).to_le_bytes());
        let cd_pos = orig_cd_off as usize;
        shifted_tail[cd_pos + 42..cd_pos + 46].copy_from_slice(&prefix_len.to_le_bytes());
        polyglot.extend_from_slice(&shifted_tail);

        let poly_path = dir.join("polyglot.zip");
        let poly_out = dir.join("out_poly");
        fs::write(&poly_path, &polyglot).expect("write polyglot");
        assert!(extract_zip_safely(&poly_path, &poly_out).is_err());
        assert!(!poly_out.exists());

        // 2. Spoofed uncomp_size DEFLATE bomb: 256 KiB of zeros claiming only 16 bytes uncompressed
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&vec![0u8; 256 * 1024]).expect("compress zeros");
        let bomb_deflate = enc.finish().expect("finish deflate");
        let bomb_path = dir.join("spoofed-bomb.zip");
        let bomb_out = dir.join("out_bomb");
        fs::write(&bomb_path, build_real_zip(&[("index.html", 8, &bomb_deflate, 16)]))
            .expect("write bomb");
        assert!(extract_zip_safely(&bomb_path, &bomb_out).is_err());
        assert!(!bomb_out.exists());

        // 3. Valid Store + Deflate ZIP extracts cleanly
        let html_src = b"<!doctype html><h1>Auvela Native ZIP OK</h1>";
        let css_src = b"body { background: #0e0f12; }";
        let mut html_enc = DeflateEncoder::new(Vec::new(), Compression::default());
        html_enc.write_all(html_src).expect("compress html");
        let html_deflated = html_enc.finish().expect("finish html");

        let valid_path = dir.join("valid.zip");
        let valid_out = dir.join("out_valid");
        fs::write(
            &valid_path,
            build_real_zip(&[
                ("sub/index.html", 8, &html_deflated, html_src.len() as u32),
                ("style.css", 0, css_src, css_src.len() as u32),
            ]),
        )
        .expect("write valid zip");
        extract_zip_safely(&valid_path, &valid_out).expect("extract valid zip");
        assert_eq!(
            fs::read(valid_out.join("sub").join("index.html")).expect("read html"),
            html_src
        );
        assert_eq!(fs::read(valid_out.join("style.css")).expect("read css"), css_src);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn item_id_validator_rejects_traversal_and_separators() {
        assert!(is_safe_item_id("local-1797899893030"));
        assert!(is_safe_item_id("copper-dunes"));
        assert!(!is_safe_item_id(""));
        assert!(!is_safe_item_id("../escape"));
        assert!(!is_safe_item_id("a/b"));
        assert!(!is_safe_item_id(r"a\b"));
        assert!(!is_safe_item_id("C:evil"));
        assert!(!is_safe_item_id("bad\0id"));
    }

    #[test]
    fn storage_cache_avoids_repeated_disk_walks_and_invalidates_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "rwpp-bench-storage-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut items = Vec::new();
        for dir_idx in 0..10usize {
            let sub = base.join(format!("item-{}", dir_idx));
            let nested = sub.join("assets");
            fs::create_dir_all(&nested).expect("create temp storage dir");
            for f_idx in 0..20usize {
                fs::write(nested.join(format!("f{}.bin", f_idx)), [42u8; 512])
                    .expect("write temp file");
            }
            items.push(WallpaperItem {
                id: format!("item-{}", dir_idx),
                title: format!("Item {}", dir_idx),
                desc: "bench".into(),
                kind: WallpaperKind::Web,
                source_path: sub.join("index.html").to_string_lossy().into_owned(),
                thumb: "/assets/orbital-eclipse.jpg".into(),
                res: "HTML".into(),
                res_rank: 3,
                fps: 60,
                ratio: "16:9".into(),
                added_order: dir_idx as u64,
                fav: false,
                fit: FitMode::Cover,
                speed: 1.0,
                volume: 0,
                ambient_a: "rgba(0,0,0,0)".into(),
                ambient_b: "rgba(0,0,0,0)".into(),
                managed_dir: Some(sub.to_string_lossy().into_owned()),
                builtin: false,
                shader_hue: 0.0,
                shader_brightness: 1.0,
                shader_intensity: 1.0,
                video_brightness: 0,
                video_contrast: 0,
                video_saturation: 0,
            });
        }

        let expected_total: u64 = 10 * 20 * 512;

        // Baseline: uncached recursive disk walk on 50 consecutive /api/state calls
        let t0 = std::time::Instant::now();
        let mut uncached_sum = 0u64;
        for _ in 0..50 {
            let (_, tot) = compute_storage_stats(&items);
            uncached_sum = uncached_sum.wrapping_add(tot);
        }
        let uncached_dur = t0.elapsed();

        // Optimized: cached storage_cache on 50 consecutive /api/state calls
        let mut cfg = load_config(&project_root_dir());
        cfg.items = items;
        let mut st = SharedState {
            config: cfg,
            engine: WallpaperEngine::new(true),
            storage_cache: None,
        };
        let t1 = std::time::Instant::now();
        let mut cached_sum = 0u64;
        for _ in 0..50 {
            st.ensure_storage_cache();
            let tot = st.storage_cache.as_ref().map(|(_, t)| *t).unwrap_or(0);
            cached_sum = cached_sum.wrapping_add(tot);
        }
        let cached_dur = t1.elapsed();

        assert_eq!(uncached_sum, expected_total * 50);
        assert_eq!(cached_sum, expected_total * 50);

        // Verify invalidation picks up mutations
        fs::write(base.join("item-0").join("assets").join("extra.bin"), [9u8; 4096])
            .expect("write extra file");
        st.ensure_storage_cache();
        assert_eq!(st.storage_cache.as_ref().map(|(_, t)| *t), Some(expected_total));
        st.invalidate_storage_cache();
        st.ensure_storage_cache();
        assert_eq!(
            st.storage_cache.as_ref().map(|(_, t)| *t),
            Some(expected_total + 4096)
        );

        eprintln!(
            "[OPT-D BENCH] 50 calls over 200 files: uncached={:?}, cached={:?}",
            uncached_dur, cached_dur
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn oversized_http_header_line_is_rejected_with_431() {
        let (api_port, _, token, tmp_dir) = spawn_test_servers();
        let huge = "A".repeat(MAX_HTTP_LINE + 128);
        let (st_huge_hdr, _, _) = send_http(
            api_port,
            &format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Auvela-Token: {}\r\nX-Huge: {}\r\n\r\n",
                api_port, token, huge
            ),
        );
        assert_eq!(st_huge_hdr, 431);

        let (st_huge_req, _, _) = send_http(
            api_port,
            &format!(
                "GET /{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                huge, api_port
            ),
        );
        assert_eq!(st_huge_req, 431);

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}

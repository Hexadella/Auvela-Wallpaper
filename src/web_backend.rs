use crate::desktop::{
    lower_thread_priority, pump_thread_messages, signal_named_event,
    trim_webview_children_working_sets, wait_with_message_pump, EmbeddedHost,
};
use crate::shader_backend::RenderControl;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};
use std::fs;
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_LBUTTON, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN,
    VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetCursorPos, GetForegroundWindow, WindowFromPoint,
};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::http::Response;
use wry::{
    MemoryUsageLevel, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

const WEB_WALLPAPER_ARGS: &str = "\
--autoplay-policy=no-user-gesture-required \
--disable-features=msWebOOUI,Translate,OptimizationHints,MediaRouter,BackForwardCache,Prerender2 \
--no-first-run \
--disable-background-networking \
--disable-sync \
--disable-extensions \
--disable-logging \
--disable-gpu-shader-disk-cache \
--renderer-process-limit=1 \
--js-flags=--max-old-space-size=64 \
--force-gpu-mem-available-mb=64 \
--disk-cache-size=1 \
--media-cache-size=1 \
--disable-background-timer-throttling \
--disable-renderer-backgrounding \
--disable-backgrounding-occluded-windows";

struct HwndWrapper(HWND);

impl HasWindowHandle for HwndWrapper {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let nz = NonZeroIsize::new(self.0 .0 as isize).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(nz));
        // SAFETY: `self.0` is a valid Win32 HWND owned by `EmbeddedHost` for the entire WebView lifetime.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for HwndWrapper {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Windows(WindowsDisplayHandle::new());
        // SAFETY: `WindowsDisplayHandle` is a zero-sized marker valid on Windows.
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

pub fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("wasm") => "application/wasm",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        extract_https_origin, is_allowed_local_wallpaper_nav, is_allowed_remote_wallpaper_nav,
    };

    #[test]
    fn local_wallpaper_navigation_allows_only_auvela_localhost() {
        assert!(is_allowed_local_wallpaper_nav("https://auvela.localhost/index.html"));
        assert!(is_allowed_local_wallpaper_nav("https://AUVELA.LOCALHOST/app.js"));

        assert!(!is_allowed_local_wallpaper_nav("http://auvela.localhost/index.html"));
        assert!(!is_allowed_local_wallpaper_nav("https://auvela.localhost.evil.com/"));
        assert!(!is_allowed_local_wallpaper_nav("https://auvela.localhost@evil.com/"));
        assert!(!is_allowed_local_wallpaper_nav("https://evil.example/"));
        assert!(!is_allowed_local_wallpaper_nav("file:///C:/Windows/win.ini"));
        assert!(!is_allowed_local_wallpaper_nav("javascript:alert(1)"));
    }

    #[test]
    fn remote_wallpaper_navigation_locks_to_initial_https_origin() {
        let origin = extract_https_origin("https://shader.example.com/scene/1?x=1")
            .expect("valid https origin");
        assert_eq!(origin, "https://shader.example.com");

        assert!(is_allowed_remote_wallpaper_nav("https://shader.example.com/assets/a.html", &origin));
        assert!(!is_allowed_remote_wallpaper_nav("http://shader.example.com/scene/1", &origin));
        assert!(!is_allowed_remote_wallpaper_nav("https://shader.example.com.evil.com/", &origin));
        assert!(!is_allowed_remote_wallpaper_nav("https://other.example.com/", &origin));
        assert!(!is_allowed_remote_wallpaper_nav("file:///C:/test.html", &origin));
        assert!(extract_https_origin("http://insecure.example.com/").is_none());
        assert!(extract_https_origin("https://user@evil.example/").is_none());
        assert!(extract_https_origin("🦀🦀🦀🦀/test").is_none());
        assert!(extract_https_origin("日本語テストURL").is_none());
    }
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_desktop_class(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut buf = [0u16; 128];
    // SAFETY: `hwnd` is non-null and `buf` is a valid 128-u16 writable buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let cls = String::from_utf16_lossy(&buf[..len]);
    matches!(
        cls.as_str(),
        "SysListView32" | "SHELLDLL_DefView" | "Progman" | "WorkerW"
    ) || cls.starts_with("AuvelaWallpaper_")
}

fn call_cdp(webview: &WebView, method: &str, params_json: &str) {
    // SAFETY: `webview.controller()` is a live COM WebView2 controller on this STA thread.
    let Ok(core) = (unsafe { webview.controller().CoreWebView2() }) else {
        return;
    };
    let m_w: Vec<u16> = method.encode_utf16().chain(std::iter::once(0)).collect();
    let p_w: Vec<u16> = params_json.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Both `m_w` and `p_w` are NUL-terminated UTF-16 buffers outliving the COM call.
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(
            windows_core::PCWSTR(m_w.as_ptr()),
            windows_core::PCWSTR(p_w.as_ptr()),
            None,
        );
    }
}

fn dispatch_cdp_mouse(
    webview: &WebView,
    event_type: &str,
    local_x: i32,
    local_y: i32,
    dpi_scale: f64,
    button: &str,
    buttons: u8,
    click_count: u8,
) {
    let css_x = f64::from(local_x) / dpi_scale;
    let css_y = f64::from(local_y) / dpi_scale;
    let params = format!(
        r#"{{"type":"{event_type}","x":{css_x:.2},"y":{css_y:.2},"button":"{button}","buttons":{buttons},"clickCount":{click_count}}}"#
    );
    call_cdp(webview, "Input.dispatchMouseEvent", &params);
}

fn dispatch_cdp_key(webview: &WebView, key: &str, code: &str, vk: i32, text: Option<&str>) {
    let down = match text {
        Some(t) => format!(
            r#"{{"type":"keyDown","key":"{key}","code":"{code}","windowsVirtualKeyCode":{vk},"nativeVirtualKeyCode":{vk},"text":"{t}"}}"#
        ),
        None => format!(
            r#"{{"type":"keyDown","key":"{key}","code":"{code}","windowsVirtualKeyCode":{vk},"nativeVirtualKeyCode":{vk}}}"#
        ),
    };
    let up = format!(
        r#"{{"type":"keyUp","key":"{key}","code":"{code}","windowsVirtualKeyCode":{vk},"nativeVirtualKeyCode":{vk}}}"#
    );
    call_cdp(webview, "Input.dispatchKeyEvent", &down);
    call_cdp(webview, "Input.dispatchKeyEvent", &up);
}

struct InputForwardState {
    last_x: i32,
    last_y: i32,
    was_down: bool,
    pressed_keys: [bool; 256],
}

impl InputForwardState {
    fn new() -> Self {
        Self {
            last_x: i32::MIN,
            last_y: i32::MIN,
            was_down: false,
            pressed_keys: [false; 256],
        }
    }

    fn poll_and_forward(
        &mut self,
        webview: &WebView,
        mon_x: i32,
        mon_y: i32,
        mon_w: i32,
        mon_h: i32,
        dpi_scale: f64,
        allow_keyboard: bool,
    ) -> bool {
        let mut on_desktop_now = false;
        // SAFETY: Read-only Win32 cursor/foreground/key-state polling APIs with valid stack buffers.
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                let inside =
                    pt.x >= mon_x && pt.x < mon_x + mon_w && pt.y >= mon_y && pt.y < mon_y + mon_h;
                let under = WindowFromPoint(pt);
                let on_desktop = inside && is_desktop_class(under);
                on_desktop_now = on_desktop;
                let ldown = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;

                if on_desktop {
                    let lx = pt.x - mon_x;
                    let ly = pt.y - mon_y;

                    if lx != self.last_x || ly != self.last_y {
                        self.last_x = lx;
                        self.last_y = ly;
                        let buttons = u8::from(ldown);
                        let btn = if ldown { "left" } else { "none" };
                        dispatch_cdp_mouse(webview, "mouseMoved", lx, ly, dpi_scale, btn, buttons, 0);
                    }

                    if ldown != self.was_down {
                        self.was_down = ldown;
                        let ev = if ldown { "mousePressed" } else { "mouseReleased" };
                        dispatch_cdp_mouse(
                            webview,
                            ev,
                            lx,
                            ly,
                            dpi_scale,
                            "left",
                            u8::from(ldown),
                            1,
                        );
                    }
                } else if self.was_down && !ldown {
                    // Release drag cleanly if the cursor moved off the desktop before mouseup.
                    self.was_down = false;
                    dispatch_cdp_mouse(
                        webview,
                        "mouseReleased",
                        self.last_x.max(0),
                        self.last_y.max(0),
                        dpi_scale,
                        "left",
                        0,
                        1,
                    );
                }
            }

            if !allow_keyboard {
                self.pressed_keys.fill(false);
                return on_desktop_now;
            }

            // Forward keyboard shortcuts (e.g. 'S' for settings, Escape, Space) only while desktop has focus.
            let fg = GetForegroundWindow();
            let desktop_focused = is_desktop_class(fg);
            let mod_held = ((GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0);

            if !desktop_focused || mod_held {
                self.pressed_keys.fill(false);
                return on_desktop_now;
            }

            for vk in b'A'..=b'Z' {
                let down = (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
                if down && !self.pressed_keys[vk as usize] {
                    let lower = (vk as char).to_ascii_lowercase().to_string();
                    let code = format!("Key{}", vk as char);
                    dispatch_cdp_key(webview, &lower, &code, vk as i32, Some(&lower));
                }
                self.pressed_keys[vk as usize] = down;
            }

            for (vk, key, code, text) in [
                (VK_ESCAPE.0 as i32, "Escape", "Escape", None),
                (VK_SPACE.0 as i32, " ", "Space", Some(" ")),
                (VK_RETURN.0 as i32, "Enter", "Enter", Some("\r")),
            ] {
                let down = (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
                if down && !self.pressed_keys[vk as usize] {
                    dispatch_cdp_key(webview, key, code, vk, text);
                }
                self.pressed_keys[vk as usize] = down;
            }
            on_desktop_now || desktop_focused
        }
    }
}

/// Hosts an HTML file, unpacked web folder, or live URL behind desktop icons via WebView2.
#[allow(clippy::too_many_arguments)]
fn extract_https_origin(url: &str) -> Option<String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let rest = match url.as_bytes().get(..8) {
        Some(head) if head.eq_ignore_ascii_case(b"https://") => &url[8..],
        _ => return None,
    };
    let authority = match rest.find(['/', '?', '#']) {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    Some(format!("https://{}", authority.to_ascii_lowercase()))
}

fn is_allowed_local_wallpaper_nav(nav_url: &str) -> bool {
    extract_https_origin(nav_url)
        .map(|o| o == "https://auvela.localhost")
        .unwrap_or(false)
}

fn is_allowed_remote_wallpaper_nav(nav_url: &str, expected_origin: &str) -> bool {
    extract_https_origin(nav_url)
        .map(|o| o == expected_origin)
        .unwrap_or(false)
}

fn protocol_response(
    status: u16,
    content_type: Option<&'static str>,
    body: std::borrow::Cow<'static, [u8]>,
) -> Response<std::borrow::Cow<'static, [u8]>> {
    let mut builder = Response::builder().status(status);
    if let Some(ct) = content_type {
        builder = builder
            .header("Content-Type", ct)
            .header("Access-Control-Allow-Origin", "https://auvela.localhost");
    }
    builder
        .body(body)
        .unwrap_or_else(|_| Response::new(std::borrow::Cow::Borrowed(&b""[..])))
}

pub fn run_web_loop(
    host: &EmbeddedHost,
    mon_x: i32,
    mon_y: i32,
    width: u32,
    height: u32,
    source: String,
    stop: Arc<AtomicBool>,
    control: Arc<Mutex<RenderControl>>,
    ready_event: Option<String>,
) -> Result<(), String> {
    // SAFETY: Initializes STA COM for this worker thread; paired with CoUninitialize below when Ok.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

    let res = (|| {
        let wrapper = HwndWrapper(host.hwnd);
        let bounds = Rect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(width.max(1), height.max(1)).into(),
        };

        let data_dir = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Auvela Wallpaper")
            .join("webview-wallpaper");
        let _ = fs::create_dir_all(&data_dir);
        let mut web_context = WebContext::new(Some(data_dir));

        let lower_source = source.to_ascii_lowercase();
        if lower_source.starts_with("http://") {
            return Err("Hanya URL https:// yang diizinkan untuk wallpaper web.".into());
        }
        let is_remote = lower_source.starts_with("https://");

        let webview = if is_remote {
            let allowed_origin = extract_https_origin(&source)
                .ok_or_else(|| "URL wallpaper https:// tidak valid.".to_string())?;
            WebViewBuilder::with_web_context(&mut web_context)
                .with_bounds(bounds)
                .with_background_color((0, 0, 0, 255))
                .with_autoplay(true)
                .with_additional_browser_args(WEB_WALLPAPER_ARGS)
                .with_navigation_handler(move |nav_url| {
                    is_allowed_remote_wallpaper_nav(&nav_url, &allowed_origin)
                })
                .with_new_window_req_handler(|_| false)
                .with_url(&source)
                .build_as_child(&wrapper)
                .map_err(|e| format!("WebView2 URL gagal: {}", e))?
        } else {
            let entry_path = PathBuf::from(&source);
            if !entry_path.is_file() {
                return Err(format!("File HTML tidak ditemukan: {}", source));
            }
            let root_dir = entry_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let entry_name = entry_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("index.html")
                .to_string();
            let entry_url = format!("https://auvela.localhost/{}", entry_name);

            WebViewBuilder::with_web_context(&mut web_context)
                .with_bounds(bounds)
                .with_background_color((0, 0, 0, 255))
                .with_autoplay(true)
                .with_https_scheme(true)
                .with_additional_browser_args(WEB_WALLPAPER_ARGS)
                .with_navigation_handler(|nav_url| is_allowed_local_wallpaper_nav(&nav_url))
                .with_new_window_req_handler(|_| false)
                .with_custom_protocol("auvela".to_string(), move |_id, req| {
                    let raw = req.uri().path().trim_start_matches('/');
                    let decoded = percent_decode(raw);
                    let rel = if decoded.is_empty() {
                        "index.html".to_string()
                    } else {
                        decoded
                    };
                    if rel.contains("..") || rel.contains('\\') || rel.contains(':') || rel.contains('\0') {
                        return protocol_response(403, None, std::borrow::Cow::Borrowed(&b"Forbidden"[..]));
                    }
                    let disk_path = root_dir.join(&rel);
                    let (Ok(rc), Ok(dc)) = (fs::canonicalize(&root_dir), fs::canonicalize(&disk_path)) else {
                        return protocol_response(404, None, std::borrow::Cow::Borrowed(&b"Not Found"[..]));
                    };
                    if !dc.starts_with(&rc) || !dc.is_file() {
                        return protocol_response(403, None, std::borrow::Cow::Borrowed(&b"Forbidden"[..]));
                    }
                    match fs::read(&dc) {
                        Ok(bytes) => protocol_response(
                            200,
                            Some(mime_for_path(&dc)),
                            std::borrow::Cow::Owned(bytes),
                        ),
                        Err(_) => protocol_response(404, None, std::borrow::Cow::Borrowed(&b"Not Found"[..])),
                    }
                })
                .with_url(&entry_url)
                .build_as_child(&wrapper)
                .map_err(|e| format!("WebView2 HTML gagal: {}", e))?
        };

        // SAFETY: `host.hwnd` is a valid live window owned by `EmbeddedHost`.
        let dpi = unsafe { GetDpiForWindow(host.hwnd) };
        let dpi_scale = if dpi >= 48 { dpi as f64 / 96.0 } else { 1.0 };

        host.ensure_behind_icons();
        lower_thread_priority();
        let started = Instant::now();
        let mut trimmed_stage = 0u8;
        let mut ready_sent = false;
        let mut last_z = Instant::now();
        let mut input = InputForwardState::new();
        let mut was_paused = false;

        while !stop.load(Ordering::Relaxed) {
            pump_thread_messages();
            if !ready_sent && started.elapsed() >= Duration::from_millis(450) {
                ready_sent = true;
                if let Some(ref ev) = ready_event {
                    signal_named_event(ev);
                }
            }
            let (paused, allow_keyboard) = {
                let c = control.lock().unwrap_or_else(|e| e.into_inner());
                (c.paused, c.web_keyboard_input)
            };
            if paused != was_paused {
                was_paused = paused;
                let lvl = if paused {
                    MemoryUsageLevel::Low
                } else {
                    MemoryUsageLevel::Normal
                };
                let _ = webview.set_memory_usage_level(lvl);
                if paused {
                    trim_webview_children_working_sets();
                }
            }

            if paused {
                wait_with_message_pump(150);
                continue;
            }

            let active = input.poll_and_forward(
                &webview,
                mon_x,
                mon_y,
                width as i32,
                height as i32,
                dpi_scale,
                allow_keyboard,
            );

            if trimmed_stage == 0 && started.elapsed() >= Duration::from_secs(2) {
                trimmed_stage = 1;
                trim_webview_children_working_sets();
            } else if trimmed_stage == 1 && started.elapsed() >= Duration::from_secs(6) {
                trimmed_stage = 2;
                trim_webview_children_working_sets();
            }
            if last_z.elapsed() >= Duration::from_millis(500) {
                host.ensure_behind_icons();
                last_z = Instant::now();
            }
            wait_with_message_pump(if active { 16 } else { 50 });
        }

        drop(webview);
        drop(web_context);
        Ok(())
    })();

    if com_ok {
        // SAFETY: Paired with successful `CoInitializeEx` on this same thread.
        unsafe {
            CoUninitialize();
        }
    }
    res
}

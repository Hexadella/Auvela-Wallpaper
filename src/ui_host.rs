use crate::desktop::trim_webview_children_working_sets;
use crate::ipc::{import_dropped_paths, SharedState};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
    GetClientRect, GetWindowLongPtrW, IsIconic, LoadCursorW, LoadIconW, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, UnregisterClassW,
    CW_USEDEFAULT, GWLP_USERDATA, HICON, HMENU, ICON_BIG, ICON_SMALL, IDC_ARROW, IDI_APPLICATION,
    LR_DEFAULTCOLOR, MINMAXINFO, SIZE_MINIMIZED, SW_RESTORE, SW_SHOW, WINDOW_EX_STYLE, WM_ACTIVATE,
    WM_CLOSE, WM_GETMINMAXINFO, WM_SETICON, WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    DragDropEvent, MemoryUsageLevel, Rect, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

const LOGO_PNG: &[u8] = include_bytes!("../design/assets/logo.png");
static NEXT_UI_CLASS_ID: AtomicUsize = AtomicUsize::new(1);

// Compact WebView2 flags (<600 chars) minimizing RAM and disabling SSD shader/disk cache wear,
// without artificial GPU tile caps that trigger black tiles/double-renders when maximized on iGPUs.
const UI_BROWSER_ARGS: &str = "\
--disable-features=msWebOOUI,msPdfOOUI,Translate,OptimizationHints,MediaRouter,BackForwardCache,Prerender2,LensOverlay,msEdgeSidebarV2,msEdgeMiniMenu \
--no-first-run \
--disable-background-networking \
--disable-component-update \
--disable-sync \
--disable-extensions \
--disable-logging \
--disable-gpu-shader-disk-cache \
--renderer-process-limit=1 \
--js-flags=--max-old-space-size=64 \
--disk-cache-size=1 \
--media-cache-size=1";

type ResizeCallback = Box<dyn Fn(u32, u32)>;

struct UiWindowState {
    close_requested: Cell<bool>,
    minimized: Cell<bool>,
    inactive: Cell<bool>,
    live_resize: RefCell<Option<ResizeCallback>>,
}

struct OwnedIcon(HICON);

impl OwnedIcon {
    fn from_png(png: &[u8], size: i32) -> Option<Self> {
        // SAFETY: `png` is a valid static PNG slice; returned HICON is owned by OwnedIcon and destroyed on drop.
        unsafe { CreateIconFromResourceEx(png, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }
            .ok()
            .map(Self)
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: HICON is owned exclusively by OwnedIcon and destroyed once.
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

struct UiWindow {
    hwnd: HWND,
    hinstance: HINSTANCE,
    class_name_wide: Vec<u16>,
    bg_brush: HBRUSH,
    _icon_big: Option<OwnedIcon>,
    _icon_small: Option<OwnedIcon>,
    state: Box<UiWindowState>,
}

impl UiWindow {
    fn new(title: &str, width: i32, height: i32) -> Result<Self, String> {
        // SAFETY: Registers a unique Win32 window class and creates an owned top-level HWND;
        // `state` is pinned in a Box stored in `UiWindow` and cleared from GWLP_USERDATA before DestroyWindow.
        unsafe {
            let hmodule = GetModuleHandleW(PCWSTR::null())
                .map_err(|e| format!("GetModuleHandleW failed: {}", e))?;
            let hinstance = HINSTANCE(hmodule.0);

            let id = NEXT_UI_CLASS_ID.fetch_add(1, Ordering::Relaxed);
            let class_name_wide: Vec<u16> = format!("AuvelaUiWindow_{}\0", id)
                .encode_utf16()
                .collect();
            let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

            let icon_big = OwnedIcon::from_png(LOGO_PNG, 48);
            let icon_small = OwnedIcon::from_png(LOGO_PNG, 16);
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let fallback_icon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            let bg_brush = CreateSolidBrush(COLORREF(0x0012_0F0E));

            let wc = WNDCLASSW {
                lpfnWndProc: Some(ui_wnd_proc),
                hInstance: hinstance,
                hCursor: cursor,
                hIcon: icon_big.as_ref().map_or(fallback_icon, |i| i.0),
                hbrBackground: bg_brush,
                lpszClassName: PCWSTR(class_name_wide.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                if !bg_brush.is_invalid() {
                    let _ = DeleteObject(bg_brush);
                }
                return Err("RegisterClassW(ui) failed".into());
            }

            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name_wide.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                width,
                height,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = UnregisterClassW(PCWSTR(class_name_wide.as_ptr()), hinstance);
                    if !bg_brush.is_invalid() {
                        let _ = DeleteObject(bg_brush);
                    }
                    return Err(format!("CreateWindowExW(ui) failed: {}", e));
                }
            };

            let state = Box::new(UiWindowState {
                close_requested: Cell::new(false),
                minimized: Cell::new(false),
                inactive: Cell::new(false),
                live_resize: RefCell::new(None),
            });
            let state_ptr = &*state as *const UiWindowState as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);

            if let Some(ref big) = icon_big {
                SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big.0 .0 as isize));
            }
            if let Some(ref sm) = icon_small {
                SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(sm.0 .0 as isize));
            }

            // Native Windows 11 dark titlebar and rounded corners.
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const i32 as *const c_void,
                size_of::<i32>() as u32,
            );
            let round: u32 = 2;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &round as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            );

            Ok(Self {
                hwnd,
                hinstance,
                class_name_wide,
                bg_brush,
                _icon_big: icon_big,
                _icon_small: icon_small,
                state,
            })
        }
    }

    fn client_size(&self) -> (u32, u32) {
        let mut r = RECT::default();
        // SAFETY: `self.hwnd` is a live window owned by `UiWindow` and `r` is a valid stack RECT.
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
    }

    fn focus(&self) {
        // SAFETY: `self.hwnd` is a live top-level window owned by `UiWindow`.
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }
}

impl Drop for UiWindow {
    fn drop(&mut self) {
        self.state.live_resize.borrow_mut().take();
        // SAFETY: Detaches GWLP_USERDATA before destroying the owned HWND, class, and brush.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(PCWSTR(self.class_name_wide.as_ptr()), self.hinstance);
            if !self.bg_brush.is_invalid() {
                let _ = DeleteObject(self.bg_brush);
            }
        }
    }
}

impl HasWindowHandle for UiWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let nz = NonZeroIsize::new(self.hwnd.0 as isize).ok_or(HandleError::Unavailable)?;
        let mut handle = Win32WindowHandle::new(nz);
        handle.hinstance = NonZeroIsize::new(self.hinstance.0 as isize);
        // SAFETY: `self.hwnd` outlives any borrowed `WindowHandle<'_>`.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

impl HasDisplayHandle for UiWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: `WindowsDisplayHandle` is a zero-sized marker valid on Windows.
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new()))
        })
    }
}

unsafe extern "system" fn ui_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const UiWindowState;
    if !ptr.is_null() {
        let st = &*ptr;
        match msg {
            WM_CLOSE => {
                st.close_requested.set(true);
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let mmi = lparam.0 as *mut MINMAXINFO;
                if !mmi.is_null() {
                    (*mmi).ptMinTrackSize.x = 760;
                    (*mmi).ptMinTrackSize.y = 560;
                }
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                let low = (wparam.0 & 0xFFFF) as u32;
                st.inactive.set(low == 0);
            }
            WM_SIZE => {
                let kind = wparam.0 as u32;
                if kind == SIZE_MINIMIZED {
                    st.minimized.set(true);
                } else {
                    st.minimized.set(false);
                    let w = (lparam.0 & 0xFFFF) as u32;
                    let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    if w > 0 && h > 0 {
                        if let Some(cb) = st.live_resize.borrow().as_ref() {
                            cb(w, h);
                        }
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn is_allowed_ui_nav(nav_url: &str, api_port: u16) -> bool {
    let origin = format!("http://127.0.0.1:{}", api_port);
    if nav_url.eq_ignore_ascii_case(&origin) {
        return true;
    }
    let prefix = format!("{}/", origin);
    nav_url
        .as_bytes()
        .get(..prefix.len())
        .map(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
        .unwrap_or(false)
}

/// On-demand WebView2 session: dropping it frees 100% of browser RAM while the tray stays alive.
pub struct UiSession {
    webview: Rc<WebView>,
    _web_context: WebContext,
    window: UiWindow,
    was_low_mem: bool,
    opened_at: Instant,
    trim_stage: u8,
    drag_active: Arc<AtomicBool>,
    last_drag_sent: bool,
    drop_result: Arc<Mutex<Option<(usize, Option<String>)>>>,
}

impl UiSession {
    pub fn open(
        port: u16,
        session_token: &str,
        shared: Arc<Mutex<SharedState>>,
    ) -> Result<Self, String> {
        if session_token.is_empty() || !session_token.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("Invalid session token".into());
        }
        let window = UiWindow::new("Auvela Wallpaper", 1240, 820)?;
        let (w, h) = window.client_size();
        let bounds = Rect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(w, h).into(),
        };

        let data_dir = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Auvela Wallpaper")
            .join("webview-ui");
        let _ = std::fs::create_dir_all(&data_dir);
        let mut web_context = WebContext::new(Some(data_dir));

        let drag_active = Arc::new(AtomicBool::new(false));
        let drop_result: Arc<Mutex<Option<(usize, Option<String>)>>> = Arc::new(Mutex::new(None));
        let drag_cb = drag_active.clone();
        let res_cb = drop_result.clone();
        let shared_cb = shared.clone();

        let init_js = format!(
            "(function(){{var t=\"{}\";if(typeof window.__auvelaSetToken===\"function\"){{window.__auvelaSetToken(t);}}else{{window.__AUVELA_BOOT_TOKEN__=t;}}}})();",
            session_token
        );

        let url = format!("http://127.0.0.1:{}/", port);
        let webview = Rc::new(
            WebViewBuilder::with_web_context(&mut web_context)
                .with_url(&url)
                .with_bounds(bounds)
                .with_background_color((14, 15, 18, 255))
                .with_additional_browser_args(UI_BROWSER_ARGS)
                .with_initialization_script_for_main_only(&init_js, true)
                .with_navigation_handler(move |nav_url| is_allowed_ui_nav(&nav_url, port))
                .with_new_window_req_handler(|_| false)
                .with_drag_drop_handler(move |ev| match ev {
                    DragDropEvent::Enter { .. } => {
                        drag_cb.store(true, Ordering::Relaxed);
                        true
                    }
                    DragDropEvent::Over { .. } => true,
                    DragDropEvent::Leave => {
                        drag_cb.store(false, Ordering::Relaxed);
                        true
                    }
                    DragDropEvent::Drop { paths, .. } => {
                        drag_cb.store(false, Ordering::Relaxed);
                        if !paths.is_empty() {
                            let s_c = shared_cb.clone();
                            let r_c = res_cb.clone();
                            std::thread::spawn(move || {
                                let imported = import_dropped_paths(&s_c, paths);
                                if let Ok(mut guard) = r_c.lock() {
                                    *guard = Some(imported);
                                }
                            });
                        }
                        true
                    }
                    _ => false,
                })
                .build_as_child(&window)
                .map_err(|e| format!("WebView2 init failed: {}", e))?,
        );

        let wv_resize = Rc::clone(&webview);
        *window.state.live_resize.borrow_mut() = Some(Box::new(move |nw, nh| {
            let _ = wv_resize.set_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: PhysicalSize::new(nw, nh).into(),
            });
        }));

        let now = Instant::now();
        Ok(Self {
            webview,
            _web_context: web_context,
            window,
            was_low_mem: false,
            opened_at: now,
            trim_stage: 0,
            drag_active,
            last_drag_sent: false,
            drop_result,
        })
    }

    pub fn close_requested(&self) -> bool {
        self.window.state.close_requested.get()
    }

    pub fn sync_memory_level(&mut self) {
        let dragging = self.drag_active.load(Ordering::Relaxed);
        if dragging != self.last_drag_sent {
            self.last_drag_sent = dragging;
            let script = format!("window.__onDragState && window.__onDragState({});", dragging);
            let _ = self.webview.evaluate_script(&script);
        }

        let dropped = self.drop_result.lock().ok().and_then(|mut g| g.take());
        if let Some((count, first_id)) = dropped {
            let id_json = serde_json::to_string(&first_id).unwrap_or_else(|_| "null".into());
            let script = format!(
                "window.__onDropImported && window.__onDropImported({}, {});",
                count, id_json
            );
            let _ = self.webview.evaluate_script(&script);
        }

        if self.trim_stage == 0 && self.opened_at.elapsed() >= Duration::from_millis(1500) {
            self.trim_stage = 1;
            trim_webview_children_working_sets();
        } else if self.trim_stage == 1 && self.opened_at.elapsed() >= Duration::from_millis(4500) {
            self.trim_stage = 2;
            trim_webview_children_working_sets();
        }

        let low_mem = self.window.state.minimized.get() || self.window.state.inactive.get();
        if low_mem != self.was_low_mem {
            self.was_low_mem = low_mem;
            let level = if low_mem {
                MemoryUsageLevel::Low
            } else {
                MemoryUsageLevel::Normal
            };
            let _ = self.webview.set_memory_usage_level(level);
            if low_mem {
                trim_webview_children_working_sets();
            }
        }
    }

    pub fn focus(&self) {
        self.window.focus();
    }
}

impl Drop for UiSession {
    fn drop(&mut self) {
        // Release the Rc<WebView> held by the resize callback before webview drops.
        self.window.state.live_resize.borrow_mut().take();
    }
}

#[cfg(test)]
mod tests {
    use super::is_allowed_ui_nav;

    #[test]
    fn ui_navigation_allows_only_exact_loopback_origin() {
        assert!(is_allowed_ui_nav("http://127.0.0.1:51234", 51234));
        assert!(is_allowed_ui_nav("http://127.0.0.1:51234/", 51234));
        assert!(is_allowed_ui_nav("http://127.0.0.1:51234/index.html", 51234));

        // Different port prefix, external origins, file://, javascript: blocked
        assert!(!is_allowed_ui_nav("http://127.0.0.1:512340/", 51234));
        assert!(!is_allowed_ui_nav("http://127.0.0.1:51235/", 51234));
        assert!(!is_allowed_ui_nav("http://localhost:51234/", 51234));
        assert!(!is_allowed_ui_nav("https://evil.example/", 51234));
        assert!(!is_allowed_ui_nav("file:///C:/Windows/win.ini", 51234));
        assert!(!is_allowed_ui_nav("javascript:alert(1)", 51234));
        assert!(!is_allowed_ui_nav("🦀🦀🦀🦀🦀🦀🦀🦀🦀🦀", 51234));
    }
}

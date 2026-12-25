use serde::Serialize;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, DeleteDC, EndPaint, EnumDisplayMonitors,
    GetMonitorInfoW, InvalidateRect, MapWindowPoints, RedrawWindow, SelectObject, HDC, HGDIOBJ,
    HMONITOR, MONITORINFOEXW, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE,
    RDW_UPDATENOW, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GetProcessHeap, HeapCompact, HEAP_FLAGS};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, SetProcessWorkingSetSize, SetThreadPriority,
    THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GetSystemMetrics, GetWindow, GetWindowLongPtrW, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostMessageW, RegisterClassW, SendMessageTimeoutW, SetLayeredWindowAttributes,
    SetParent, SetWindowLongPtrW, SetWindowPos, TranslateMessage, UnregisterClassW, CS_HREDRAW,
    CS_VREDRAW, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HMENU, HTTRANSPARENT, LWA_ALPHA,
    MA_NOACTIVATEANDEAT, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SMTO_NORMAL,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WINDOWPOS,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WM_PAINT, WM_WINDOWPOSCHANGING, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
};

#[derive(Debug, Clone, Serialize)]
pub struct MonitorInfo {
    pub id: String,
    pub device_name: String,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbedMode {
    RaisedDesktop24H2,
    ClassicWorkerW,
    ChildWorkerWFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceHint {
    DirectComposition,
    Layered,
}

#[derive(Debug, Clone, Copy)]
pub struct DesktopTarget {
    pub mode: EmbedMode,
    pub parent: HWND,
    pub insert_after: Option<HWND>,
}

// SAFETY: `DesktopTarget` stores immutable Win32 HWND values copied by value across threads.
unsafe impl Send for DesktopTarget {}
// SAFETY: `DesktopTarget` holds read-only HWND identifiers without interior mutability.
unsafe impl Sync for DesktopTarget {}

pub fn enable_dpi_awareness() {
    // SAFETY: Process-wide Win32 DPI awareness configuration safe to call at startup.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn trim_process_memory() {
    // SAFETY: Operates solely on the current process handle and process heap.
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            let _ = HeapCompact(heap, HEAP_FLAGS(0));
        }
        let proc_h = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(proc_h, usize::MAX, usize::MAX);
        let _ = K32EmptyWorkingSet(proc_h);
    }
}

/// Lowers steady-state wallpaper worker thread priority so games and foreground apps always win CPU.
pub fn lower_thread_priority() {
    // SAFETY: Operates on the current thread pseudo-handle.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Trims unused working-set pages of the current process and all child msedgewebview2.exe processes.
pub fn trim_webview_children_working_sets() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, SetProcessWorkingSetSize, PROCESS_SET_QUOTA,
    };

    trim_process_memory();
    // SAFETY: ToolHelp snapshot and opened process handles are checked valid and closed via CloseHandle.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        if snap.is_invalid() {
            return;
        }

        let mut rows: Vec<(u32, u32, String)> = Vec::new();
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
                rows.push((entry.th32ParentProcessID, entry.th32ProcessID, name));
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);

        let self_pid = GetCurrentProcessId();
        let mut webview_pids: Vec<u32> = Vec::new();
        // Collect direct msedgewebview2.exe children, then their descendants.
        let mut queue = vec![self_pid];
        while let Some(parent_id) = queue.pop() {
            for &(ppid, pid, ref name) in &rows {
                if ppid == parent_id && name == "msedgewebview2.exe" && !webview_pids.contains(&pid) {
                    webview_pids.push(pid);
                    queue.push(pid);
                }
            }
        }

        for pid in webview_pids {
            if let Ok(proc_h) = OpenProcess(PROCESS_SET_QUOTA, false, pid) {
                let _ = SetProcessWorkingSetSize(proc_h, usize::MAX, usize::MAX);
                let _ = CloseHandle(proc_h);
            }
        }
    }
}

/// Pumps pending Win32 messages on the calling thread so cross-process parented HWNDs never deadlock Explorer.
pub fn pump_thread_messages() {
    // SAFETY: Pumps the calling thread's own Win32 message queue using a stack MSG struct.
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Pumps Win32 messages on the main supervisor thread while collecting thread-level WM_HOTKEY IDs.
pub fn pump_thread_messages_with_hotkeys() -> Vec<i32> {
    let mut fired = Vec::new();
    // SAFETY: Pumps the calling thread's own Win32 message queue using a stack MSG struct.
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_HOTKEY {
                fired.push(msg.wParam.0 as i32);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    fired
}

/// Signals a named Win32 event created by the supervisor once a new worker paints its first frame.
pub fn signal_named_event(name: &str) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16; any opened handle is closed via CloseHandle.
    unsafe {
        if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr())) {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
        }
    }
}

/// Returns the current Progman HWND raw value (0 if Explorer shell is not ready yet).
pub fn current_progman_hwnd() -> isize {
    // SAFETY: Read-only Win32 window lookup by static class name.
    unsafe {
        FindWindowW(w!("Progman"), PCWSTR::null())
            .map(|h| h.0 as isize)
            .unwrap_or(0)
    }
}

/// Checks whether Explorer's desktop shell (Progman/WorkerW + display list) is ready for embedding.
pub fn is_desktop_shell_ready() -> bool {
    current_progman_hwnd() != 0 && find_desktop_target().is_ok() && !enumerate_monitors().is_empty()
}

/// Sleeps up to `max_ms` while waking immediately on any Win32 input/window message.
pub fn wait_with_message_pump(max_ms: u32) {
    pump_thread_messages();
    if max_ms > 0 {
        // SAFETY: Passing `None` handle list waits solely on thread queue input or timeout.
        unsafe {
            MsgWaitForMultipleObjectsEx(None, max_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
        pump_thread_messages();
    }
}

/// Detects the preferred GPU adapter via lightweight DXGI without initializing wgpu or D3D12/Vulkan.
pub fn detect_dxgi_adapter(igpu_first: bool) -> (String, Option<String>) {
    // SAFETY: Read-only DXGI adapter enumeration using COM smart wrappers.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return ("Default GPU".into(), None);
        };
        let mut adapters: Vec<(String, usize, bool)> = Vec::new();
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            if let Ok(desc) = adapter.GetDesc1() {
                if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                let end = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end]);
                let lower = name.to_ascii_lowercase();
                let looks_igpu = lower.contains("intel")
                    || lower.contains("radeon(tm) graphics")
                    || lower.contains("radeon 7")
                    || lower.contains("radeon 6")
                    || lower.contains("vega")
                    || desc.DedicatedVideoMemory <= 2 * 1024 * 1024 * 1024;
                adapters.push((name, desc.DedicatedVideoMemory, looks_igpu));
            }
        }

        if adapters.is_empty() {
            return ("Default GPU".into(), None);
        }

        let picked = if igpu_first {
            adapters
                .iter()
                .find(|a| a.2)
                .or_else(|| adapters.iter().min_by_key(|a| a.1))
        } else {
            adapters.iter().max_by_key(|a| a.1)
        };

        if let Some((name, _, is_igpu)) = picked {
            let tag = if *is_igpu { "iGPU" } else { "dGPU" };
            return (format!("{} ({})", name, tag), Some(name.clone()));
        }
        ("Default GPU".into(), None)
    }
}

pub fn virtual_desktop_rect() -> (i32, i32, i32, i32) {
    // SAFETY: Read-only Win32 system metric queries.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut results: Vec<MonitorInfo> = Vec::new();
    unsafe extern "system" fn callback(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<MonitorInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let raw_name = &info.szDevice;
            let end = raw_name.iter().position(|&c| c == 0).unwrap_or(raw_name.len());
            let device = String::from_utf16_lossy(&raw_name[..end]);
            let is_primary = (info.monitorInfo.dwFlags & 1) != 0;
            let idx = list.len() + 1;
            list.push(MonitorInfo {
                id: format!("mon-{}", idx),
                device_name: device,
                label: if is_primary {
                    format!("Monitor {} (Utama)", idx)
                } else {
                    format!("Monitor {}", idx)
                },
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                is_primary,
            });
        }
        BOOL(1)
    }

    // SAFETY: `results` lives on this stack frame for the entire synchronous EnumDisplayMonitors call.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(callback),
            LPARAM(&mut results as *mut Vec<MonitorInfo> as isize),
        );
    }

    results.sort_by(|a, b| b.is_primary.cmp(&a.is_primary).then(a.x.cmp(&b.x)));
    for (i, m) in results.iter_mut().enumerate() {
        m.id = format!("mon-{}", i + 1);
        m.label = if m.is_primary {
            format!("Monitor {} (Utama)", i + 1)
        } else {
            format!("Monitor {}", i + 1)
        };
    }
    results
}

/// Probes Progman/WorkerW at runtime, handling both Windows 11 24H2+ RaisedDesktop and classic Win10.
pub fn find_desktop_target() -> Result<DesktopTarget, String> {
    // SAFETY: Queries Explorer Progman/WorkerW window hierarchy using Win32 APIs with valid pointers.
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null())
            .map_err(|_| "Progman window not found".to_string())?;

        let mut _res: usize = 0;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0xD),
            LPARAM(0x1),
            SMTO_NORMAL,
            1000,
            Some(&mut _res),
        );

        let progman_ex = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32;
        let has_no_redir = (progman_ex & WS_EX_NOREDIRECTIONBITMAP.0) != 0;

        let defview_in_progman =
            FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null())
                .unwrap_or_default();
        let child_worker = FindWindowExW(progman, HWND::default(), w!("WorkerW"), PCWSTR::null())
            .unwrap_or_default();

        // Retry 0x052C(0, 0) on older Windows builds if no child or sibling WorkerW spawned yet.
        let mut classic_worker = find_classic_sibling_workerw();
        if child_worker.0.is_null() && classic_worker.0.is_null() {
            let _ = SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0),
                LPARAM(0),
                SMTO_NORMAL,
                1000,
                Some(&mut _res),
            );
            classic_worker = find_classic_sibling_workerw();
        }

        if !defview_in_progman.0.is_null() && (has_no_redir || !child_worker.0.is_null()) {
            return Ok(DesktopTarget {
                mode: EmbedMode::RaisedDesktop24H2,
                parent: progman,
                insert_after: Some(defview_in_progman),
            });
        }

        if !classic_worker.0.is_null() {
            return Ok(DesktopTarget {
                mode: EmbedMode::ClassicWorkerW,
                parent: classic_worker,
                insert_after: None,
            });
        }

        if !child_worker.0.is_null() {
            return Ok(DesktopTarget {
                mode: EmbedMode::ChildWorkerWFallback,
                parent: child_worker,
                insert_after: None,
            });
        }

        Err("Desktop WorkerW/Progman target not found".into())
    }
}

fn find_classic_sibling_workerw() -> HWND {
    let mut found = HWND::default();
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let defview =
            FindWindowExW(hwnd, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null())
                .unwrap_or_default();
        if !defview.0.is_null() {
            let worker =
                FindWindowExW(HWND::default(), hwnd, w!("WorkerW"), PCWSTR::null())
                    .unwrap_or_default();
            if !worker.0.is_null() {
                *(lparam.0 as *mut HWND) = worker;
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    // SAFETY: `found` lives on this stack frame for the synchronous EnumWindows callback.
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut found as *mut HWND as isize));
    }
    found
}

pub(crate) fn map_screen_to_parent(parent: HWND, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
    let mut pts = [POINT { x, y }, POINT { x: x + w, y: y + h }];
    // SAFETY: `pts` is a valid 2-element POINT array for MapWindowPoints.
    unsafe {
        let _ = MapWindowPoints(HWND::default(), parent, &mut pts);
    }
    (pts[0].x, pts[0].y, pts[1].x - pts[0].x, pts[1].y - pts[0].y)
}

static NEXT_CLASS_ID: AtomicUsize = AtomicUsize::new(1);
static STATIC_IMAGE_HBITMAP: AtomicIsize = AtomicIsize::new(0);

/// Sets (or clears with 0) the GDI HBITMAP painted during WM_PAINT for static image workers.
pub fn set_static_paint_bitmap(hbitmap_raw: isize) {
    STATIC_IMAGE_HBITMAP.store(hbitmap_raw, Ordering::Release);
}

unsafe extern "system" fn wallpaper_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATEANDEAT as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let hbmp = STATIC_IMAGE_HBITMAP.load(Ordering::Acquire);
            if hbmp != 0 {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.0.is_null() {
                    let mem_dc = CreateCompatibleDC(hdc);
                    if !mem_dc.0.is_null() {
                        let old = SelectObject(mem_dc, HGDIOBJ(hbmp as *mut std::ffi::c_void));
                        let w = (ps.rcPaint.right - ps.rcPaint.left).max(0);
                        let h = (ps.rcPaint.bottom - ps.rcPaint.top).max(0);
                        if w > 0 && h > 0 {
                            let _ = BitBlt(
                                hdc,
                                ps.rcPaint.left,
                                ps.rcPaint.top,
                                w,
                                h,
                                mem_dc,
                                ps.rcPaint.left,
                                ps.rcPaint.top,
                                SRCCOPY,
                            );
                        }
                        let _ = SelectObject(mem_dc, old);
                        let _ = DeleteDC(mem_dc);
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_WINDOWPOSCHANGING => {
            let wp = lparam.0 as *mut WINDOWPOS;
            if !wp.is_null() {
                (*wp).flags |= SWP_NOACTIVATE;
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub struct EmbeddedHost {
    pub hwnd: HWND,
    pub target: DesktopTarget,
    class_name: Vec<u16>,
}

impl EmbeddedHost {
    pub fn create_with_visibility(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        hint: SurfaceHint,
        visible: bool,
    ) -> Result<Self, String> {
        let target = find_desktop_target()?;
        let id = NEXT_CLASS_ID.fetch_add(1, Ordering::Relaxed);
        let class_name: Vec<u16> = format!("AuvelaWallpaper_{}\0", id)
            .encode_utf16()
            .collect();

        // SAFETY: Registers a unique window class and creates/reparents an owned Win32 HWND;
        // cleaned up on failure or in `EmbeddedHost::drop`.
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wallpaper_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err("RegisterClassW failed".into());
            }

            let mut ex_flags = WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0;
            if target.mode == EmbedMode::RaisedDesktop24H2 {
                match hint {
                    SurfaceHint::DirectComposition => ex_flags |= WS_EX_NOREDIRECTIONBITMAP.0,
                    SurfaceHint::Layered => ex_flags |= WS_EX_LAYERED.0,
                }
            }

            let mut base_style = WS_POPUP.0 | WS_CLIPCHILDREN.0 | WS_CLIPSIBLINGS.0;
            if visible {
                base_style |= WS_VISIBLE.0;
            }

            // Create as top-level WS_POPUP first, then switch to WS_CHILD and reparent into Progman/WorkerW.
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(ex_flags),
                PCWSTR(class_name.as_ptr()),
                w!("Auvela Wallpaper Surface"),
                WINDOW_STYLE(base_style),
                x,
                y,
                width,
                height,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), hinstance);
                    return Err(format!("CreateWindowExW failed: {}", e));
                }
            };

            let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let child_style =
                (cur_style & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0)) | WS_CHILD.0;
            SetWindowLongPtrW(hwnd, GWL_STYLE, child_style as isize);

            if (ex_flags & WS_EX_LAYERED.0) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            }

            let _ = SetParent(hwnd, target.parent);

            let (lx, ly, lw, lh) = map_screen_to_parent(target.parent, x, y, width, height);
            let vis_flag = if visible {
                SWP_SHOWWINDOW
            } else {
                SWP_HIDEWINDOW
            };
            let swp_flags = if target.insert_after.is_some() {
                SWP_NOACTIVATE | vis_flag
            } else {
                SWP_NOACTIVATE | SWP_NOZORDER | vis_flag
            };

            let _ = SetWindowPos(
                hwnd,
                target.insert_after.unwrap_or_default(),
                lx,
                ly,
                lw,
                lh,
                swp_flags,
            );

            Ok(Self {
                hwnd,
                target,
                class_name,
            })
        }
    }

    pub fn show(&self) {
        let flags = if self.target.insert_after.is_some() {
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW
        } else {
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW
        };
        // SAFETY: `self.hwnd` is a live window owned by `EmbeddedHost`.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                self.target.insert_after.unwrap_or_default(),
                0,
                0,
                0,
                0,
                flags,
            );
        }
    }

    /// Re-pins our own window behind SHELLDLL_DefView if a GPU swapchain floated it above icons.
    pub fn ensure_behind_icons(&self) {
        let Some(defview) = self.target.insert_after else {
            return;
        };
        // SAFETY: `self.hwnd` is owned by `EmbeddedHost` and `defview` is an existing sibling HWND.
        unsafe {
            let prev = GetWindow(self.hwnd, GW_HWNDPREV).unwrap_or_default();
            if prev.0.is_null() {
                let _ = SetWindowPos(
                    self.hwnd,
                    defview,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

impl Drop for EmbeddedHost {
    fn drop(&mut self) {
        // SAFETY: Destroys the owned HWND and unregisters its unique class at most once.
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = PostMessageW(self.hwnd, WM_DESTROY, WPARAM(0), LPARAM(0));
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if let Ok(hinstance) = GetModuleHandleW(PCWSTR::null()) {
                let _ = UnregisterClassW(PCWSTR(self.class_name.as_ptr()), hinstance);
            }
        }
    }
}

/// Non-destructive desktop repaint after stopping wallpapers so no stale frame lingers.
pub fn refresh_windows_desktop() {
    // SAFETY: Invalidates and redraws the Explorer Progman window when present.
    unsafe {
        if let Ok(progman) = FindWindowW(w!("Progman"), PCWSTR::null()) {
            let _ = InvalidateRect(progman, None, true);
            let _ = RedrawWindow(
                progman,
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
        }
    }
}

const WM_DISPLAYCHANGE_MSG: u32 = 0x007E;
const WM_POWERBROADCAST_MSG: u32 = 0x0218;
const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

static SYS_POWER_RESUMED: AtomicBool = AtomicBool::new(false);
static SYS_DISPLAY_CHANGED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn sys_event_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_POWERBROADCAST_MSG => {
            if matches!(
                wparam.0,
                PBT_APMRESUMESUSPEND_PARAM | PBT_APMRESUMEAUTOMATIC_PARAM
            ) {
                SYS_POWER_RESUMED.store(true, Ordering::Relaxed);
            }
            LRESULT(1)
        }
        WM_DISPLAYCHANGE_MSG => {
            SYS_DISPLAY_CHANGED.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEventKind {
    PowerResumed,
    DisplayChanged,
}

/// Hidden 0x0 top-level window receiving Windows broadcast power (Sleep/Hibernate resume)
/// and display-change (HDMI/monitor hotplug or DPI/resolution change) messages on the main thread.
pub struct SystemEventWatcher {
    hwnd: HWND,
    class_name: Vec<u16>,
}

impl SystemEventWatcher {
    pub fn create() -> Result<Self, String> {
        let id = NEXT_CLASS_ID.fetch_add(1, Ordering::Relaxed);
        let class_name: Vec<u16> = format!("AuvelaSysEvents_{}\0", id)
            .encode_utf16()
            .collect();

        // SAFETY: Registers a unique window class and creates a hidden top-level HWND owned by
        // `SystemEventWatcher`; cleaned up on error or in `Drop`.
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(sys_event_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err("RegisterClassW failed for SystemEventWatcher".into());
            }
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
                PCWSTR(class_name.as_ptr()),
                w!("Auvela System Watcher"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), hinstance);
                    return Err(format!("CreateWindowExW failed for SystemEventWatcher: {}", e));
                }
            };
            Ok(Self { hwnd, class_name })
        }
    }

    pub fn take_pending(&self) -> Option<SystemEventKind> {
        let resumed = SYS_POWER_RESUMED.swap(false, Ordering::AcqRel);
        let display = SYS_DISPLAY_CHANGED.swap(false, Ordering::AcqRel);
        if resumed {
            Some(SystemEventKind::PowerResumed)
        } else if display {
            Some(SystemEventKind::DisplayChanged)
        } else {
            None
        }
    }
}

impl Drop for SystemEventWatcher {
    fn drop(&mut self) {
        // SAFETY: Destroys the owned HWND and unregisters its unique class at most once.
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if let Ok(hinstance) = GetModuleHandleW(PCWSTR::null()) {
                let _ = UnregisterClassW(PCWSTR(self.class_name.as_ptr()), hinstance);
            }
        }
    }
}

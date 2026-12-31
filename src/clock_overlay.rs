use crate::config::ClockOverlayConfig;
use crate::desktop::{find_desktop_target, map_screen_to_parent, pump_thread_messages, EmbedMode};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, InvalidateRect, SelectObject, SetBkMode, SetTextColor, UpdateWindow,
    ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, FF_SWISS, FW_LIGHT, FW_NORMAL, HGDIOBJ, OUT_TT_PRECIS, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SetLayeredWindowAttributes, SetParent, SetWindowLongPtrW, SetWindowPos,
    UnregisterClassW, CS_HREDRAW, CS_VREDRAW, GWL_STYLE, GW_HWNDPREV, HMENU, HTTRANSPARENT,
    HWND_TOP, LWA_ALPHA, LWA_COLORKEY, MA_NOACTIVATEANDEAT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WM_PAINT, WM_WINDOWPOSCHANGING, WINDOWPOS, WNDCLASSW, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

const OVERLAY_W: i32 = 540;
const OVERLAY_H: i32 = 180;
const MARGIN_X: i32 = 54;
const MARGIN_Y: i32 = 48;

/// Chroma-key color (RGB 1, 1, 1) treated as 100% transparent via `SetLayeredWindowAttributes`.
/// Avoids `UpdateLayeredWindow`, which Windows 10/11 DWM rejects on cross-process `WS_CHILD` HWNDs.
const CHROMA_KEY_B: u8 = 1;
const CHROMA_KEY_G: u8 = 1;
const CHROMA_KEY_R: u8 = 1;
const CHROMA_KEY_COLORREF: u32 = 0x0001_0101;

static NEXT_CLOCK_CLASS_ID: AtomicU64 = AtomicU64::new(1);
static CLOCK_OVERLAY_HBITMAP: AtomicIsize = AtomicIsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClockRenderParams {
    cfg: ClockOverlayConfig,
    mon_rect: (i32, i32, i32, i32),
    language: String,
}

pub struct ClockOverlayController {
    stop: Arc<AtomicBool>,
    params: Arc<Mutex<ClockRenderParams>>,
    dirty: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ClockOverlayController {
    pub fn start(cfg: ClockOverlayConfig, mon_rect: (i32, i32, i32, i32), language: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let dirty = Arc::new(AtomicBool::new(true));
        let params = Arc::new(Mutex::new(ClockRenderParams {
            cfg,
            mon_rect,
            language,
        }));

        let stop_t = stop.clone();
        let params_t = params.clone();
        let dirty_t = dirty.clone();
        let handle = thread::spawn(move || {
            run_clock_overlay_loop(stop_t, params_t, dirty_t);
        });

        Self {
            stop,
            params,
            dirty,
            thread: Some(handle),
        }
    }

    pub fn update(&self, cfg: ClockOverlayConfig, mon_rect: (i32, i32, i32, i32), language: String) {
        let next = ClockRenderParams {
            cfg,
            mon_rect,
            language,
        };
        let mut guard = self.params.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != next {
            *guard = next;
            self.dirty.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for ClockOverlayController {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

pub fn compute_overlay_origin(
    mon_rect: (i32, i32, i32, i32),
    w: i32,
    h: i32,
    position: &str,
) -> (i32, i32) {
    let (mx, my, mw, mh) = mon_rect;
    match position {
        "top-left" => (mx + MARGIN_X, my + MARGIN_Y),
        "center" => (mx + (mw - w) / 2, my + (mh - h) / 2 - 24),
        "bottom-left" => (mx + MARGIN_X, my + mh - h - MARGIN_Y - 40),
        "bottom-right" => (mx + mw - w - MARGIN_X, my + mh - h - MARGIN_Y - 40),
        _ => (mx + mw - w - MARGIN_X, my + MARGIN_Y),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn format_clock_lines(
    hour24: u16,
    minute: u16,
    year: u16,
    month: u16,
    day: u16,
    day_of_week: u16,
    use_24h: bool,
    show_date: bool,
    language: &str,
) -> (String, String) {
    let time_str = if use_24h {
        format!("{:02}:{:02}", hour24.min(23), minute.min(59))
    } else {
        let suffix = if hour24 >= 12 { "PM" } else { "AM" };
        let h12 = match hour24 % 12 {
            0 => 12,
            v => v,
        };
        format!("{:02}:{:02} {}", h12, minute.min(59), suffix)
    };

    if !show_date {
        return (time_str, String::new());
    }

    let dow_idx = (day_of_week as usize) % 7;
    let mon_idx = month.saturating_sub(1).min(11) as usize;
    let date_str = match language {
        "id" => {
            const DAYS: [&str; 7] = ["Minggu", "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu"];
            const MONTHS: [&str; 12] = [
                "Januari", "Februari", "Maret", "April", "Mei", "Juni",
                "Juli", "Agustus", "September", "Oktober", "November", "Desember",
            ];
            format!("{}, {} {} {}", DAYS[dow_idx], day, MONTHS[mon_idx], year)
        }
        "zh-CN" => {
            const DAYS: [&str; 7] = ["星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六"];
            format!("{}年{}月{}日 {}", year, month, day, DAYS[dow_idx])
        }
        "tr" => {
            const DAYS: [&str; 7] = ["Pazar", "Pazartesi", "Salı", "Çarşamba", "Perşembe", "Cuma", "Cumartesi"];
            const MONTHS: [&str; 12] = [
                "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran",
                "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım", "Aralık",
            ];
            format!("{} {} {}, {}", day, MONTHS[mon_idx], year, DAYS[dow_idx])
        }
        _ => {
            const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
            const MONTHS: [&str; 12] = [
                "January", "February", "March", "April", "May", "June",
                "July", "August", "September", "October", "November", "December",
            ];
            format!("{}, {} {}, {}", DAYS[dow_idx], MONTHS[mon_idx], day, year)
        }
    };
    (time_str, date_str)
}

/// Converts a grayscale-on-black GDI text mask (BGRA) into an opaque chroma-keyed BGRA bitmap
/// (`RGB(1, 1, 1)` = transparent via `LWA_COLORKEY`) with crisp warm off-white text and dark outline/shadow.
pub fn composite_text_mask_to_chromakey_bgra(
    mask_bgra: &[u8],
    out_bgra: &mut [u8],
    width: usize,
    height: usize,
) {
    let total = width * height;
    if mask_bgra.len() < total * 4 || out_bgra.len() < total * 4 {
        return;
    }

    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) * 4;
            let fg_cov = mask_bgra[idx].max(mask_bgra[idx + 1]).max(mask_bgra[idx + 2]);

            // Sample soft drop shadow offset (-2, -3) + 1px dark rim for legibility over bright wallpapers.
            let mut sh_cov = 0u8;
            if x >= 2 && y >= 3 {
                let sidx = ((y - 3) * width + (x - 2)) * 4;
                sh_cov = mask_bgra[sidx].max(mask_bgra[sidx + 1]).max(mask_bgra[sidx + 2]);
            }
            if fg_cov < 200 && sh_cov < 120 {
                // Subtle 1px halo around glyph strokes prevents chroma-key fringing.
                let y0 = y.saturating_sub(1);
                let y1 = (y + 1).min(height - 1);
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(width - 1);
                for ny in y0..=y1 {
                    for nx in x0..=x1 {
                        let nidx = (ny * width + nx) * 4;
                        let nc = mask_bgra[nidx].max(mask_bgra[nidx + 1]).max(mask_bgra[nidx + 2]);
                        if nc > sh_cov {
                            sh_cov = nc;
                        }
                    }
                }
            }

            if fg_cov < 26 && sh_cov < 44 {
                out_bgra[idx] = CHROMA_KEY_B;
                out_bgra[idx + 1] = CHROMA_KEY_G;
                out_bgra[idx + 2] = CHROMA_KEY_R;
                out_bgra[idx + 3] = 255;
            } else {
                // Blend warm editorial off-white (248, 246, 242) over deep slate shadow (16, 18, 24).
                let t = (f32::from(fg_cov) / 255.0).clamp(0.0, 1.0);
                let r = (16.0 + (248.0 - 16.0) * t).round().clamp(2.0, 255.0) as u8;
                let g = (18.0 + (246.0 - 18.0) * t).round().clamp(2.0, 255.0) as u8;
                let b = (24.0 + (242.0 - 24.0) * t).round().clamp(2.0, 255.0) as u8;
                out_bgra[idx] = b;
                out_bgra[idx + 1] = g;
                out_bgra[idx + 2] = r;
                out_bgra[idx + 3] = 255;
            }
        }
    }
}

fn opacity_pct_to_u8(opacity_pct: u8) -> u8 {
    let clamped = opacity_pct.clamp(40, 100);
    ((u16::from(clamped) * 255 + 50) / 100).min(255) as u8
}

unsafe extern "system" fn clock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATEANDEAT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_WINDOWPOSCHANGING => {
            let wp = lparam.0 as *mut WINDOWPOS;
            if !wp.is_null() {
                (*wp).flags |= SWP_NOACTIVATE;
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let hbmp = CLOCK_OVERLAY_HBITMAP.load(Ordering::Acquire);
            if hbmp != 0 {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.0.is_null() {
                    let mem_dc = CreateCompatibleDC(hdc);
                    if !mem_dc.0.is_null() {
                        let old = SelectObject(mem_dc, HGDIOBJ(hbmp as *mut c_void));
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
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn replace_clock_bitmap(new_raw: isize) {
    let prev = CLOCK_OVERLAY_HBITMAP.swap(new_raw, Ordering::AcqRel);
    if prev != 0 {
        // SAFETY: `prev` was an owned GDI HBITMAP previously created by CreateDIBSection.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(prev as *mut c_void));
        }
    }
}

fn render_clock_surface(
    hwnd: HWND,
    parent: HWND,
    insert_after: HWND,
    params: &ClockRenderParams,
    time_line: &str,
    date_line: &str,
) {
    let (sx, sy) = compute_overlay_origin(
        params.mon_rect,
        OVERLAY_W,
        OVERLAY_H,
        &params.cfg.position,
    );
    let (lx, ly, lw, lh) = map_screen_to_parent(parent, sx, sy, OVERLAY_W, OVERLAY_H);

    let align_flag = match params.cfg.position.as_str() {
        "top-left" | "bottom-left" => DT_LEFT,
        "center" => DT_CENTER,
        _ => DT_RIGHT,
    };

    // SAFETY: Creates temporary GDI memory DCs and 32-bit DIB sections, renders text via DrawTextW,
    // composites chroma-keyed pixels into an owned output DIB painted via WM_PAINT, and frees scratch objects.
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: OVERLAY_W,
                biHeight: -OVERLAY_H, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let dc_mask = CreateCompatibleDC(None);
        if dc_mask.0.is_null() {
            return;
        }

        let mut mask_ptr: *mut c_void = std::ptr::null_mut();
        let mut out_ptr: *mut c_void = std::ptr::null_mut();
        let bmp_mask = CreateDIBSection(dc_mask, &bmi, DIB_RGB_COLORS, &mut mask_ptr, None, 0);
        let bmp_out = CreateDIBSection(dc_mask, &bmi, DIB_RGB_COLORS, &mut out_ptr, None, 0);

        match (bmp_mask, bmp_out) {
            (Ok(bm), Ok(bo)) => {
            if !mask_ptr.is_null() && !out_ptr.is_null() {
                let old_m = SelectObject(dc_mask, HGDIOBJ(bm.0));

                let byte_len = (OVERLAY_W as usize) * (OVERLAY_H as usize) * 4;
                std::ptr::write_bytes(mask_ptr as *mut u8, 0, byte_len);

                let _ = SetBkMode(dc_mask, TRANSPARENT);
                let _ = SetTextColor(dc_mask, COLORREF(0x00FF_FFFF));

                let font_face = to_wide("Segoe UI");
                let time_font = CreateFontW(
                    -84,
                    0,
                    0,
                    0,
                    FW_LIGHT.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_TT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    ANTIALIASED_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR(font_face.as_ptr()),
                );
                let old_f = SelectObject(dc_mask, HGDIOBJ(time_font.0));
                let mut time_w: Vec<u16> = time_line.encode_utf16().collect();
                let mut r_time = RECT {
                    left: 10,
                    top: 6,
                    right: OVERLAY_W - 10,
                    bottom: 108,
                };
                let _ = DrawTextW(
                    dc_mask,
                    &mut time_w,
                    &mut r_time,
                    align_flag | DT_SINGLELINE | DT_NOPREFIX,
                );

                if !date_line.is_empty() {
                    let date_font = CreateFontW(
                        -23,
                        0,
                        0,
                        0,
                        FW_NORMAL.0 as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET.0 as u32,
                        OUT_TT_PRECIS.0 as u32,
                        CLIP_DEFAULT_PRECIS.0 as u32,
                        ANTIALIASED_QUALITY.0 as u32,
                        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                        PCWSTR(font_face.as_ptr()),
                    );
                    let _ = SelectObject(dc_mask, HGDIOBJ(date_font.0));
                    let mut date_w: Vec<u16> = date_line.encode_utf16().collect();
                    let mut r_date = RECT {
                        left: 12,
                        top: 104,
                        right: OVERLAY_W - 12,
                        bottom: OVERLAY_H - 8,
                    };
                    let _ = DrawTextW(
                        dc_mask,
                        &mut date_w,
                        &mut r_date,
                        align_flag | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    let _ = SelectObject(dc_mask, old_f);
                    let _ = DeleteObject(HGDIOBJ(date_font.0));
                } else {
                    let _ = SelectObject(dc_mask, old_f);
                }
                let _ = DeleteObject(HGDIOBJ(time_font.0));

                let mask_slice = std::slice::from_raw_parts(mask_ptr as *const u8, byte_len);
                let out_slice = std::slice::from_raw_parts_mut(out_ptr as *mut u8, byte_len);
                composite_text_mask_to_chromakey_bgra(
                    mask_slice,
                    out_slice,
                    OVERLAY_W as usize,
                    OVERLAY_H as usize,
                );

                let _ = SelectObject(dc_mask, old_m);
                let _ = DeleteObject(HGDIOBJ(bm.0));

                // Transfer ownership of `bo` to WM_PAINT and free the previous bitmap.
                replace_clock_bitmap(bo.0 as isize);

                let alpha = opacity_pct_to_u8(params.cfg.opacity);
                let _ = SetLayeredWindowAttributes(
                    hwnd,
                    COLORREF(CHROMA_KEY_COLORREF),
                    alpha,
                    LWA_COLORKEY | LWA_ALPHA,
                );
                let _ = SetWindowPos(
                    hwnd,
                    insert_after,
                    lx,
                    ly,
                    lw,
                    lh,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                let _ = InvalidateRect(hwnd, None, false);
                let _ = UpdateWindow(hwnd);
            } else {
                let _ = DeleteObject(HGDIOBJ(bm.0));
                let _ = DeleteObject(HGDIOBJ(bo.0));
            }
            }
            (bm_res, bo_res) => {
                if let Ok(bm) = bm_res {
                    let _ = DeleteObject(HGDIOBJ(bm.0));
                }
                if let Ok(bo) = bo_res {
                    let _ = DeleteObject(HGDIOBJ(bo.0));
                }
            }
        }

        let _ = DeleteDC(dc_mask);
    }
}

fn ensure_clock_z_order(hwnd: HWND, insert_after: HWND, raised_24h2: bool) {
    // SAFETY: Queries read-only z-order sibling of our owned HWND and pins it right below desktop
    // icons (above wallpaper workers) if a newly spawned wallpaper worker jumped in front of it.
    unsafe {
        let prev = GetWindow(hwnd, GW_HWNDPREV).unwrap_or_default();
        let needs_repin = if raised_24h2 {
            prev.0 != insert_after.0
        } else {
            !prev.0.is_null()
        };
        if needs_repin {
            let _ = SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }
}

fn run_clock_overlay_loop(
    stop: Arc<AtomicBool>,
    params_arc: Arc<Mutex<ClockRenderParams>>,
    dirty: Arc<AtomicBool>,
) {
    let Ok(target) = find_desktop_target() else {
        return;
    };
    let class_name: Vec<u16> = format!(
        "AuvelaClockOverlay_{}\0",
        NEXT_CLOCK_CLASS_ID.fetch_add(1, Ordering::Relaxed)
    )
    .encode_utf16()
    .collect();

    let init_alpha = {
        let guard = params_arc.lock().unwrap_or_else(|e| e.into_inner());
        opacity_pct_to_u8(guard.cfg.opacity)
    };

    // SAFETY: Registers a unique window class and creates a WS_CHILD + WS_EX_LAYERED click-through
    // window using SetLayeredWindowAttributes (proven on Win10 WorkerW and Win11 24H2 Progman).
    let (hinstance, hwnd) = unsafe {
        let Ok(hinst) = GetModuleHandleW(PCWSTR::null()) else {
            return;
        };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(clock_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }
        let ex_flags =
            WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0;
        let Ok(h) = CreateWindowExW(
            WINDOW_EX_STYLE(ex_flags),
            PCWSTR(class_name.as_ptr()),
            w!("Auvela Clock Overlay"),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            0,
            0,
            OVERLAY_W,
            OVERLAY_H,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), hinst);
            return;
        };
        let cur = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        SetWindowLongPtrW(h, GWL_STYLE, ((cur & !WS_POPUP.0) | WS_CHILD.0) as isize);
        let _ = SetLayeredWindowAttributes(
            h,
            COLORREF(CHROMA_KEY_COLORREF),
            init_alpha,
            LWA_COLORKEY | LWA_ALPHA,
        );
        let _ = SetParent(h, target.parent);
        (hinst, h)
    };

    let raised_24h2 = target.mode == EmbedMode::RaisedDesktop24H2 && target.insert_after.is_some();
    let insert_after = match target.mode {
        EmbedMode::RaisedDesktop24H2 => target.insert_after.unwrap_or(HWND_TOP),
        EmbedMode::ClassicWorkerW | EmbedMode::ChildWorkerWFallback => HWND_TOP,
    };

    let mut last_rendered_key = (u16::MAX, u16::MAX, u16::MAX);
    let mut last_z_ping = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        pump_thread_messages();
        // SAFETY: Read-only Win32 local clock query.
        let st = unsafe { GetLocalTime() };
        let key = (st.wHour, st.wMinute, st.wDay);
        let need_draw = dirty.swap(false, Ordering::Relaxed) || key != last_rendered_key;

        if need_draw {
            let snap = params_arc.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let (t_line, d_line) = format_clock_lines(
                st.wHour,
                st.wMinute,
                st.wYear,
                st.wMonth,
                st.wDay,
                st.wDayOfWeek,
                snap.cfg.use_24h,
                snap.cfg.show_date,
                &snap.language,
            );
            render_clock_surface(hwnd, target.parent, insert_after, &snap, &t_line, &d_line);
            last_rendered_key = key;
            last_z_ping = Instant::now();
        } else if last_z_ping.elapsed() >= Duration::from_millis(400) {
            ensure_clock_z_order(hwnd, insert_after, raised_24h2);
            last_z_ping = Instant::now();
        }

        thread::sleep(Duration::from_millis(120));
    }

    replace_clock_bitmap(0);
    // SAFETY: Destroys our owned window and unregisters its class before exiting the thread.
    unsafe {
        let _ = PostMessageW(hwnd, WM_DESTROY, WPARAM(0), LPARAM(0));
        let _ = DestroyWindow(hwnd);
        let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), hinstance);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_formatting_and_positioning_cover_locales_and_corners() {
        let (t24, d_en) = format_clock_lines(15, 7, 2026, 12, 25, 5, true, true, "en");
        assert_eq!(t24, "15:07");
        assert_eq!(d_en, "Friday, December 25, 2026");

        let (t12, d_id) = format_clock_lines(15, 7, 2026, 12, 25, 5, false, true, "id");
        assert_eq!(t12, "03:07 PM");
        assert_eq!(d_id, "Jumat, 25 Desember 2026");

        let (_, empty_d) = format_clock_lines(0, 5, 2026, 1, 1, 4, false, false, "en");
        assert!(empty_d.is_empty());

        let mon = (0, 0, 1920, 1080);
        assert_eq!(compute_overlay_origin(mon, 540, 180, "top-left"), (54, 48));
        assert_eq!(
            compute_overlay_origin(mon, 540, 180, "top-right"),
            (1920 - 540 - 54, 48)
        );
        assert_eq!(
            compute_overlay_origin(mon, 540, 180, "center"),
            ((1920 - 540) / 2, (1080 - 180) / 2 - 24)
        );
    }

    #[test]
    fn chromakey_text_compositor_marks_background_transparent_and_draws_shadow() {
        let w = 8usize;
        let h = 8usize;
        let mut mask = vec![0u8; w * h * 4];
        // Bright white glyph pixel at (2, 2)
        let p = (2 * w + 2) * 4;
        mask[p] = 255;
        mask[p + 1] = 255;
        mask[p + 2] = 255;

        let mut out = vec![0u8; w * h * 4];
        composite_text_mask_to_chromakey_bgra(&mask, &mut out, w, h);

        // Background corner (0, 0) must be exact chroma key (1, 1, 1)
        assert_eq!(&out[0..3], &[CHROMA_KEY_B, CHROMA_KEY_G, CHROMA_KEY_R]);
        // Foreground pixel at (2, 2) should be warm off-white
        assert!(out[p + 2] > 240 && out[p + 1] > 240 && out[p] > 235);
        // Drop shadow pixel at (4, 5) should be dark slate (not chroma key)
        let s = (5 * w + 4) * 4;
        assert_ne!(&out[s..s + 3], &[CHROMA_KEY_B, CHROMA_KEY_G, CHROMA_KEY_R]);
        assert!(out[s + 2] < 30);

        assert_eq!(opacity_pct_to_u8(100), 255);
        assert_eq!(opacity_pct_to_u8(40), 102);
    }
}

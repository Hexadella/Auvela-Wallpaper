use crate::config::ClockOverlayConfig;
use crate::desktop::{find_desktop_target, map_screen_to_parent, pump_thread_messages, EmbedMode};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    FF_SWISS, FW_LIGHT, FW_NORMAL, HGDIOBJ, OUT_TT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW,
    RegisterClassW, SetParent, SetWindowLongPtrW, SetWindowPos, UnregisterClassW,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, GWL_STYLE, HMENU, HWND_TOP, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_SHOWWINDOW, ULW_ALPHA, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

const OVERLAY_W: i32 = 520;
const OVERLAY_H: i32 = 176;
const MARGIN_X: i32 = 54;
const MARGIN_Y: i32 = 48;

static NEXT_CLOCK_CLASS_ID: AtomicU64 = AtomicU64::new(1);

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

/// Converts a grayscale-on-black GDI text mask buffer (BGRA) into premultiplied BGRA with soft drop shadow.
pub fn composite_text_mask_to_premul_bgra(
    mask_bgra: &[u8],
    out_bgra: &mut [u8],
    width: usize,
    height: usize,
    opacity_pct: u8,
) {
    let op = f32::from(opacity_pct.clamp(40, 100)) / 100.0;
    let total = width * height;
    if mask_bgra.len() < total * 4 || out_bgra.len() < total * 4 {
        return;
    }

    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) * 4;
            let fg_cov = mask_bgra[idx].max(mask_bgra[idx + 1]).max(mask_bgra[idx + 2]);
            let fg_a = (f32::from(fg_cov) / 255.0) * op;

            // Sample soft drop shadow offset (-2, -3) so text stays legible on bright sky wallpapers.
            let sh_a = if x >= 2 && y >= 3 {
                let sidx = ((y - 3) * width + (x - 2)) * 4;
                let scov = mask_bgra[sidx].max(mask_bgra[sidx + 1]).max(mask_bgra[sidx + 2]);
                (f32::from(scov) / 255.0) * 0.52 * op
            } else {
                0.0
            };

            let out_a = fg_a + sh_a * (1.0 - fg_a);
            if out_a <= 0.001 {
                out_bgra[idx] = 0;
                out_bgra[idx + 1] = 0;
                out_bgra[idx + 2] = 0;
                out_bgra[idx + 3] = 0;
            } else {
                // Warm editorial off-white (248, 246, 242) over dark slate shadow (10, 12, 16)
                let r = (248.0 * fg_a + 10.0 * sh_a * (1.0 - fg_a)).round().clamp(0.0, 255.0) as u8;
                let g = (246.0 * fg_a + 12.0 * sh_a * (1.0 - fg_a)).round().clamp(0.0, 255.0) as u8;
                let b = (242.0 * fg_a + 16.0 * sh_a * (1.0 - fg_a)).round().clamp(0.0, 255.0) as u8;
                let a = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                out_bgra[idx] = b;
                out_bgra[idx + 1] = g;
                out_bgra[idx + 2] = r;
                out_bgra[idx + 3] = a;
            }
        }
    }
}

unsafe extern "system" fn clock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT: never intercepts desktop icon clicks
        WM_MOUSEACTIVATE => LRESULT(3), // MA_NOACTIVATE
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn render_layered_clock(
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
    // composites premultiplied alpha into the output DIB, updates the layered HWND, and frees all GDI objects.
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
        let dc_out = CreateCompatibleDC(None);
        if dc_mask.0.is_null() || dc_out.0.is_null() {
            if !dc_mask.0.is_null() {
                let _ = DeleteDC(dc_mask);
            }
            if !dc_out.0.is_null() {
                let _ = DeleteDC(dc_out);
            }
            return;
        }

        let mut mask_ptr: *mut c_void = std::ptr::null_mut();
        let mut out_ptr: *mut c_void = std::ptr::null_mut();
        let bmp_mask = CreateDIBSection(dc_mask, &bmi, DIB_RGB_COLORS, &mut mask_ptr, None, 0);
        let bmp_out = CreateDIBSection(dc_out, &bmi, DIB_RGB_COLORS, &mut out_ptr, None, 0);

        if let (Ok(bm), Ok(bo)) = (bmp_mask, bmp_out) {
            if !mask_ptr.is_null() && !out_ptr.is_null() {
                let old_m = SelectObject(dc_mask, HGDIOBJ(bm.0));
                let old_o = SelectObject(dc_out, HGDIOBJ(bo.0));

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
                    left: 8,
                    top: 6,
                    right: OVERLAY_W - 8,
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
                        left: 10,
                        top: 104,
                        right: OVERLAY_W - 10,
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
                composite_text_mask_to_premul_bgra(
                    mask_slice,
                    out_slice,
                    OVERLAY_W as usize,
                    OVERLAY_H as usize,
                    params.cfg.opacity,
                );

                let dst_pt = POINT { x: lx, y: ly };
                let size = SIZE { cx: lw, cy: lh };
                let src_pt = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&dst_pt),
                    Some(&size),
                    dc_out,
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                let _ = SetWindowPos(
                    hwnd,
                    insert_after,
                    lx,
                    ly,
                    lw,
                    lh,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );

                let _ = SelectObject(dc_mask, old_m);
                let _ = SelectObject(dc_out, old_o);
            }
            let _ = DeleteObject(HGDIOBJ(bm.0));
            let _ = DeleteObject(HGDIOBJ(bo.0));
        }

        let _ = DeleteDC(dc_mask);
        let _ = DeleteDC(dc_out);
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

    // SAFETY: Registers a unique window class and creates a child WS_EX_LAYERED click-through window
    // parented into Progman/WorkerW behind desktop icons; always destroyed before thread exit.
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
        let ex_flags = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0;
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
        let _ = SetParent(h, target.parent);
        (hinst, h)
    };

    let insert_after = match target.mode {
        EmbedMode::RaisedDesktop24H2 => target.insert_after.unwrap_or(HWND_TOP),
        EmbedMode::ClassicWorkerW | EmbedMode::ChildWorkerWFallback => HWND_TOP,
    };

    let mut last_rendered_key = (0u16, 0u16, 0u16);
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
            render_layered_clock(hwnd, target.parent, insert_after, &snap, &t_line, &d_line);
            last_rendered_key = key;
            last_z_ping = Instant::now();
        } else if last_z_ping.elapsed() >= Duration::from_secs(3) {
            // Keep overlay pinned cleanly above wallpaper worker and below icons after switches.
            // SAFETY: `hwnd` is owned by this thread until exit.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    insert_after,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_SHOWWINDOW | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE,
                );
            }
            last_z_ping = Instant::now();
        }

        thread::sleep(Duration::from_millis(250));
    }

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
        assert_eq!(compute_overlay_origin(mon, 520, 176, "top-left"), (54, 48));
        assert_eq!(
            compute_overlay_origin(mon, 520, 176, "top-right"),
            (1920 - 520 - 54, 48)
        );
        assert_eq!(
            compute_overlay_origin(mon, 520, 176, "center"),
            ((1920 - 520) / 2, (1080 - 176) / 2 - 24)
        );
    }

    #[test]
    fn premultiplied_text_compositor_generates_foreground_and_offset_shadow() {
        let w = 8usize;
        let h = 8usize;
        let mut mask = vec![0u8; w * h * 4];
        // Bright white pixel at (2, 2)
        let p = (2 * w + 2) * 4;
        mask[p] = 255;
        mask[p + 1] = 255;
        mask[p + 2] = 255;

        let mut out = vec![0u8; w * h * 4];
        composite_text_mask_to_premul_bgra(&mask, &mut out, w, h, 100);

        // Foreground pixel at (2, 2) should be opaque warm off-white
        assert_eq!(out[p + 3], 255);
        assert!(out[p + 2] > 240);
        // Drop shadow pixel at (4, 5) should have translucent dark alpha
        let s = (5 * w + 4) * 4;
        assert!(out[s + 3] > 100 && out[s + 3] < 160);
        assert!(out[s + 2] < 20);
    }
}

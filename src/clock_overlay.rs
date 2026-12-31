use crate::config::ClockOverlayConfig;
use crate::desktop::{find_desktop_target, pump_thread_messages};
use std::f32::consts::PI;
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
    DT_VCENTER, FF_SWISS, FW_BOLD, FW_LIGHT, FW_NORMAL, FW_SEMIBOLD, HGDIOBJ, OUT_TT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, PostMessageW, RegisterClassW,
    SetWindowLongPtrW, SetWindowPos, UnregisterClassW, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW,
    GWLP_HWNDPARENT, HMENU, HTTRANSPARENT, HWND_BOTTOM, MA_NOACTIVATEANDEAT, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, ULW_ALPHA, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_DESTROY, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_WINDOWPOSCHANGING, WINDOWPOS,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
    WS_VISIBLE,
};

const MARGIN_X: i32 = 54;
const MARGIN_Y: i32 = 48;

const COLOR_WHITE: (u8, u8, u8) = (248, 246, 242);
const COLOR_SILVER: (u8, u8, u8) = (204, 210, 220);
const COLOR_MUTED: (u8, u8, u8) = (160, 168, 180);
const COLOR_COPPER: (u8, u8, u8) = (232, 122, 66);

static NEXT_CLOCK_CLASS_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClockRenderParams {
    cfg: ClockOverlayConfig,
    mon_rect: (i32, i32, i32, i32),
    language: String,
}

#[derive(Debug, Clone)]
pub struct ClockDateParts {
    pub hour_str: String,
    pub min_str: String,
    pub time_full: String,
    pub ampm_badge: String,
    pub weekday_upper: String,
    pub weekday_short: String,
    pub day_month_upper: String,
    pub month_day_short: String,
    pub full_date_upper: String,
    pub year_str: String,
    pub minute_val: u16,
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

pub fn style_canvas_size(style: &str) -> (i32, i32) {
    match style {
        "capsule" => (540, 224),
        "chrono" => (340, 340),
        "architectural" => (560, 192),
        _ => (580, 228), // "editorial"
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
        "bottom-left" => (mx + MARGIN_X, my + mh - h - MARGIN_Y - 48),
        "bottom-right" => (mx + mw - w - MARGIN_X, my + mh - h - MARGIN_Y - 48),
        _ => (mx + mw - w - MARGIN_X, my + MARGIN_Y),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn format_clock_parts(
    hour24: u16,
    minute: u16,
    year: u16,
    month: u16,
    day: u16,
    day_of_week: u16,
    use_24h: bool,
    language: &str,
) -> ClockDateParts {
    let h_clamped = hour24.min(23);
    let m_clamped = minute.min(59);
    let (disp_h, ampm_badge) = if use_24h {
        (h_clamped, "24H · LOCAL".to_string())
    } else {
        let suffix = if h_clamped >= 12 { "PM" } else { "AM" };
        let h12 = match h_clamped % 12 {
            0 => 12,
            v => v,
        };
        (h12, format!("12H · {}", suffix))
    };

    let hour_str = format!("{:02}", disp_h);
    let min_str = format!("{:02}", m_clamped);
    let time_full = format!("{}:{}", hour_str, min_str);
    let year_str = format!("{}", year);

    let dow_idx = (day_of_week as usize) % 7;
    let mon_idx = month.saturating_sub(1).min(11) as usize;

    let (weekday_upper, weekday_short, day_month_upper, month_day_short, full_date_upper) =
        match language {
            "id" => {
                const DAYS: [&str; 7] = [
                    "MINGGU", "SENIN", "SELASA", "RABU", "KAMIS", "JUMAT", "SABTU",
                ];
                const DAYS_S: [&str; 7] = ["MIN", "SEN", "SEL", "RAB", "KAM", "JUM", "SAB"];
                const MONS: [&str; 12] = [
                    "JANUARI", "FEBRUARI", "MARET", "APRIL", "MEI", "JUNI", "JULI", "AGUSTUS",
                    "SEPTEMBER", "OKTOBER", "NOVEMBER", "DESEMBER",
                ];
                const MONS_S: [&str; 12] = [
                    "JAN", "FEB", "MAR", "APR", "MEI", "JUN", "JUL", "AGU", "SEP", "OKT", "NOV",
                    "DES",
                ];
                (
                    DAYS[dow_idx].to_string(),
                    DAYS_S[dow_idx].to_string(),
                    format!("{} {}", day, MONS[mon_idx]),
                    format!("{} {}", day, MONS_S[mon_idx]),
                    format!("{} {} {}", day, MONS[mon_idx], year),
                )
            }
            "zh-CN" => {
                const DAYS: [&str; 7] = [
                    "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
                ];
                const DAYS_S: [&str; 7] = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
                (
                    DAYS[dow_idx].to_string(),
                    DAYS_S[dow_idx].to_string(),
                    format!("{}月{}日", month, day),
                    format!("{}月{}日", month, day),
                    format!("{}年{}月{}日", year, month, day),
                )
            }
            "tr" => {
                const DAYS: [&str; 7] = [
                    "PAZAR",
                    "PAZARTESI",
                    "SALI",
                    "CARSAMBA",
                    "PERSEMBE",
                    "CUMA",
                    "CUMARTESI",
                ];
                const DAYS_S: [&str; 7] = ["PAZ", "PZT", "SAL", "CAR", "PER", "CUM", "CMT"];
                const MONS: [&str; 12] = [
                    "OCAK", "SUBAT", "MART", "NISAN", "MAYIS", "HAZIRAN", "TEMMUZ", "AGUSTOS",
                    "EYLUL", "EKIM", "KASIM", "ARALIK",
                ];
                const MONS_S: [&str; 12] = [
                    "OCA", "SUB", "MAR", "NIS", "MAY", "HAZ", "TEM", "AGU", "EYL", "EKI", "KAS",
                    "ARA",
                ];
                (
                    DAYS[dow_idx].to_string(),
                    DAYS_S[dow_idx].to_string(),
                    format!("{} {}", day, MONS[mon_idx]),
                    format!("{} {}", day, MONS_S[mon_idx]),
                    format!("{} {} {}", day, MONS[mon_idx], year),
                )
            }
            _ => {
                const DAYS: [&str; 7] = [
                    "SUNDAY",
                    "MONDAY",
                    "TUESDAY",
                    "WEDNESDAY",
                    "THURSDAY",
                    "FRIDAY",
                    "SATURDAY",
                ];
                const DAYS_S: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
                const MONS: [&str; 12] = [
                    "JANUARY",
                    "FEBRUARY",
                    "MARCH",
                    "APRIL",
                    "MAY",
                    "JUNE",
                    "JULY",
                    "AUGUST",
                    "SEPTEMBER",
                    "OCTOBER",
                    "NOVEMBER",
                    "DECEMBER",
                ];
                const MONS_S: [&str; 12] = [
                    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV",
                    "DEC",
                ];
                (
                    DAYS[dow_idx].to_string(),
                    DAYS_S[dow_idx].to_string(),
                    format!("{} {}", day, MONS[mon_idx]),
                    format!("{} {}", MONS_S[mon_idx], day),
                    format!("{} {} {}", day, MONS[mon_idx], year),
                )
            }
        };

    ClockDateParts {
        hour_str,
        min_str,
        time_full,
        ampm_badge,
        weekday_upper,
        weekday_short,
        day_month_upper,
        month_day_short,
        full_date_upper,
        year_str,
        minute_val: m_clamped,
    }
}

/// Inserts thin tracking spaces between ASCII letters for an editorial tracked-uppercase look.
fn track_caps(s: &str) -> String {
    if !s.is_ascii() {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() * 2);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// Pure-Rust premultiplied-alpha BGRA canvas for smooth anti-aliased SDF shapes and text blending.
struct PremulCanvas {
    w: usize,
    h: usize,
    /// Straight-float premultiplied RGBA `[r, g, b, a]` per pixel in `0.0..=1.0`.
    buf: Vec<[f32; 4]>,
}

impl PremulCanvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            buf: vec![[0.0; 4]; w * h],
        }
    }

    #[inline]
    fn blend_over(&mut self, x: usize, y: usize, rgb: (u8, u8, u8), alpha: f32) {
        if x >= self.w || y >= self.h || alpha <= 0.0005 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let sr = (f32::from(rgb.0) / 255.0) * a;
        let sg = (f32::from(rgb.1) / 255.0) * a;
        let sb = (f32::from(rgb.2) / 255.0) * a;
        let inv = 1.0 - a;
        let dst = &mut self.buf[y * self.w + x];
        dst[0] = sr + dst[0] * inv;
        dst[1] = sg + dst[1] * inv;
        dst[2] = sb + dst[2] * inv;
        dst[3] = a + dst[3] * inv;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_rounded_box(
        &mut self,
        cx: f32,
        cy: f32,
        half_w: f32,
        half_h: f32,
        radius: f32,
        fill_rgb: (u8, u8, u8),
        fill_a: f32,
        border_rgb: (u8, u8, u8),
        border_a: f32,
        shadow_a: f32,
    ) {
        let r = radius.min(half_w).min(half_h);
        for y in 0..self.h {
            let py = y as f32 + 0.5;
            for x in 0..self.w {
                let px = x as f32 + 0.5;

                // Soft offset drop shadow underneath card
                if shadow_a > 0.001 {
                    let sdx = (px - cx).abs() - (half_w - r);
                    let sdy = (py - (cy + 8.0)).abs() - (half_h - r);
                    let sd = (sdx.max(0.0).hypot(sdy.max(0.0))) + sdx.max(sdy).min(0.0) - r;
                    if sd > 0.0 && sd < 18.0 {
                        let falloff = (1.0 - sd / 18.0).powf(2.2) * shadow_a;
                        self.blend_over(x, y, (6, 8, 12), falloff);
                    }
                }

                let dx = (px - cx).abs() - (half_w - r);
                let dy = (py - cy).abs() - (half_h - r);
                let dist = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - r;

                let inside = (0.5 - dist).clamp(0.0, 1.0);
                if inside > 0.001 {
                    // Subtle vertical depth sheen inside frosted panel
                    let vgrad = ((py - (cy - half_h)) / (half_h * 2.0)).clamp(0.0, 1.0);
                    let fr = (f32::from(fill_rgb.0) + (1.0 - vgrad) * 10.0).min(255.0) as u8;
                    let fg = (f32::from(fill_rgb.1) + (1.0 - vgrad) * 12.0).min(255.0) as u8;
                    let fb = (f32::from(fill_rgb.2) + (1.0 - vgrad) * 14.0).min(255.0) as u8;
                    self.blend_over(x, y, (fr, fg, fb), inside * fill_a);
                }

                if border_a > 0.001 {
                    let rim = (1.1 - (dist + 0.5).abs()).clamp(0.0, 1.0);
                    if rim > 0.001 {
                        self.blend_over(x, y, border_rgb, rim * border_a);
                    }
                }
            }
        }
    }

    fn draw_radial_vignette(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, max_a: f32) {
        for y in 0..self.h {
            let dy = ((y as f32 + 0.5) - cy) / ry;
            for x in 0..self.w {
                let dx = ((x as f32 + 0.5) - cx) / rx;
                let d2 = dx * dx + dy * dy;
                if d2 < 1.0 {
                    let a = (1.0 - d2).powf(1.8) * max_a;
                    self.blend_over(x, y, (8, 10, 14), a);
                }
            }
        }
    }

    fn draw_circle_aa(&mut self, cx: f32, cy: f32, radius: f32, rgb: (u8, u8, u8), alpha: f32) {
        let x0 = ((cx - radius - 2.0).floor().max(0.0)) as usize;
        let x1 = ((cx + radius + 2.0).ceil().min((self.w - 1) as f32)) as usize;
        let y0 = ((cy - radius - 2.0).floor().max(0.0)) as usize;
        let y1 = ((cy + radius + 2.0).ceil().min((self.h - 1) as f32)) as usize;
        for y in y0..=y1 {
            let py = y as f32 + 0.5;
            for x in x0..=x1 {
                let px = x as f32 + 0.5;
                let d = (px - cx).hypot(py - cy);
                let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_over(x, y, rgb, cov * alpha);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_hline(&mut self, x0: f32, x1: f32, y_center: f32, half_t: f32, rgb: (u8, u8, u8), alpha: f32, fade_edges: bool) {
        let ix0 = x0.floor().max(0.0) as usize;
        let ix1 = x1.ceil().min((self.w - 1) as f32) as usize;
        let iy0 = (y_center - half_t - 1.5).floor().max(0.0) as usize;
        let iy1 = (y_center + half_t + 1.5).ceil().min((self.h - 1) as f32) as usize;
        let mid = 0.5 * (x0 + x1);
        let half_len = (0.5 * (x1 - x0)).max(1.0);
        for y in iy0..=iy1 {
            let py = y as f32 + 0.5;
            let vy = (half_t + 0.5 - (py - y_center).abs()).clamp(0.0, 1.0);
            if vy <= 0.001 {
                continue;
            }
            for x in ix0..=ix1 {
                let px = x as f32 + 0.5;
                let edge = if fade_edges {
                    (1.0 - ((px - mid).abs() / half_len)).clamp(0.0, 1.0).powf(0.8)
                } else {
                    1.0
                };
                self.blend_over(x, y, rgb, vy * edge * alpha);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_vline(&mut self, x_center: f32, y0: f32, y1: f32, half_t: f32, rgb: (u8, u8, u8), alpha: f32, fade_edges: bool) {
        let iy0 = y0.floor().max(0.0) as usize;
        let iy1 = y1.ceil().min((self.h - 1) as f32) as usize;
        let ix0 = (x_center - half_t - 1.5).floor().max(0.0) as usize;
        let ix1 = (x_center + half_t + 1.5).ceil().min((self.w - 1) as f32) as usize;
        let mid = 0.5 * (y0 + y1);
        let half_len = (0.5 * (y1 - y0)).max(1.0);
        for y in iy0..=iy1 {
            let py = y as f32 + 0.5;
            let edge = if fade_edges {
                (1.0 - ((py - mid).abs() / half_len)).clamp(0.0, 1.0).powf(0.65)
            } else {
                1.0
            };
            for x in ix0..=ix1 {
                let px = x as f32 + 0.5;
                let vx = (half_t + 0.5 - (px - x_center).abs()).clamp(0.0, 1.0);
                if vx > 0.001 {
                    self.blend_over(x, y, rgb, vx * edge * alpha);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_segment_aa(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        half_t: f32,
        rgb: (u8, u8, u8),
        alpha: f32,
    ) {
        let min_x = x0.min(x1) - half_t - 2.0;
        let max_x = x0.max(x1) + half_t + 2.0;
        let min_y = y0.min(y1) - half_t - 2.0;
        let max_y = y0.max(y1) + half_t + 2.0;
        let ix0 = min_x.floor().max(0.0) as usize;
        let ix1 = max_x.ceil().min((self.w - 1) as f32) as usize;
        let iy0 = min_y.floor().max(0.0) as usize;
        let iy1 = max_y.ceil().min((self.h - 1) as f32) as usize;

        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = (dx * dx + dy * dy).max(0.0001);

        for y in iy0..=iy1 {
            let py = y as f32 + 0.5;
            for x in ix0..=ix1 {
                let px = x as f32 + 0.5;
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let dist = (px - (x0 + dx * t)).hypot(py - (y0 + dy * t));
                let cov = (half_t + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_over(x, y, rgb, cov * alpha);
                }
            }
        }
    }

    /// Draws the precision 60-tick Swiss chronometer dial + glowing copper minute progress arc.
    fn draw_chrono_dial(&mut self, cx: f32, cy: f32, radius: f32, minute_val: u16) {
        // Dark translucent disc + outer subtle ring + drop shadow
        self.draw_rounded_box(
            cx,
            cy,
            radius,
            radius,
            radius,
            (20, 25, 32),
            0.52,
            (225, 232, 240),
            0.28,
            0.30,
        );

        // 60 tick marks around inner rim (longer every 5 minutes)
        for i in 0..60 {
            let ang = (i as f32 / 60.0) * 2.0 * PI - PI * 0.5;
            let is_major = (i % 5) == 0;
            let r_outer = radius - 8.0;
            let r_inner = if is_major { radius - 20.0 } else { radius - 14.0 };
            let x0 = cx + ang.cos() * r_inner;
            let y0 = cy + ang.sin() * r_inner;
            let x1 = cx + ang.cos() * r_outer;
            let y1 = cy + ang.sin() * r_outer;
            let thick = if is_major { 1.15 } else { 0.65 };
            let alpha = if is_major { 0.68 } else { 0.30 };
            self.draw_segment_aa(x0, y0, x1, y1, thick, COLOR_SILVER, alpha);
        }

        // Glowing warm copper progress arc sweeping clockwise from 12 o'clock (min 5% sweep at :00 so arc always shines)
        let frac = ((f32::from(minute_val) / 60.0).max(0.06)).min(1.0);
        let sweep_end = frac * 2.0 * PI;
        for y in 0..self.h {
            let py = y as f32 + 0.5;
            for x in 0..self.w {
                let px = x as f32 + 0.5;
                let dx = px - cx;
                let dy = py - cy;
                let r = dx.hypot(dy);
                let dr = (r - radius).abs();
                if dr > 8.0 {
                    continue;
                }
                // Angle clockwise from top (12 o'clock = 0..2PI)
                let mut ang = dy.atan2(dx) + PI * 0.5;
                if ang < 0.0 {
                    ang += 2.0 * PI;
                }
                if ang <= sweep_end {
                    let core = (2.1 - dr).clamp(0.0, 1.0);
                    let glow = ((8.0 - dr) / 8.0).clamp(0.0, 1.0).powf(2.4) * 0.32;
                    let a = (core * 0.96 + glow).min(1.0);
                    if a > 0.002 {
                        self.blend_over(x, y, COLOR_COPPER, a);
                    }
                }
            }
        }
    }

    /// Composites a GDI grayscale text mask buffer onto this canvas with color + optional drop shadow.
    fn composite_text_mask(
        &mut self,
        mask_bgra: &[u8],
        rgb: (u8, u8, u8),
        alpha_scale: f32,
        shadow_alpha: f32,
    ) {
        if mask_bgra.len() < self.w * self.h * 4 {
            return;
        }
        if shadow_alpha > 0.001 {
            for y in 2..self.h {
                for x in 1..self.w {
                    let sidx = ((y - 2) * self.w + (x - 1)) * 4;
                    let cov = mask_bgra[sidx].max(mask_bgra[sidx + 1]).max(mask_bgra[sidx + 2]);
                    if cov > 2 {
                        self.blend_over(x, y, (6, 8, 12), (f32::from(cov) / 255.0) * shadow_alpha);
                    }
                }
            }
        }
        for y in 0..self.h {
            for x in 0..self.w {
                let idx = (y * self.w + x) * 4;
                let cov = mask_bgra[idx].max(mask_bgra[idx + 1]).max(mask_bgra[idx + 2]);
                if cov > 1 {
                    self.blend_over(x, y, rgb, (f32::from(cov) / 255.0) * alpha_scale);
                }
            }
        }
    }

    /// Writes premultiplied BGRA bytes scaled by user `opacity_pct` (`40..=100`).
    fn write_premul_bgra(&self, out_bgra: &mut [u8], opacity_pct: u8) {
        let op = f32::from(opacity_pct.clamp(40, 100)) / 100.0;
        let len = (self.w * self.h).min(out_bgra.len() / 4);
        for i in 0..len {
            let p = self.buf[i];
            let base = i * 4;
            let r = (p[0] * op * 255.0).round().clamp(0.0, 255.0) as u8;
            let g = (p[1] * op * 255.0).round().clamp(0.0, 255.0) as u8;
            let b = (p[2] * op * 255.0).round().clamp(0.0, 255.0) as u8;
            let a = (p[3] * op * 255.0).round().clamp(0.0, 255.0) as u8;
            out_bgra[base] = b.min(a);
            out_bgra[base + 1] = g.min(a);
            out_bgra[base + 2] = r.min(a);
            out_bgra[base + 3] = a;
        }
    }
}

/// Renders the background SDF/vector art for a given clock style (pure Rust, unit-testable).
fn render_style_backdrop(canvas: &mut PremulCanvas, style: &str, parts: &ClockDateParts, show_date: bool) {
    let wf = canvas.w as f32;
    let hf = canvas.h as f32;
    let cx = wf * 0.5;
    let cy = hf * 0.5;

    match style {
        "capsule" => {
            // Style 1: Frosted Capsule
            canvas.draw_rounded_box(
                cx,
                cy - 4.0,
                wf * 0.455,
                hf * 0.39,
                hf * 0.39,
                (26, 32, 38),
                0.62,
                (235, 240, 246),
                0.26,
                0.34,
            );
            if show_date {
                canvas.draw_hline(cx - 118.0, cx + 118.0, cy + 38.0, 0.75, COLOR_COPPER, 0.78, true);
            }
        }
        "chrono" => {
            // Style 3: Chrono Ring Watch Dial
            canvas.draw_chrono_dial(cx, cy - 2.0, 146.0, parts.minute_val);
        }
        "architectural" => {
            // Style 4: Architectural Split HUD
            let box_hw = wf * 0.435;
            let box_hh = hf * 0.36;
            canvas.draw_rounded_box(
                cx,
                cy,
                box_hw,
                box_hh,
                3.0,
                (20, 24, 30),
                0.64,
                (210, 218, 228),
                0.12,
                0.28,
            );
            // Copper vertical center divider
            canvas.draw_vline(cx + 8.0, cy - box_hh + 20.0, cy + box_hh - 20.0, 0.9, COLOR_COPPER, 0.92, true);

            // 4 crisp L-shaped architectural corner brackets outside the translucent band
            let bx0 = cx - box_hw - 10.0;
            let bx1 = cx + box_hw + 10.0;
            let by0 = cy - box_hh - 10.0;
            let by1 = cy + box_hh + 10.0;
            let arm = 24.0;
            // Top-left
            canvas.draw_hline(bx0, bx0 + arm, by0, 0.85, COLOR_WHITE, 0.78, false);
            canvas.draw_vline(bx0, by0, by0 + arm, 0.85, COLOR_WHITE, 0.78, false);
            // Top-right
            canvas.draw_hline(bx1 - arm, bx1, by0, 0.85, COLOR_WHITE, 0.78, false);
            canvas.draw_vline(bx1, by0, by0 + arm, 0.85, COLOR_WHITE, 0.78, false);
            // Bottom-left
            canvas.draw_hline(bx0, bx0 + arm, by1, 0.85, COLOR_WHITE, 0.78, false);
            canvas.draw_vline(bx0, by1 - arm, by1, 0.85, COLOR_WHITE, 0.78, false);
            // Bottom-right
            canvas.draw_hline(bx1 - arm, bx1, by1, 0.85, COLOR_WHITE, 0.78, false);
            canvas.draw_vline(bx1, by1 - arm, by1, 0.85, COLOR_WHITE, 0.78, false);
        }
        _ => {
            // Style 2: Editorial Floating (default) — boxless with soft radial vignette,
            // flanking hairlines, glowing copper colon dots, and bottom accent dot.
            canvas.draw_radial_vignette(cx, cy, wf * 0.48, hf * 0.48, 0.46);
            if show_date {
                canvas.draw_hline(cx - 240.0, cx - 156.0, 32.0, 0.65, COLOR_SILVER, 0.62, false);
                canvas.draw_hline(cx + 156.0, cx + 240.0, 32.0, 0.65, COLOR_SILVER, 0.62, false);
            }
            // Precision glowing copper colon dots at exact center between HH and MM
            let colon_y = 114.0;
            canvas.draw_circle_aa(cx, colon_y - 19.0, 6.5, COLOR_COPPER, 0.25);
            canvas.draw_circle_aa(cx, colon_y - 19.0, 4.4, COLOR_COPPER, 0.98);
            canvas.draw_circle_aa(cx, colon_y + 19.0, 6.5, COLOR_COPPER, 0.25);
            canvas.draw_circle_aa(cx, colon_y + 19.0, 4.4, COLOR_COPPER, 0.98);

            // Subtle copper accent dot above micro-caption
            canvas.draw_circle_aa(cx, 178.0, 2.7, COLOR_COPPER, 0.92);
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
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATEANDEAT as isize),
        WM_WINDOWPOSCHANGING => {
            let wp = lparam.0 as *mut WINDOWPOS;
            if !wp.is_null() {
                (*wp).flags |= SWP_NOACTIVATE;
                if ((*wp).flags & SWP_NOZORDER).0 == 0 {
                    (*wp).hwndInsertAfter = HWND_BOTTOM;
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Helper that renders one styled text line into `mask_ptr` via GDI `DrawTextW` and composites it
/// onto `canvas` with exact color and drop shadow.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_text_onto_canvas(
    dc_mask: windows::Win32::Graphics::Gdi::HDC,
    mask_ptr: *mut u8,
    byte_len: usize,
    canvas: &mut PremulCanvas,
    text: &str,
    rect: RECT,
    font_height: i32,
    weight: i32,
    align: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    rgb: (u8, u8, u8),
    alpha_scale: f32,
    shadow_alpha: f32,
) {
    if text.is_empty() {
        return;
    }
    std::ptr::write_bytes(mask_ptr, 0, byte_len);
    let font_face = to_wide("Segoe UI");
    let font = CreateFontW(
        font_height,
        0,
        0,
        0,
        weight,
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
    let old_f = SelectObject(dc_mask, HGDIOBJ(font.0));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut r = rect;
    let _ = DrawTextW(
        dc_mask,
        &mut wide,
        &mut r,
        align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let _ = SelectObject(dc_mask, old_f);
    let _ = DeleteObject(HGDIOBJ(font.0));

    let mask_slice = std::slice::from_raw_parts(mask_ptr as *const u8, byte_len);
    canvas.composite_text_mask(mask_slice, rgb, alpha_scale, shadow_alpha);
}

fn render_layered_clock(hwnd: HWND, params: &ClockRenderParams, parts: &ClockDateParts) {
    let style = params.cfg.style.as_str();
    let (w, h) = style_canvas_size(style);
    let (sx, sy) = compute_overlay_origin(params.mon_rect, w, h, &params.cfg.position);
    let show_date = params.cfg.show_date;

    let mut canvas = PremulCanvas::new(w as usize, h as usize);
    render_style_backdrop(&mut canvas, style, parts, show_date);

    // SAFETY: Creates temporary GDI memory DCs and 32-bit DIB sections, draws antialiased text
    // layers onto `canvas`, writes premultiplied BGRA into `dc_out`, calls UpdateLayeredWindow,
    // and releases all GDI handles before returning.
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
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

        match (bmp_mask, bmp_out) {
            (Ok(bm), Ok(bo)) => {
                if !mask_ptr.is_null() && !out_ptr.is_null() {
                    let old_m = SelectObject(dc_mask, HGDIOBJ(bm.0));
                    let old_o = SelectObject(dc_out, HGDIOBJ(bo.0));
                    let byte_len = (w as usize) * (h as usize) * 4;
                    let mptr = mask_ptr as *mut u8;

                    let _ = SetBkMode(dc_mask, TRANSPARENT);
                    let _ = SetTextColor(dc_mask, COLORREF(0x00FF_FFFF));

                    match style {
                        "capsule" => {
                            if show_date {
                                let day_tracked = track_caps(&parts.weekday_upper);
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &day_tracked,
                                    RECT { left: 40, top: 34, right: w - 40, bottom: 62 },
                                    -15,
                                    FW_SEMIBOLD.0 as i32,
                                    DT_CENTER,
                                    COLOR_COPPER,
                                    0.98,
                                    0.35,
                                );
                            }
                            draw_text_onto_canvas(
                                dc_mask,
                                mptr,
                                byte_len,
                                &mut canvas,
                                &parts.time_full,
                                RECT {
                                    left: 40,
                                    top: if show_date { 56 } else { 58 },
                                    right: w - 40,
                                    bottom: if show_date { 142 } else { 154 },
                                },
                                -84,
                                FW_LIGHT.0 as i32,
                                DT_CENTER,
                                COLOR_WHITE,
                                1.0,
                                0.45,
                            );
                            if show_date {
                                let date_tracked = track_caps(&parts.full_date_upper);
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &date_tracked,
                                    RECT { left: 40, top: 156, right: w - 40, bottom: 184 },
                                    -14,
                                    FW_NORMAL.0 as i32,
                                    DT_CENTER,
                                    COLOR_SILVER,
                                    0.94,
                                    0.30,
                                );
                            }
                        }
                        "chrono" => {
                            draw_text_onto_canvas(
                                dc_mask,
                                mptr,
                                byte_len,
                                &mut canvas,
                                &parts.time_full,
                                RECT {
                                    left: 36,
                                    top: if show_date { 112 } else { 126 },
                                    right: w - 36,
                                    bottom: if show_date { 196 } else { 212 },
                                },
                                -72,
                                FW_LIGHT.0 as i32,
                                DT_CENTER,
                                COLOR_WHITE,
                                1.0,
                                0.45,
                            );
                            if show_date {
                                let short_line =
                                    format!("{} · {}", parts.weekday_short, parts.month_day_short);
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &short_line,
                                    RECT { left: 44, top: 194, right: w - 44, bottom: 222 },
                                    -15,
                                    FW_NORMAL.0 as i32,
                                    DT_CENTER,
                                    COLOR_SILVER,
                                    0.92,
                                    0.30,
                                );
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &parts.year_str,
                                    RECT { left: 60, top: 256, right: w - 60, bottom: 280 },
                                    -13,
                                    FW_NORMAL.0 as i32,
                                    DT_CENTER,
                                    COLOR_MUTED,
                                    0.88,
                                    0.25,
                                );
                            }
                        }
                        "architectural" => {
                            let div_x = w / 2 + 8;
                            draw_text_onto_canvas(
                                dc_mask,
                                mptr,
                                byte_len,
                                &mut canvas,
                                &parts.time_full,
                                RECT {
                                    left: 38,
                                    top: 46,
                                    right: div_x - 22,
                                    bottom: h - 46,
                                },
                                -76,
                                FW_BOLD.0 as i32,
                                DT_CENTER,
                                COLOR_WHITE,
                                1.0,
                                0.45,
                            );
                            if show_date {
                                let rx0 = div_x + 24;
                                let rx1 = w - 42;
                                let day_tracked = track_caps(&parts.weekday_upper);
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &day_tracked,
                                    RECT { left: rx0, top: 52, right: rx1, bottom: 78 },
                                    -16,
                                    FW_SEMIBOLD.0 as i32,
                                    DT_LEFT,
                                    COLOR_COPPER,
                                    0.98,
                                    0.30,
                                );
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &parts.day_month_upper,
                                    RECT { left: rx0, top: 82, right: rx1, bottom: 112 },
                                    -20,
                                    FW_SEMIBOLD.0 as i32,
                                    DT_LEFT,
                                    COLOR_WHITE,
                                    0.98,
                                    0.35,
                                );
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &parts.year_str,
                                    RECT { left: rx0, top: 114, right: rx1, bottom: 140 },
                                    -18,
                                    FW_NORMAL.0 as i32,
                                    DT_LEFT,
                                    COLOR_MUTED,
                                    0.92,
                                    0.30,
                                );
                            }
                        }
                        _ => {
                            // Style 2: Editorial Floating (default)
                            let mid_x = w / 2;
                            if show_date {
                                let header = format!(
                                    "{} · {} {}",
                                    parts.weekday_upper, parts.month_day_short, parts.year_str
                                );
                                draw_text_onto_canvas(
                                    dc_mask,
                                    mptr,
                                    byte_len,
                                    &mut canvas,
                                    &header,
                                    RECT { left: 136, top: 18, right: w - 136, bottom: 46 },
                                    -15,
                                    FW_NORMAL.0 as i32,
                                    DT_CENTER,
                                    COLOR_SILVER,
                                    0.95,
                                    0.45,
                                );
                            }
                            // Giant HH left of glowing copper colon, giant MM right of colon
                            draw_text_onto_canvas(
                                dc_mask,
                                mptr,
                                byte_len,
                                &mut canvas,
                                &parts.hour_str,
                                RECT { left: 20, top: 52, right: mid_x - 22, bottom: 170 },
                                -108,
                                FW_LIGHT.0 as i32,
                                DT_RIGHT,
                                COLOR_WHITE,
                                1.0,
                                0.55,
                            );
                            draw_text_onto_canvas(
                                dc_mask,
                                mptr,
                                byte_len,
                                &mut canvas,
                                &parts.min_str,
                                RECT { left: mid_x + 22, top: 52, right: w - 20, bottom: 170 },
                                -108,
                                FW_LIGHT.0 as i32,
                                DT_LEFT,
                                COLOR_WHITE,
                                1.0,
                                0.55,
                            );
                            draw_text_onto_canvas(
                                dc_mask,
                                mptr,
                                byte_len,
                                &mut canvas,
                                &parts.ampm_badge,
                                RECT { left: 120, top: 188, right: w - 120, bottom: 214 },
                                -13,
                                FW_NORMAL.0 as i32,
                                DT_CENTER,
                                COLOR_MUTED,
                                0.90,
                                0.40,
                            );
                        }
                    }

                    let out_slice = std::slice::from_raw_parts_mut(out_ptr as *mut u8, byte_len);
                    canvas.write_premul_bgra(out_slice, params.cfg.opacity);

                    let dst_pt = POINT { x: sx, y: sy };
                    let size = SIZE { cx: w, cy: h };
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
                        HWND_BOTTOM,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                    );

                    let _ = SelectObject(dc_mask, old_m);
                    let _ = SelectObject(dc_out, old_o);
                }
                let _ = DeleteObject(HGDIOBJ(bm.0));
                let _ = DeleteObject(HGDIOBJ(bo.0));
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
        let _ = DeleteDC(dc_out);
    }
}

fn find_desktop_owner_hwnd() -> HWND {
    if let Ok(target) = find_desktop_target() {
        if !target.parent.0.is_null() {
            return target.parent;
        }
    }
    // SAFETY: Read-only Win32 lookup for Progman desktop owner window.
    unsafe { FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or_default() }
}

fn run_clock_overlay_loop(
    stop: Arc<AtomicBool>,
    params_arc: Arc<Mutex<ClockRenderParams>>,
    dirty: Arc<AtomicBool>,
) {
    let class_name: Vec<u16> = format!(
        "AuvelaClockOverlay_{}\0",
        NEXT_CLOCK_CLASS_ID.fetch_add(1, Ordering::Relaxed)
    )
    .encode_utf16()
    .collect();

    let owner = find_desktop_owner_hwnd();
    let (init_w, init_h) = {
        let guard = params_arc.lock().unwrap_or_else(|e| e.into_inner());
        style_canvas_size(&guard.cfg.style)
    };

    // SAFETY: Registers a unique window class and creates a top-level WS_POPUP + WS_EX_LAYERED
    // click-through desktop widget owned by Progman/WorkerW and pinned at HWND_BOTTOM.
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
            init_w,
            init_h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), hinst);
            return;
        };
        if !owner.0.is_null() {
            SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner.0 as isize);
        }
        let _ = SetWindowPos(
            h,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        (hinst, h)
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
            let parts = format_clock_parts(
                st.wHour,
                st.wMinute,
                st.wYear,
                st.wMonth,
                st.wDay,
                st.wDayOfWeek,
                snap.cfg.use_24h,
                &snap.language,
            );
            render_layered_clock(hwnd, &snap, &parts);
            last_rendered_key = key;
            last_z_ping = Instant::now();
        } else if last_z_ping.elapsed() >= Duration::from_secs(1) {
            // SAFETY: `hwnd` is owned exclusively by this thread until exit.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }
            last_z_ping = Instant::now();
        }

        thread::sleep(Duration::from_millis(120));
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
        let p_en = format_clock_parts(15, 7, 2026, 12, 31, 4, true, "en");
        assert_eq!(p_en.time_full, "15:07");
        assert_eq!(p_en.weekday_upper, "THURSDAY");
        assert_eq!(p_en.full_date_upper, "31 DECEMBER 2026");

        let p_id = format_clock_parts(15, 7, 2026, 12, 31, 4, false, "id");
        assert_eq!(p_id.time_full, "03:07");
        assert_eq!(p_id.ampm_badge, "12H · PM");
        assert_eq!(p_id.weekday_upper, "KAMIS");
        assert_eq!(p_id.full_date_upper, "31 DESEMBER 2026");

        let mon = (0, 0, 1920, 1080);
        let (cw, ch) = style_canvas_size("chrono");
        assert_eq!((cw, ch), (340, 340));
        assert_eq!(compute_overlay_origin(mon, cw, ch, "top-left"), (54, 48));
        assert_eq!(
            compute_overlay_origin(mon, cw, ch, "top-right"),
            (1920 - cw - 54, 48)
        );
    }

    #[test]
    fn all_four_clock_styles_render_valid_premultiplied_backdrops() {
        let parts = format_clock_parts(10, 15, 2026, 12, 31, 4, true, "en");
        for style in ["capsule", "editorial", "chrono", "architectural"] {
            let (w, h) = style_canvas_size(style);
            let mut canvas = PremulCanvas::new(w as usize, h as usize);
            render_style_backdrop(&mut canvas, style, &parts, true);
            let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
            canvas.write_premul_bgra(&mut out, 90);

            let nonzero = out.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
            assert!(nonzero > 200, "style '{}' rendered too few pixels: {}", style, nonzero);
            // Every pixel must satisfy premultiplied alpha invariant (b,g,r <= a).
            assert!(
                out.as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]),
                "style '{}' violated premultiplied alpha invariant",
                style
            );
        }
    }
}

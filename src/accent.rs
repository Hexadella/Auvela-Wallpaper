use crate::config::{app_data_dir, WallpaperItem, WallpaperKind};
use image::imageops::FilterType;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
    REG_BINARY, REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_DWMCOLORIZATIONCOLORCHANGED,
    WM_SETTINGCHANGE,
};

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn abgr_from_rgb(r: u8, g: u8, b: u8) -> u32 {
    0xFF00_0000 | (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r)
}

pub fn argb_from_rgb(r: u8, g: u8, b: u8) -> u32 {
    0xC400_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let v = f32::from(a) + (f32::from(b) - f32::from(a)) * t.clamp(0.0, 1.0);
    v.round().clamp(0.0, 255.0) as u8
}

/// Generates Windows 10/11's 8-swatch `AccentPalette` (32 bytes, light3..dark3 + base).
pub fn build_accent_palette(r: u8, g: u8, b: u8) -> [u8; 32] {
    let shades: [(u8, u8, u8); 8] = [
        (lerp_u8(r, 255, 0.52), lerp_u8(g, 255, 0.52), lerp_u8(b, 255, 0.52)),
        (lerp_u8(r, 255, 0.34), lerp_u8(g, 255, 0.34), lerp_u8(b, 255, 0.34)),
        (lerp_u8(r, 255, 0.18), lerp_u8(g, 255, 0.18), lerp_u8(b, 255, 0.18)),
        (r, g, b),
        (lerp_u8(r, 0, 0.18), lerp_u8(g, 0, 0.18), lerp_u8(b, 0, 0.18)),
        (lerp_u8(r, 0, 0.36), lerp_u8(g, 0, 0.36), lerp_u8(b, 0, 0.36)),
        (lerp_u8(r, 0, 0.54), lerp_u8(g, 0, 0.54), lerp_u8(b, 0, 0.54)),
        (r, g, b),
    ];
    let mut out = [0u8; 32];
    for (idx, (sr, sg, sb)) in shades.iter().enumerate() {
        let base = idx * 4;
        out[base] = *sr;
        out[base + 1] = *sg;
        out[base + 2] = *sb;
        out[base + 3] = 0x00;
    }
    out
}

/// Parses `rgba(r, g, b, a)` or `rgb(r, g, b)` strings into `(r, g, b)`.
pub fn parse_rgba_string(s: &str) -> Option<(u8, u8, u8)> {
    let inner = s
        .trim()
        .strip_prefix("rgba(")
        .or_else(|| s.trim().strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let mut parts = inner.split(',').map(|p| p.trim().parse::<f32>().ok());
    let r = parts.next()??.round().clamp(0.0, 255.0) as u8;
    let g = parts.next()??.round().clamp(0.0, 255.0) as u8;
    let b = parts.next()??.round().clamp(0.0, 255.0) as u8;
    Some((r, g, b))
}

/// Computes a vibrant, readable dominant RGB accent color from RGB8 pixels (length multiple of 3).
pub fn dominant_rgb_from_pixels(rgb_bytes: &[u8]) -> Option<(u8, u8, u8)> {
    if rgb_bytes.len() < 3 {
        return None;
    }
    let mut sum_r = 0.0f64;
    let mut sum_g = 0.0f64;
    let mut sum_b = 0.0f64;
    let mut total_w = 0.0f64;

    let mut fallback_r = 0.0f64;
    let mut fallback_g = 0.0f64;
    let mut fallback_b = 0.0f64;
    let mut fallback_n = 0.0f64;

    for px in rgb_bytes.as_chunks::<3>().0 {
        let r = f64::from(px[0]);
        let g = f64::from(px[1]);
        let b = f64::from(px[2]);
        fallback_r += r;
        fallback_g += g;
        fallback_b += b;
        fallback_n += 1.0;

        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
        let sat = if max_c > 1.0 {
            (max_c - min_c) / max_c
        } else {
            0.0
        };

        // Prefer mid-brightness, colorful pixels so black letterboxes or blown highlights don't dominate.
        if (0.12..=0.88).contains(&lum) && sat >= 0.14 {
            let mid_bias = 1.0 - (lum - 0.52).abs() * 1.4;
            let w = (sat * sat * 3.0 + 0.2) * mid_bias.max(0.15);
            sum_r += r * w;
            sum_g += g * w;
            sum_b += b * w;
            total_w += w;
        }
    }

    let (mut r, mut g, mut b) = if total_w > 0.01 {
        (sum_r / total_w, sum_g / total_w, sum_b / total_w)
    } else if fallback_n > 0.0 {
        (
            fallback_r / fallback_n,
            fallback_g / fallback_n,
            fallback_b / fallback_n,
        )
    } else {
        return None;
    };

    // Keep accent readable on Windows 11 dark/light surfaces by preventing pitch-black or pure-white.
    let max_c = r.max(g).max(b);
    if max_c < 72.0 {
        let lift = if max_c > 1.0 { 72.0 / max_c } else { 1.0 };
        r = (r * lift).min(235.0);
        g = (g * lift).min(235.0);
        b = (b * lift).min(235.0);
    } else if r.min(g).min(b) > 225.0 {
        r *= 0.82;
        g *= 0.82;
        b *= 0.82;
    }

    Some((
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
    ))
}

fn resolve_preview_image_path(item: &WallpaperItem, project_root: &Path) -> Option<PathBuf> {
    if let Some(rel) = item.thumb.strip_prefix("/thumbs/") {
        if !rel.contains("..") && !rel.contains('/') && !rel.contains('\\') && !rel.contains(':') {
            let p = app_data_dir().join("thumbs").join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(rel) = item.thumb.strip_prefix("/assets/") {
        if !rel.contains("..") && !rel.contains('\\') && !rel.contains(':') {
            let p = project_root.join("design").join("assets").join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if item.kind == WallpaperKind::Image {
        let p = PathBuf::from(&item.source_path);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Extracts dominant RGB accent color for a wallpaper item and applies it to Windows DWM/Explorer.
pub fn sync_accent_for_item(item: &WallpaperItem, project_root: &Path) -> Option<(u8, u8, u8)> {
    let rgb = resolve_preview_image_path(item, project_root)
        .and_then(|p| image::open(&p).ok())
        .and_then(|img| {
            let small = img.resize_exact(32, 32, FilterType::Nearest).to_rgb8();
            dominant_rgb_from_pixels(small.as_raw())
        })
        .or_else(|| parse_rgba_string(&item.ambient_a))?;

    let _ = apply_windows_accent_color(rgb.0, rgb.1, rgb.2);
    Some(rgb)
}

fn write_reg_dword(subkey: &str, name: &str, value: u32) -> Result<(), String> {
    let sub_w = to_wide(subkey);
    let name_w = to_wide(name);
    let bytes = value.to_le_bytes();
    // SAFETY: Opens or creates HKCU subkey with KEY_WRITE, writes 4-byte REG_DWORD, then closes handle.
    unsafe {
        let mut hkey = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()
        .map_err(|e| format!("RegCreateKeyExW failed: {}", e))?;
        let res = RegSetValueExW(
            hkey,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_DWORD,
            Some(&bytes),
        );
        let _ = RegCloseKey(hkey);
        res.ok().map_err(|e| format!("RegSetValueExW failed: {}", e))
    }
}

fn write_reg_binary(subkey: &str, name: &str, data: &[u8]) -> Result<(), String> {
    let sub_w = to_wide(subkey);
    let name_w = to_wide(name);
    // SAFETY: Opens or creates HKCU subkey with KEY_WRITE, writes REG_BINARY slice, then closes handle.
    unsafe {
        let mut hkey = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()
        .map_err(|e| format!("RegCreateKeyExW failed: {}", e))?;
        let res = RegSetValueExW(
            hkey,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_BINARY,
            Some(data),
        );
        let _ = RegCloseKey(hkey);
        res.ok().map_err(|e| format!("RegSetValueExW failed: {}", e))
    }
}

/// Updates HKCU DWM & Explorer accent colors and notifies Windows shell immediately.
pub fn apply_windows_accent_color(r: u8, g: u8, b: u8) -> Result<(), String> {
    let abgr = abgr_from_rgb(r, g, b);
    let argb = argb_from_rgb(r, g, b);
    let palette = build_accent_palette(r, g, b);

    write_reg_dword(r"Software\Microsoft\Windows\DWM", "AccentColor", abgr)?;
    write_reg_dword(r"Software\Microsoft\Windows\DWM", "ColorizationColor", argb)?;
    write_reg_dword(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent",
        "AccentColorMenu",
        abgr,
    )?;
    write_reg_binary(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent",
        "AccentPalette",
        &palette,
    )?;

    let section_w = to_wide("ImmersiveColorSet");
    // SAFETY: Broadcasts non-blocking WM_DWMCOLORIZATIONCOLORCHANGED and WM_SETTINGCHANGE with
    // short 300ms SMTO_ABORTIFHUNG timeout; `section_w` stays alive for the duration of the call.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_DWMCOLORIZATIONCOLORCHANGED,
            WPARAM(argb as usize),
            LPARAM(1),
            SMTO_ABORTIFHUNG,
            300,
            None,
        );
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(section_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            300,
            None,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dominant_rgb_ignores_dark_bars_and_builds_valid_win11_palette() {
        // 80% near-black bars + 20% vibrant copper-orange pixels
        let mut pixels = Vec::new();
        for _ in 0..80 {
            pixels.extend_from_slice(&[8, 8, 10]);
        }
        for _ in 0..20 {
            pixels.extend_from_slice(&[216, 108, 62]);
        }
        let (r, g, b) = dominant_rgb_from_pixels(&pixels).expect("dominant rgb");
        assert!(r > 180 && g > 80 && g < 140 && b < 90, "got ({},{},{})", r, g, b);

        assert_eq!(abgr_from_rgb(0xD8, 0x6C, 0x3E), 0xFF3E6CD8);
        assert_eq!(argb_from_rgb(0xD8, 0x6C, 0x3E), 0xC4D86C3E);
        let pal = build_accent_palette(216, 108, 62);
        assert_eq!(pal[12..15], [216, 108, 62]);
        assert!(pal[0] > 216); // lighter tint
        assert!(pal[24] < 120); // darker shade
        assert_eq!(parse_rgba_string("rgba(216, 108, 62, 0.28)"), Some((216, 108, 62)));
    }
}

use crate::config::FitMode;
use crate::desktop::{
    lower_thread_priority, pump_thread_messages, set_static_paint_bitmap, signal_named_event,
    trim_process_memory, wait_with_message_pump, EmbeddedHost,
};
use crate::shader_backend::RenderControl;
use image::imageops::FilterType;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, DeleteObject, InvalidateRect, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};

struct GdiBitmap {
    handle: HBITMAP,
}

impl GdiBitmap {
    fn from_bgra(width: u32, height: u32, bgra: &[u8]) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| "Image bitmap dimensions overflow".to_string())?;
        if bgra.len() != expected || width == 0 || height == 0 {
            return Err("Invalid BGRA buffer dimensions".into());
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative height specifies a top-down DIB matching standard image row order.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: expected as u32,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        // SAFETY: `bmi` is initialized with valid top-down 32-bpp dimensions; `CreateDIBSection`
        // allocates a buffer of `expected` bytes at `bits` owned by the returned `HBITMAP` (freed in Drop).
        let handle = unsafe {
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection failed: {}", e))?
        };
        if handle.0.is_null() || bits.is_null() {
            if !handle.0.is_null() {
                // SAFETY: `handle` is an owned non-null GDI bitmap handle.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(handle.0));
                }
            }
            return Err("CreateDIBSection returned null pixel buffer".into());
        }

        // SAFETY: `bits` points to `expected` writable bytes allocated by `CreateDIBSection`,
        // non-overlapping with `bgra`, and `bgra.len() == expected`.
        unsafe {
            ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, expected);
        }

        Ok(Self { handle })
    }

    fn raw(&self) -> isize {
        self.handle.0 as isize
    }
}

impl Drop for GdiBitmap {
    fn drop(&mut self) {
        if !self.handle.0.is_null() {
            // SAFETY: `self.handle` is uniquely owned by `GdiBitmap` and deleted at most once
            // after detaching it from `STATIC_IMAGE_HBITMAP`.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.handle.0));
            }
            self.handle = HBITMAP::default();
        }
    }
}

/// Computes target `(dst_x, dst_y, scaled_w, scaled_h)` for fitting an image onto a monitor canvas.
pub fn compute_fit_rect(
    fit: &FitMode,
    img_w: u32,
    img_h: u32,
    win_w: u32,
    win_h: u32,
) -> (i32, i32, u32, u32) {
    let iw = img_w.max(1) as f64;
    let ih = img_h.max(1) as f64;
    let ww = win_w.max(1) as f64;
    let wh = win_h.max(1) as f64;

    match fit {
        FitMode::Stretch => (0, 0, win_w.max(1), win_h.max(1)),
        FitMode::Cover => {
            let scale = (ww / iw).max(wh / ih);
            let sw = (iw * scale).round().max(1.0) as u32;
            let sh = (ih * scale).round().max(1.0) as u32;
            let dx = (win_w as i32 - sw as i32) / 2;
            let dy = (win_h as i32 - sh as i32) / 2;
            (dx, dy, sw, sh)
        }
        FitMode::Contain => {
            let scale = (ww / iw).min(wh / ih);
            let sw = (iw * scale).round().max(1.0) as u32;
            let sh = (ih * scale).round().max(1.0) as u32;
            let dx = (win_w as i32 - sw as i32) / 2;
            let dy = (win_h as i32 - sh as i32) / 2;
            (dx, dy, sw, sh)
        }
    }
}

fn render_fitted_bgra(
    dyn_img: &image::DynamicImage,
    fit: &FitMode,
    win_w: u32,
    win_h: u32,
) -> Vec<u8> {
    let w = win_w.max(1);
    let h = win_h.max(1);
    let (dx, dy, sw, sh) = compute_fit_rect(fit, dyn_img.width(), dyn_img.height(), w, h);

    // Resize once into RGBA8; for oversized images, Triangle gives sharp, fast downscaling.
    let resized = dyn_img.resize_exact(sw, sh, FilterType::Triangle).to_rgba8();

    // Fill canvas with dark neutral backdrop (#0E0F12 -> BGRA [0x12, 0x0F, 0x0E, 0xFF]).
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for px in out.as_chunks_mut::<4>().0 {
        px[0] = 0x12;
        px[1] = 0x0F;
        px[2] = 0x0E;
        px[3] = 0xFF;
    }

    let copy_x0 = dx.max(0);
    let copy_y0 = dy.max(0);
    let copy_x1 = (dx + sw as i32).min(w as i32);
    let copy_y1 = (dy + sh as i32).min(h as i32);
    if copy_x1 <= copy_x0 || copy_y1 <= copy_y0 {
        return out;
    }

    let src_raw = resized.as_raw();
    let sw_usize = sw as usize;
    let w_usize = w as usize;

    for y in copy_y0..copy_y1 {
        let sy = (y - dy) as usize;
        let sx0 = (copy_x0 - dx) as usize;
        let row_pixels = (copy_x1 - copy_x0) as usize;
        let src_row_start = (sy * sw_usize + sx0) * 4;
        let dst_row_start = (y as usize * w_usize + copy_x0 as usize) * 4;

        let src_slice = &src_raw[src_row_start..src_row_start + row_pixels * 4];
        let dst_slice = &mut out[dst_row_start..dst_row_start + row_pixels * 4];
        for (s, d) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_slice.as_chunks_mut::<4>().0)
        {
            d[0] = s[2]; // B
            d[1] = s[1]; // G
            d[2] = s[0]; // R
            d[3] = 0xFF; // A
        }
    }

    out
}

fn build_bitmap_from_path(img_path: &str, fit: &FitMode, width: u32, height: u32) -> Result<GdiBitmap, String> {
    let dyn_img = image::open(img_path)
        .map_err(|e| format!("Failed opening image {}: {}", img_path, e))?;
    let bgra = render_fitted_bgra(&dyn_img, fit, width, height);
    drop(dyn_img);
    GdiBitmap::from_bgra(width, height, &bgra)
}

/// Lightweight Win32 GDI static image loop (zero DirectX 12 / wgpu overhead, 0% GPU & 0% CPU idle).
pub fn run_image_loop(
    host: &EmbeddedHost,
    width: u32,
    height: u32,
    img_path: String,
    stop: Arc<AtomicBool>,
    control: Arc<Mutex<RenderControl>>,
    ready_event: Option<String>,
) -> Result<(), String> {
    let w = width.max(1);
    let h = height.max(1);
    let mut active_bmp: Option<GdiBitmap> = None;
    let mut last_fit: Option<FitMode> = None;
    let mut last_z_check = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        pump_thread_messages();

        if last_z_check.elapsed() >= Duration::from_millis(600) {
            host.ensure_behind_icons();
            last_z_check = Instant::now();
        }

        let cur_fit = control.lock().unwrap_or_else(|e| e.into_inner()).fit.clone();
        if last_fit.as_ref() != Some(&cur_fit) {
            let next_bmp = build_bitmap_from_path(&img_path, &cur_fit, w, h)?;
            set_static_paint_bitmap(next_bmp.raw());
            let _old = active_bmp.replace(next_bmp);

            let is_first = last_fit.is_none();
            if is_first {
                host.show();
            }
            // SAFETY: `host.hwnd` is a live window owned by `EmbeddedHost` on this thread.
            unsafe {
                let _ = InvalidateRect(host.hwnd, None, false);
                let _ = UpdateWindow(host.hwnd);
            }
            host.ensure_behind_icons();

            if is_first {
                if let Some(ref ev) = ready_event {
                    signal_named_event(ev);
                }
                lower_thread_priority();
            }
            trim_process_memory();
            last_fit = Some(cur_fit);
        }

        wait_with_message_pump(250);
    }

    set_static_paint_bitmap(0);
    drop(active_bmp);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{compute_fit_rect, render_fitted_bgra};
    use crate::config::FitMode;
    use image::{DynamicImage, Rgba, RgbaImage};

    #[test]
    fn compute_fit_rect_handles_cover_contain_and_stretch() {
        // 1000x500 (2:1) image into 1920x1080 (16:9) monitor
        assert_eq!(
            compute_fit_rect(&FitMode::Stretch, 1000, 500, 1920, 1080),
            (0, 0, 1920, 1080)
        );
        // Cover scales height to 1080 -> width 2160, centered at dx = -120
        assert_eq!(
            compute_fit_rect(&FitMode::Cover, 1000, 500, 1920, 1080),
            (-120, 0, 2160, 1080)
        );
        // Contain scales width to 1920 -> height 960, centered at dy = +60
        assert_eq!(
            compute_fit_rect(&FitMode::Contain, 1000, 500, 1920, 1080),
            (0, 60, 1920, 960)
        );
    }

    #[test]
    fn render_fitted_bgra_swaps_rgb_to_bgr_and_letterboxes_contain() {
        // Pure red (R=220, G=40, B=10) 4x2 image in 4x4 canvas with Contain -> top/bottom bars + BGR center
        let src = RgbaImage::from_pixel(4, 2, Rgba([220, 40, 10, 255]));
        let bgra = render_fitted_bgra(&DynamicImage::ImageRgba8(src), &FitMode::Contain, 4, 4);
        assert_eq!(bgra.len(), 4 * 4 * 4);
        // Row 0 is letterbox backdrop (#0E0F12 -> B=0x12, G=0x0F, R=0x0E)
        assert_eq!(&bgra[0..4], &[0x12, 0x0F, 0x0E, 0xFF]);
        // Row 1 (center) is BGR of [220, 40, 10] -> [10, 40, 220, 255]
        let row1 = 4 * 4;
        assert_eq!(&bgra[row1..row1 + 4], &[10, 40, 220, 255]);
    }

    #[test]
    fn gdi_dib_section_creates_1080p_bitmap_without_dx12() {
        let asset = crate::config::project_root_dir()
            .join("design")
            .join("assets")
            .join("kyoto-rain.jpg");
        let t0 = std::time::Instant::now();
        let bmp = super::build_bitmap_from_path(
            &asset.to_string_lossy(),
            &FitMode::Cover,
            1920,
            1080,
        )
        .expect("create 1080p GDI DIB");
        assert_ne!(bmp.raw(), 0);
        eprintln!("[ITEM-2.1] 1080p GDI DIB created in {:?}", t0.elapsed());
        drop(bmp);
    }
}

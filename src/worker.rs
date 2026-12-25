use crate::config::{FitMode, WallpaperKind};
use crate::desktop::{
    enable_dpi_awareness, lower_thread_priority, pump_thread_messages, signal_named_event,
    trim_process_memory, EmbeddedHost, SurfaceHint,
};
use crate::image_backend;
use crate::mpv_backend::MpvPlayer;
use crate::shader_backend::{self, RenderControl};
use crate::web_backend;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{
    MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerLaunchConfig {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub kind: WallpaperKind,
    pub source_path: String,
    pub igpu_first: bool,
    pub preferred_gpu: Option<String>,
    pub fps_limit: u32,
    pub fit: FitMode,
    pub speed: f32,
    pub volume: u32,
    pub paused: bool,
    pub smart_muted: bool,
    #[serde(default)]
    pub web_keyboard_input: bool,
    #[serde(default)]
    pub shader_hue: f32,
    #[serde(default = "default_shader_one")]
    pub shader_brightness: f32,
    #[serde(default = "default_shader_one")]
    pub shader_intensity: f32,
    #[serde(default)]
    pub video_brightness: i32,
    #[serde(default)]
    pub video_contrast: i32,
    #[serde(default)]
    pub video_saturation: i32,
    pub ready_event: Option<String>,
}

fn default_shader_one() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum WorkerControlMsg {
    Update {
        paused: bool,
        speed: f32,
        volume: u32,
        smart_muted: bool,
        fps_limit: u32,
        fit: FitMode,
        #[serde(default)]
        web_keyboard_input: bool,
        #[serde(default)]
        shader_hue: f32,
        #[serde(default = "default_shader_one")]
        shader_brightness: f32,
        #[serde(default = "default_shader_one")]
        shader_intensity: f32,
        #[serde(default)]
        video_brightness: i32,
        #[serde(default)]
        video_contrast: i32,
        #[serde(default)]
        video_saturation: i32,
    },
    Stop,
}

#[derive(Clone)]
struct VideoState {
    paused: bool,
    speed: f32,
    volume: u32,
    smart_muted: bool,
    fit: FitMode,
    brightness: i32,
    contrast: i32,
    saturation: i32,
    dirty: bool,
}

/// Entry point for isolated `--worker` child processes supervised by the tray host.
pub fn run_isolated_worker() {
    enable_dpi_awareness();

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let Some(Ok(first_line)) = lines.next() else {
        return;
    };
    let Ok(cfg) = serde_json::from_str::<WorkerLaunchConfig>(&first_line) else {
        return;
    };

    let stop = Arc::new(AtomicBool::new(false));
    let control = Arc::new(Mutex::new(RenderControl {
        paused: cfg.paused,
        speed: cfg.speed,
        fps_limit: cfg.fps_limit,
        fit: cfg.fit.clone(),
        web_keyboard_input: cfg.web_keyboard_input,
        shader_hue: cfg.shader_hue,
        shader_brightness: cfg.shader_brightness,
        shader_intensity: cfg.shader_intensity,
    }));
    let video_state = Arc::new(Mutex::new(VideoState {
        paused: cfg.paused,
        speed: cfg.speed,
        volume: cfg.volume,
        smart_muted: cfg.smart_muted,
        fit: cfg.fit.clone(),
        brightness: cfg.video_brightness,
        contrast: cfg.video_contrast,
        saturation: cfg.video_saturation,
        dirty: false,
    }));

    // Read live supervisor commands on a dedicated thread; EOF means supervisor exited.
    let stop_r = stop.clone();
    let ctrl_r = control.clone();
    let vid_r = video_state.clone();
    drop(lines);
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(raw) = line else {
                break;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<WorkerControlMsg>(trimmed) {
                match msg {
                    WorkerControlMsg::Stop => {
                        stop_r.store(true, Ordering::Relaxed);
                        break;
                    }
                    WorkerControlMsg::Update {
                        paused,
                        speed,
                        volume,
                        smart_muted,
                        fps_limit,
                        fit,
                        web_keyboard_input,
                        shader_hue,
                        shader_brightness,
                        shader_intensity,
                        video_brightness,
                        video_contrast,
                        video_saturation,
                    } => {
                        if let Ok(mut c) = ctrl_r.lock() {
                            c.paused = paused;
                            c.speed = speed;
                            c.fps_limit = fps_limit;
                            c.fit = fit.clone();
                            c.web_keyboard_input = web_keyboard_input;
                            c.shader_hue = shader_hue;
                            c.shader_brightness = shader_brightness;
                            c.shader_intensity = shader_intensity;
                        }
                        if let Ok(mut v) = vid_r.lock() {
                            v.paused = paused;
                            v.speed = speed;
                            v.volume = volume;
                            v.smart_muted = smart_muted;
                            v.fit = fit;
                            v.brightness = video_brightness;
                            v.contrast = video_contrast;
                            v.saturation = video_saturation;
                            v.dirty = true;
                        }
                    }
                }
            }
        }
        stop_r.store(true, Ordering::Relaxed);
    });

    let hint = match cfg.kind {
        WallpaperKind::Web | WallpaperKind::Image => SurfaceHint::Layered,
        _ => SurfaceHint::DirectComposition,
    };
    let start_visible = matches!(cfg.kind, WallpaperKind::Video | WallpaperKind::Web);
    let host = match EmbeddedHost::create_with_visibility(
        cfg.x,
        cfg.y,
        cfg.width,
        cfg.height,
        hint,
        start_visible,
    ) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Desktop embed failed: {}", e);
            if let Some(ref ev) = cfg.ready_event {
                signal_named_event(ev);
            }
            return;
        }
    };

    let res = match cfg.kind {
        WallpaperKind::Shader => shader_backend::run_shader_loop(
            &host,
            cfg.width.max(1) as u32,
            cfg.height.max(1) as u32,
            cfg.source_path,
            cfg.igpu_first,
            stop.clone(),
            control,
            cfg.ready_event.clone(),
        ),
        WallpaperKind::Image => image_backend::run_image_loop(
            &host,
            cfg.width.max(1) as u32,
            cfg.height.max(1) as u32,
            cfg.source_path,
            stop.clone(),
            control,
            cfg.ready_event.clone(),
        ),
        WallpaperKind::Video => run_video_loop(
            &host,
            cfg.source_path,
            cfg.preferred_gpu,
            stop.clone(),
            video_state,
            cfg.ready_event.clone(),
        ),
        WallpaperKind::Web => web_backend::run_web_loop(
            &host,
            cfg.x,
            cfg.y,
            cfg.width.max(1) as u32,
            cfg.height.max(1) as u32,
            cfg.source_path,
            stop.clone(),
            control,
            cfg.ready_event.clone(),
        ),
    };

    if let Err(e) = res {
        eprintln!("{}", e);
    }
    if let Some(ref ev) = cfg.ready_event {
        signal_named_event(ev);
    }
    drop(host);
}

fn run_video_loop(
    host: &EmbeddedHost,
    path: String,
    preferred_gpu: Option<String>,
    stop: Arc<AtomicBool>,
    updates: Arc<Mutex<VideoState>>,
    ready_event: Option<String>,
) -> Result<(), String> {
    let init = updates.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let eff_vol = if init.smart_muted { 0 } else { init.volume };
    let player = MpvPlayer::start(
        host.hwnd,
        &path,
        &init.fit,
        init.speed,
        eff_vol,
        init.paused,
        preferred_gpu.as_deref(),
    )?;
    player.set_video_eq(init.brightness, init.contrast, init.saturation);

    host.ensure_behind_icons();
    lower_thread_priority();
    trim_process_memory();

    let started = Instant::now();
    let mut ready_sent = false;
    let mut trimmed_stage = 0u8;
    let mut last_z_check = Instant::now();
    let mut was_paused = init.paused;

    while !stop.load(Ordering::Relaxed) {
        pump_thread_messages();
        player.drain_events();

        if !ready_sent && started.elapsed() >= Duration::from_millis(260) {
            ready_sent = true;
            if let Some(ref ev) = ready_event {
                signal_named_event(ev);
            }
        }

        if trimmed_stage == 0 && started.elapsed() >= Duration::from_millis(1500) {
            trimmed_stage = 1;
            trim_process_memory();
        } else if trimmed_stage == 1 && started.elapsed() >= Duration::from_millis(4500) {
            trimmed_stage = 2;
            trim_process_memory();
        }

        if last_z_check.elapsed() >= Duration::from_millis(600) {
            host.ensure_behind_icons();
            last_z_check = Instant::now();
        }

        let pending = {
            let mut u = updates.lock().unwrap_or_else(|e| e.into_inner());
            if u.dirty {
                u.dirty = false;
                Some(u.clone())
            } else {
                None
            }
        };
        if let Some(u) = pending {
            player.set_paused(u.paused);
            player.set_speed(u.speed);
            player.set_volume(if u.smart_muted { 0 } else { u.volume });
            player.apply_fit(&u.fit);
            player.set_video_eq(u.brightness, u.contrast, u.saturation);
            if u.paused && !was_paused {
                trim_process_memory();
            }
            was_paused = u.paused;
        }

        // SAFETY: Passing `None` handle list waits solely for Win32 queue input or the 160ms timeout.
        unsafe {
            MsgWaitForMultipleObjectsEx(None, 160, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    drop(player);
    Ok(())
}

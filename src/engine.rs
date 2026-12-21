use crate::config::{AppConfig, FitMode, MonitorMode, WallpaperItem, WallpaperKind};
use crate::desktop::{
    detect_dxgi_adapter, enumerate_monitors, lower_thread_priority, pump_thread_messages,
    refresh_windows_desktop, trim_process_memory, virtual_desktop_rect, EmbeddedHost, MonitorInfo,
    SurfaceHint,
};
use crate::mpv_backend::{self, MpvPlayer};
use crate::shader_backend::{self, RenderControl};
use crate::web_backend;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{
    MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT,
};

struct WorkerHandle {
    item_id: String,
    stop: Arc<AtomicBool>,
    control: Arc<Mutex<RenderControl>>,
    mpv_cmd: Option<Arc<Mutex<MpvUpdates>>>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct MpvUpdates {
    paused: bool,
    speed: f32,
    volume: u32,
    fit: FitMode,
    dirty: bool,
}

pub struct WallpaperEngine {
    workers: HashMap<String, WorkerHandle>,
    pub monitors: Vec<MonitorInfo>,
    pub global_paused: bool,
    pub auto_paused: bool,
    pub pause_reason: Option<String>,
    pub gpu_adapter: String,
    pub gpu_raw_name: Option<String>,
    pub mpv_available: bool,
    pub last_error: Arc<Mutex<Option<String>>>,
}

impl WallpaperEngine {
    pub fn new(igpu_first: bool) -> Self {
        let (gpu_adapter, gpu_raw_name) = detect_dxgi_adapter(igpu_first);
        Self {
            workers: HashMap::new(),
            monitors: enumerate_monitors(),
            global_paused: false,
            auto_paused: false,
            pause_reason: None,
            gpu_adapter,
            gpu_raw_name,
            mpv_available: mpv_backend::is_available(),
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    pub fn refresh_gpu_info(&mut self, igpu_first: bool) {
        let (label, raw) = detect_dxgi_adapter(igpu_first);
        self.gpu_adapter = label;
        self.gpu_raw_name = raw;
    }

    pub fn refresh_monitors(&mut self) {
        self.monitors = enumerate_monitors();
    }

    pub fn has_active_workers(&self) -> bool {
        !self.workers.is_empty()
    }

    pub fn effective_paused(&self) -> bool {
        self.global_paused || self.auto_paused
    }

    pub fn get_last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }

    pub fn sync_from_config(&mut self, cfg: &AppConfig) {
        self.refresh_monitors();
        *self.last_error.lock().unwrap() = None;
        let desired = self.compute_desired_targets(cfg);

        let keys: Vec<String> = self.workers.keys().cloned().collect();
        for key in keys {
            let keep = match desired.get(&key) {
                Some((_, item)) => self
                    .workers
                    .get(&key)
                    .map(|w| w.item_id == item.id)
                    .unwrap_or(false),
                None => false,
            };
            if !keep {
                self.stop_worker(&key);
            }
        }

        let paused = self.effective_paused();
        let preferred_gpu = if cfg.settings.igpu_first {
            self.gpu_raw_name.clone()
        } else {
            None
        };

        for (key, ((x, y, w, h), item)) in desired {
            if let Some(worker) = self.workers.get(&key) {
                {
                    let mut c = worker.control.lock().unwrap();
                    c.paused = paused;
                    c.speed = item.speed;
                    c.fps_limit = cfg.settings.fps_limit;
                    c.fit = item.fit.clone();
                }
                if let Some(mpv_u) = &worker.mpv_cmd {
                    let mut u = mpv_u.lock().unwrap();
                    u.paused = paused;
                    u.speed = item.speed;
                    u.volume = item.volume;
                    u.fit = item.fit.clone();
                    u.dirty = true;
                }
            } else {
                let handle = spawn_worker(
                    x,
                    y,
                    w,
                    h,
                    item,
                    cfg.settings.igpu_first,
                    preferred_gpu.clone(),
                    cfg.settings.fps_limit,
                    paused,
                    self.last_error.clone(),
                );
                self.workers.insert(key, handle);
            }
        }
        trim_process_memory();
    }

    pub fn apply_pause_state(&mut self, auto_paused: bool, reason: Option<String>) {
        self.auto_paused = auto_paused;
        self.pause_reason = reason;
        let paused = self.effective_paused();
        for worker in self.workers.values() {
            {
                let mut c = worker.control.lock().unwrap();
                c.paused = paused;
            }
            if let Some(mpv_u) = &worker.mpv_cmd {
                let mut u = mpv_u.lock().unwrap();
                u.paused = paused;
                u.dirty = true;
            }
        }
    }

    pub fn set_global_paused(&mut self, paused: bool) {
        self.global_paused = paused;
        self.apply_pause_state(self.auto_paused, self.pause_reason.clone());
    }

    pub fn stop_all(&mut self) {
        let keys: Vec<String> = self.workers.keys().cloned().collect();
        for k in keys {
            self.stop_worker(&k);
        }
        refresh_windows_desktop();
        trim_process_memory();
    }

    fn stop_worker(&mut self, key: &str) {
        if let Some(mut w) = self.workers.remove(key) {
            w.stop.store(true, Ordering::Relaxed);
            if let Some(jh) = w.thread.take() {
                let _ = jh.join();
            }
        }
    }

    fn compute_desired_targets(
        &self,
        cfg: &AppConfig,
    ) -> HashMap<String, ((i32, i32, i32, i32), WallpaperItem)> {
        let mut map = HashMap::new();
        let find_item = |id: &str| cfg.items.iter().find(|i| i.id == id).cloned();

        match cfg.monitor_mode {
            MonitorMode::Span => {
                if let Some(primary) = self.monitors.first() {
                    if let Some(item_id) = cfg.assignments.get(&primary.id) {
                        if let Some(item) = find_item(item_id) {
                            let rect = virtual_desktop_rect();
                            map.insert("span".into(), (rect, item));
                        }
                    }
                }
            }
            MonitorMode::Clone => {
                if let Some(primary) = self.monitors.first() {
                    if let Some(item_id) = cfg.assignments.get(&primary.id) {
                        if let Some(item) = find_item(item_id) {
                            for m in &self.monitors {
                                map.insert(
                                    m.id.clone(),
                                    ((m.x, m.y, m.width, m.height), item.clone()),
                                );
                            }
                        }
                    }
                }
            }
            MonitorMode::PerMonitor => {
                for m in &self.monitors {
                    if let Some(item_id) = cfg.assignments.get(&m.id) {
                        if let Some(item) = find_item(item_id) {
                            map.insert(m.id.clone(), ((m.x, m.y, m.width, m.height), item));
                        }
                    }
                }
            }
        }

        map
    }
}

impl Drop for WallpaperEngine {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_worker(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    item: WallpaperItem,
    igpu_first: bool,
    preferred_gpu: Option<String>,
    fps_limit: u32,
    paused: bool,
    last_error: Arc<Mutex<Option<String>>>,
) -> WorkerHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let control = Arc::new(Mutex::new(RenderControl {
        paused,
        speed: item.speed,
        fps_limit,
        fit: item.fit.clone(),
    }));
    let mpv_cmd = if item.kind == WallpaperKind::Video {
        Some(Arc::new(Mutex::new(MpvUpdates {
            paused,
            speed: item.speed,
            volume: item.volume,
            fit: item.fit.clone(),
            dirty: false,
        })))
    } else {
        None
    };

    let stop_c = stop.clone();
    let ctrl_c = control.clone();
    let mpv_c = mpv_cmd.clone();
    let item_id = item.id.clone();

    let jh = thread::spawn(move || {
        let hint = match item.kind {
            WallpaperKind::Web => SurfaceHint::Layered,
            _ => SurfaceHint::DirectComposition,
        };
        let start_visible = matches!(item.kind, WallpaperKind::Video | WallpaperKind::Web);
        let host = match EmbeddedHost::create_with_visibility(x, y, w, h, hint, start_visible) {
            Ok(h) => h,
            Err(e) => {
                *last_error.lock().unwrap() = Some(format!("Desktop embed gagal: {}", e));
                return;
            }
        };

        let res = match item.kind {
            WallpaperKind::Shader => shader_backend::run_shader_loop(
                &host,
                w.max(1) as u32,
                h.max(1) as u32,
                item.source_path.clone(),
                igpu_first,
                stop_c.clone(),
                ctrl_c,
            ),
            WallpaperKind::Image => shader_backend::run_image_loop(
                &host,
                w.max(1) as u32,
                h.max(1) as u32,
                item.source_path.clone(),
                igpu_first,
                stop_c.clone(),
                ctrl_c,
            ),
            WallpaperKind::Video => run_video_worker(
                &host,
                item.source_path.clone(),
                preferred_gpu,
                stop_c.clone(),
                mpv_c.unwrap(),
            ),
            WallpaperKind::Web => web_backend::run_web_loop(
                &host,
                x,
                y,
                w.max(1) as u32,
                h.max(1) as u32,
                item.source_path.clone(),
                stop_c.clone(),
                ctrl_c,
            ),
        };

        if let Err(e) = res {
            *last_error.lock().unwrap() = Some(format!("{} gagal: {}", item.title, e));
        }

        drop(host);
        trim_process_memory();
    });

    WorkerHandle {
        item_id,
        stop,
        control,
        mpv_cmd,
        thread: Some(jh),
    }
}

fn run_video_worker(
    host: &EmbeddedHost,
    path: String,
    preferred_gpu: Option<String>,
    stop: Arc<AtomicBool>,
    updates: Arc<Mutex<MpvUpdates>>,
) -> Result<(), String> {
    let init = updates.lock().unwrap().clone();
    let player = MpvPlayer::start(
        host.hwnd,
        &path,
        &init.fit,
        init.speed,
        init.volume,
        init.paused,
        preferred_gpu.as_deref(),
    )?;

    host.ensure_behind_icons();
    lower_thread_priority();
    trim_process_memory();

    let started = Instant::now();
    let mut trimmed_stage = 0u8;
    let mut last_z_check = Instant::now();
    let mut was_paused = init.paused;
    while !stop.load(Ordering::Relaxed) {
        pump_thread_messages();
        player.drain_events();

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
            let mut u = updates.lock().unwrap();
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
            player.set_volume(u.volume);
            player.apply_fit(&u.fit);
            if u.paused && !was_paused {
                trim_process_memory();
            }
            was_paused = u.paused;
        }
        // Kernel sleep keeps Rust host CPU near 0% while waking instantly on Win32 messages.
        unsafe {
            MsgWaitForMultipleObjectsEx(None, 220, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    drop(player);
    Ok(())
}

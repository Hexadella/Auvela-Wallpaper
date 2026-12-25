use crate::config::{AppConfig, MonitorMode, WallpaperItem, WallpaperKind};
use crate::desktop::{
    detect_dxgi_adapter, enumerate_monitors, refresh_windows_desktop, trim_process_memory,
    virtual_desktop_rect, MonitorInfo,
};
use crate::mpv_backend;
use crate::worker::{WorkerControlMsg, WorkerLaunchConfig};
use std::collections::HashMap;
use std::io::Write;
use std::mem::size_of;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RETIRING_TIMEOUT: Duration = Duration::from_secs(4);

struct OwnedJobObject(HANDLE);
// SAFETY: Win32 Job Object handles are kernel handles safe to send/share across threads;
// the handle is only closed once in Drop.
unsafe impl Send for OwnedJobObject {}
// SAFETY: All Win32 operations on Job Object handles are thread-safe kernel calls.
unsafe impl Sync for OwnedJobObject {}

impl OwnedJobObject {
    fn new_kill_on_close() -> Option<Self> {
        // SAFETY: `info` is properly initialized and sized for SetInformationJobObject;
        // on failure `handle` is closed immediately before returning None.
        unsafe {
            let handle = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_err()
            {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self(handle))
        }
    }

    fn assign(&self, child: &Child) {
        let proc_h = HANDLE(child.as_raw_handle());
        // SAFETY: Both `self.0` and `proc_h` are valid live Win32 handles for the duration of the call.
        unsafe {
            let _ = AssignProcessToJobObject(self.0, proc_h);
        }
    }
}

impl Drop for OwnedJobObject {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is owned exclusively by this struct and closed once on drop.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedNamedEvent(HANDLE);
// SAFETY: Win32 Event kernel handles are safe to move across threads and closed once in Drop.
unsafe impl Send for OwnedNamedEvent {}
// SAFETY: WaitForSingleObject on a valid Win32 Event handle is thread-safe.
unsafe impl Sync for OwnedNamedEvent {}

impl OwnedNamedEvent {
    fn create(name: &str) -> Option<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16 and outlives the CreateEventW call.
        unsafe { CreateEventW(None, true, false, PCWSTR(wide.as_ptr())).ok().map(Self) }
    }

    fn is_signaled(&self) -> bool {
        // SAFETY: `self.0` is a valid owned Event handle with 0ms non-blocking poll.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for OwnedNamedEvent {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is owned exclusively by this struct and closed once on drop.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct WorkerProcess {
    item_id: String,
    kind: WallpaperKind,
    rect: (i32, i32, i32, i32),
    child: Child,
    stdin: Option<ChildStdin>,
    last_sent: WorkerControlMsg,
}

impl WorkerProcess {
    fn send_msg(&mut self, msg: &WorkerControlMsg) {
        if let Some(ref mut stdin) = self.stdin {
            if let Ok(line) = serde_json::to_string(msg) {
                let _ = writeln!(stdin, "{}", line);
                let _ = stdin.flush();
            }
        }
    }

    fn shutdown(&mut self) {
        self.send_msg(&WorkerControlMsg::Stop);
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_millis(700);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct RetiringWorker {
    worker: WorkerProcess,
    ready_event: Option<OwnedNamedEvent>,
    started_at: Instant,
}

pub struct WallpaperEngine {
    job: Option<OwnedJobObject>,
    workers: HashMap<String, WorkerProcess>,
    retiring: Vec<RetiringWorker>,
    next_event_seq: u64,
    pub monitors: Vec<MonitorInfo>,
    pub global_paused: bool,
    pub auto_paused: bool,
    pub auto_paused_monitor_rect: Option<(i32, i32, i32, i32)>,
    pub app_stopped: bool,
    pub smart_muted: bool,
    pub pause_reason: Option<String>,
    pub gpu_adapter: String,
    pub gpu_raw_name: Option<String>,
    pub mpv_available: bool,
    pub last_error: Arc<Mutex<Option<String>>>,
    last_accent_item_id: Option<String>,
    clock_overlay: Option<crate::clock_overlay::ClockOverlayController>,
}

impl WallpaperEngine {
    pub fn new(igpu_first: bool) -> Self {
        let (gpu_adapter, gpu_raw_name) = detect_dxgi_adapter(igpu_first);
        Self {
            job: OwnedJobObject::new_kill_on_close(),
            workers: HashMap::new(),
            retiring: Vec::new(),
            next_event_seq: 1,
            monitors: enumerate_monitors(),
            global_paused: false,
            auto_paused: false,
            auto_paused_monitor_rect: None,
            app_stopped: false,
            smart_muted: false,
            pause_reason: None,
            gpu_adapter,
            gpu_raw_name,
            mpv_available: mpv_backend::is_available(),
            last_error: Arc::new(Mutex::new(None)),
            last_accent_item_id: None,
            clock_overlay: None,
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

    pub fn monitor_layout_changed(&self) -> bool {
        let live = enumerate_monitors();
        !live.is_empty() && monitor_layouts_differ(&self.monitors, &live)
    }

    fn expected_worker_count(&self, cfg: &AppConfig) -> usize {
        let has_item = |id: &str| cfg.items.iter().any(|i| i.id == id);
        match cfg.monitor_mode {
            MonitorMode::Span => self
                .monitors
                .first()
                .and_then(|p| cfg.assignments.get(&p.id))
                .filter(|id| has_item(id))
                .map(|_| 1)
                .unwrap_or(0),
            MonitorMode::Clone => self
                .monitors
                .first()
                .and_then(|p| cfg.assignments.get(&p.id))
                .filter(|id| has_item(id))
                .map(|_| self.monitors.len())
                .unwrap_or(0),
            MonitorMode::PerMonitor => self
                .monitors
                .iter()
                .filter(|m| {
                    cfg.assignments
                        .get(&m.id)
                        .map(|id| has_item(id))
                        .unwrap_or(false)
                })
                .count(),
        }
    }

    /// Returns true when at least one assigned wallpaper worker has exited or failed to spawn.
    pub fn has_missing_or_dead_workers(&mut self, cfg: &AppConfig) -> bool {
        if self.app_stopped || cfg.assignments.is_empty() {
            return false;
        }
        if self
            .workers
            .values_mut()
            .any(|w| w.child.try_wait().ok().flatten().is_some())
        {
            return true;
        }
        let expected = self.expected_worker_count(cfg);
        expected > 0 && self.workers.len() < expected
    }

    pub fn has_active_workers(&self) -> bool {
        !self.workers.is_empty()
    }

    /// Returns `(host_working_set_bytes, workers_working_set_bytes, active_worker_count)` on demand.
    /// Only queried when the Gallery UI is open; zero overhead while running in tray.
    pub fn active_ram_bytes(&self) -> (u64, u64, usize) {
        let host_ws = process_working_set_bytes(std::process::id()).unwrap_or(0);
        let mut workers_ws = 0u64;
        for w in self.workers.values() {
            if let Some(ws) = process_working_set_bytes(w.child.id()) {
                workers_ws = workers_ws.saturating_add(ws);
            }
        }
        (host_ws, workers_ws, self.workers.len())
    }

    pub fn has_unmuted_video_worker(&self, cfg: &AppConfig) -> bool {
        self.workers.values().any(|w| {
            w.kind == WallpaperKind::Video
                && cfg
                    .items
                    .iter()
                    .find(|i| i.id == w.item_id)
                    .map(|i| i.volume > 0)
                    .unwrap_or(false)
        })
    }

    pub fn worker_pids(&self) -> Vec<u32> {
        let mut pids: Vec<u32> = self.workers.values().map(|w| w.child.id()).collect();
        for r in &self.retiring {
            pids.push(r.worker.child.id());
        }
        pids
    }

    pub fn effective_paused_for_rect(&self, rect: (i32, i32, i32, i32)) -> bool {
        if self.global_paused {
            return true;
        }
        if !self.auto_paused {
            return false;
        }
        match self.auto_paused_monitor_rect {
            Some((px, py, pw, ph)) => {
                let (wx, wy, ww, wh) = rect;
                rect == (px, py, pw, ph)
                    || (wx <= px && wy <= py && wx + ww >= px + pw && wy + wh >= py + ph)
            }
            None => true,
        }
    }

    pub fn get_last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Reaps retired hotswap workers once the replacement worker signals Frame 1 readiness.
    pub fn reap_retiring(&mut self) {
        let mut idx = 0;
        while idx < self.retiring.len() {
            let ready = self.retiring[idx]
                .ready_event
                .as_ref()
                .map(|e| e.is_signaled())
                .unwrap_or(true);
            let timed_out = self.retiring[idx].started_at.elapsed() >= RETIRING_TIMEOUT;
            if ready || timed_out {
                let mut ret = self.retiring.swap_remove(idx);
                ret.worker.shutdown();
            } else {
                idx += 1;
            }
        }
    }

    /// Re-spawns all active workers (e.g. after Explorer restarts or late Win11 boot init).
    pub fn force_respawn_all(&mut self, cfg: &AppConfig) {
        self.stop_all_silent();
        if !self.app_stopped {
            self.sync_from_config(cfg);
        }
    }

    pub fn sync_from_config(&mut self, cfg: &AppConfig) {
        self.reap_retiring();
        self.refresh_monitors();
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;

        if self.app_stopped {
            self.stop_all_silent();
            return;
        }

        let desired = self.compute_desired_targets(cfg);

        let keys: Vec<String> = self.workers.keys().cloned().collect();
        let mut displaced: HashMap<String, WorkerProcess> = HashMap::new();
        for key in keys {
            let alive = self
                .workers
                .get_mut(&key)
                .map(|w| w.child.try_wait().ok().flatten().is_none())
                .unwrap_or(false);
            let keep = alive
                && match desired.get(&key) {
                    Some((rect, item)) => self
                        .workers
                        .get(&key)
                        .map(|w| w.item_id == item.id && w.rect == *rect)
                        .unwrap_or(false),
                    None => false,
                };
            if !keep {
                if let Some(mut old) = self.workers.remove(&key) {
                    if desired.contains_key(&key) && alive {
                        displaced.insert(key, old);
                    } else {
                        old.shutdown();
                    }
                }
            }
        }

        let smart_muted = self.smart_muted;
        let preferred_gpu = if cfg.settings.igpu_first {
            self.gpu_raw_name.clone()
        } else {
            None
        };

        for (key, ((x, y, w, h), item)) in desired {
            let paused = self.effective_paused_for_rect((x, y, w, h));
            let update_msg = WorkerControlMsg::Update {
                paused,
                speed: item.speed,
                volume: item.volume,
                smart_muted,
                fps_limit: cfg.settings.fps_limit,
                fit: item.fit.clone(),
                web_keyboard_input: cfg.settings.web_keyboard_input,
                shader_hue: item.shader_hue,
                shader_brightness: item.shader_brightness,
                shader_intensity: item.shader_intensity,
                video_brightness: item.video_brightness,
                video_contrast: item.video_contrast,
                video_saturation: item.video_saturation,
            };

            if let Some(worker) = self.workers.get_mut(&key) {
                worker.send_msg(&update_msg);
                worker.last_sent = update_msg;
            } else {
                let old_opt = displaced.remove(&key);
                let (event_name, ready_ev) = if old_opt.is_some() {
                    let seq = self.next_event_seq;
                    self.next_event_seq = self.next_event_seq.wrapping_add(1);
                    let name = format!("Local\\auvela-ready-{}-{}", std::process::id(), seq);
                    let ev = OwnedNamedEvent::create(&name);
                    (ev.as_ref().map(|_| name), ev)
                } else {
                    (None, None)
                };

                let launch_cfg = WorkerLaunchConfig {
                    x,
                    y,
                    width: w,
                    height: h,
                    kind: item.kind.clone(),
                    source_path: item.source_path.clone(),
                    igpu_first: cfg.settings.igpu_first,
                    preferred_gpu: preferred_gpu.clone(),
                    fps_limit: cfg.settings.fps_limit,
                    fit: item.fit.clone(),
                    speed: item.speed,
                    volume: item.volume,
                    paused,
                    smart_muted,
                    web_keyboard_input: cfg.settings.web_keyboard_input,
                    shader_hue: item.shader_hue,
                    shader_brightness: item.shader_brightness,
                    shader_intensity: item.shader_intensity,
                    video_brightness: item.video_brightness,
                    video_contrast: item.video_contrast,
                    video_saturation: item.video_saturation,
                    ready_event: event_name,
                };

                match self.spawn_worker_process(item.id.clone(), item.kind.clone(), (x, y, w, h), launch_cfg, update_msg) {
                    Ok(wp) => {
                        self.workers.insert(key, wp);
                        if let Some(old) = old_opt {
                            self.retiring.push(RetiringWorker {
                                worker: old,
                                ready_event: ready_ev,
                                started_at: Instant::now(),
                            });
                        }
                    }
                    Err(e) => {
                        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(format!("{} failed: {}", item.title, e));
                        if let Some(mut old) = old_opt {
                            old.shutdown();
                        }
                    }
                }
            }
        }

        for (_, mut leftover) in displaced {
            leftover.shutdown();
        }

        // Optional Windows 11 accent color auto-sync (runs once per wallpaper switch, 0% steady-state overhead).
        if cfg.settings.sync_windows_accent {
            let primary_item = self
                .monitors
                .first()
                .and_then(|m| cfg.assignments.get(&m.id))
                .and_then(|id| cfg.items.iter().find(|i| &i.id == id))
                .cloned();
            if let Some(item) = primary_item {
                if self.last_accent_item_id.as_deref() != Some(item.id.as_str()) {
                    self.last_accent_item_id = Some(item.id.clone());
                    let root = crate::config::project_root_dir();
                    std::thread::spawn(move || {
                        let _ = crate::accent::sync_accent_for_item(&item, &root);
                    });
                }
            }
        } else {
            self.last_accent_item_id = None;
        }

        // Optional lightweight Win32 GDI clock & date overlay (0 MB when disabled or stopped).
        if cfg.settings.clock_overlay.enabled && !self.app_stopped && !self.workers.is_empty() {
            if let Some(m) = self.monitors.first() {
                let rect = (m.x, m.y, m.width, m.height);
                if let Some(ref ctrl) = self.clock_overlay {
                    ctrl.update(
                        cfg.settings.clock_overlay.clone(),
                        rect,
                        cfg.settings.language.clone(),
                    );
                } else {
                    self.clock_overlay = Some(crate::clock_overlay::ClockOverlayController::start(
                        cfg.settings.clock_overlay.clone(),
                        rect,
                        cfg.settings.language.clone(),
                    ));
                }
            }
        } else {
            self.clock_overlay = None;
        }

        trim_process_memory();
    }

    pub fn apply_pause_state(
        &mut self,
        auto_paused: bool,
        app_stopped: bool,
        reason: Option<String>,
        paused_monitor_rect: Option<(i32, i32, i32, i32)>,
        cfg: &AppConfig,
    ) {
        let was_stopped = self.app_stopped;
        self.auto_paused = auto_paused;
        self.auto_paused_monitor_rect = if auto_paused { paused_monitor_rect } else { None };
        self.app_stopped = app_stopped;
        self.pause_reason = reason;

        if app_stopped {
            if !was_stopped {
                self.stop_all_silent();
                refresh_windows_desktop();
                trim_process_memory();
            }
            return;
        }

        if was_stopped && !app_stopped {
            self.sync_from_config(cfg);
            return;
        }

        self.broadcast_control_updates(cfg);
    }

    pub fn set_smart_muted(&mut self, muted: bool, cfg: &AppConfig) {
        if self.smart_muted != muted {
            self.smart_muted = muted;
            self.broadcast_control_updates(cfg);
        }
    }

    pub fn set_global_paused(&mut self, paused: bool, cfg: &AppConfig) {
        self.global_paused = paused;
        self.broadcast_control_updates(cfg);
    }

    fn broadcast_control_updates(&mut self, cfg: &AppConfig) {
        let smart_muted = self.smart_muted;
        let global_paused = self.global_paused;
        let auto_paused = self.auto_paused;
        let mon_rect = self.auto_paused_monitor_rect;
        for worker in self.workers.values_mut() {
            if let Some(item) = cfg.items.iter().find(|i| i.id == worker.item_id) {
                let paused = compute_effective_paused(global_paused, auto_paused, mon_rect, worker.rect);
                let msg = WorkerControlMsg::Update {
                    paused,
                    speed: item.speed,
                    volume: item.volume,
                    smart_muted,
                    fps_limit: cfg.settings.fps_limit,
                    fit: item.fit.clone(),
                    web_keyboard_input: cfg.settings.web_keyboard_input,
                    shader_hue: item.shader_hue,
                    shader_brightness: item.shader_brightness,
                    shader_intensity: item.shader_intensity,
                    video_brightness: item.video_brightness,
                    video_contrast: item.video_contrast,
                    video_saturation: item.video_saturation,
                };
                worker.send_msg(&msg);
                worker.last_sent = msg;
            }
        }
    }

    fn stop_all_silent(&mut self) {
        let keys: Vec<String> = self.workers.keys().cloned().collect();
        for k in keys {
            if let Some(mut w) = self.workers.remove(&k) {
                w.shutdown();
            }
        }
        for mut ret in self.retiring.drain(..) {
            ret.worker.shutdown();
        }
        self.clock_overlay = None;
    }

    pub fn stop_all(&mut self) {
        self.stop_all_silent();
        refresh_windows_desktop();
        trim_process_memory();
    }

    fn spawn_worker_process(
        &self,
        item_id: String,
        kind: WallpaperKind,
        rect: (i32, i32, i32, i32),
        launch_cfg: WorkerLaunchConfig,
        initial_msg: WorkerControlMsg,
    ) -> Result<WorkerProcess, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Command::new(exe)
            .arg("--worker")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed spawning worker: {}", e))?;

        if let Some(ref job) = self.job {
            job.assign(&child);
        }

        let mut stdin = child.stdin.take();
        if let Some(ref mut s) = stdin {
            let payload = serde_json::to_string(&launch_cfg).map_err(|e| e.to_string())?;
            writeln!(s, "{}", payload).map_err(|e| e.to_string())?;
            let _ = s.flush();
        }

        Ok(WorkerProcess {
            item_id,
            kind,
            rect,
            child,
            stdin,
            last_sent: initial_msg,
        })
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

fn compute_effective_paused(
    global_paused: bool,
    auto_paused: bool,
    paused_monitor_rect: Option<(i32, i32, i32, i32)>,
    worker_rect: (i32, i32, i32, i32),
) -> bool {
    if global_paused {
        return true;
    }
    if !auto_paused {
        return false;
    }
    match paused_monitor_rect {
        Some((px, py, pw, ph)) => {
            let (wx, wy, ww, wh) = worker_rect;
            worker_rect == (px, py, pw, ph)
                || (wx <= px && wy <= py && wx + ww >= px + pw && wy + wh >= py + ph)
        }
        None => true,
    }
}

fn monitor_layouts_differ(a: &[MonitorInfo], b: &[MonitorInfo]) -> bool {
    if a.len() != b.len() {
        return true;
    }
    a.iter().zip(b.iter()).any(|(x, y)| {
        x.id != y.id
            || x.x != y.x
            || x.y != y.y
            || x.width != y.width
            || x.height != y.height
            || x.is_primary != y.is_primary
    })
}

/// Queries current Working Set RAM (bytes) of a process using read-only limited query rights.
pub fn process_working_set_bytes(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Queries read-only `PROCESS_MEMORY_COUNTERS` for either the current process pseudo-handle
    // or a freshly opened `PROCESS_QUERY_LIMITED_INFORMATION` handle that is closed before returning.
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if pid == std::process::id() {
            let ok = K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pmc,
                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
            .as_bool();
            return ok.then_some(pmc.WorkingSetSize as u64);
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let ok = K32GetProcessMemoryInfo(
            handle,
            &mut pmc,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .as_bool();
        let _ = CloseHandle(handle);
        ok.then_some(pmc.WorkingSetSize as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::{compute_effective_paused, monitor_layouts_differ, process_working_set_bytes};
    use crate::desktop::MonitorInfo;

    fn mon(id: &str, x: i32, w: i32, h: i32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: id.into(),
            device_name: id.into(),
            label: id.into(),
            x,
            y: 0,
            width: w,
            height: h,
            is_primary: primary,
        }
    }

    #[test]
    fn monitor_layout_diff_detects_resolution_and_count_changes() {
        let one = vec![mon("mon-1", 0, 1920, 1080, true)];
        let one_same = vec![mon("mon-1", 0, 1920, 1080, true)];
        let one_scaled = vec![mon("mon-1", 0, 2560, 1440, true)];
        let two = vec![
            mon("mon-1", 0, 1920, 1080, true),
            mon("mon-2", 1920, 1440, 900, false),
        ];
        assert!(!monitor_layouts_differ(&one, &one_same));
        assert!(monitor_layouts_differ(&one, &one_scaled));
        assert!(monitor_layouts_differ(&one, &two));
    }

    #[test]
    fn per_monitor_auto_pause_only_pauses_occluded_screen() {
        let mon1 = (0, 0, 1920, 1080);
        let mon2 = (1920, 0, 1440, 900);
        let span = (0, 0, 3360, 1080);

        // Per-monitor occlusion on mon1 pauses mon1 and span, leaves mon2 playing
        assert!(compute_effective_paused(false, true, Some(mon1), mon1));
        assert!(!compute_effective_paused(false, true, Some(mon1), mon2));
        assert!(compute_effective_paused(false, true, Some(mon1), span));

        // Global auto-pause (e.g. battery/lock or per-monitor disabled) pauses all screens
        assert!(compute_effective_paused(false, true, None, mon1));
        assert!(compute_effective_paused(false, true, None, mon2));

        // Manual global pause overrides everything
        assert!(compute_effective_paused(true, false, None, mon2));
        assert!(!compute_effective_paused(false, false, Some(mon1), mon1));
    }

    #[test]
    fn process_working_set_reports_nonzero_ram_for_current_process() {
        let ws = process_working_set_bytes(std::process::id()).expect("current process ws");
        assert!(ws > 64 * 1024, "working set should be > 64 KiB, got {}", ws);
        assert!(process_working_set_bytes(0).is_none());
    }
}

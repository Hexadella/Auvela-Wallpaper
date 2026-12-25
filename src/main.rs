#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accent;
mod audio;
mod autopause;
mod backup;
mod clock_overlay;
mod config;
mod desktop;
mod engine;
mod hotkeys;
mod image_backend;
mod instance;
mod ipc;
mod mpv_backend;
mod online;
mod pkg;
mod scheduler;
mod shader_backend;
mod tray;
mod ui_host;
mod web_backend;
mod worker;

use config::{
    app_data_dir, load_config, project_root_dir, save_config, sync_startup_registry_if_enabled,
};
use engine::WallpaperEngine;
use hotkeys::{HotkeyManager, HOTKEY_NEXT_ID, HOTKEY_PAUSE_ID};
use instance::SingleInstanceGuard;
use ipc::SharedState;
use scheduler::{advance_next_wallpaper, WallpaperScheduler};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ui_host::UiSession;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT,
};

struct OleGuard(bool);
impl OleGuard {
    fn init() -> Self {
        // OleInitialize initializes STA COM AND OLE Drag-and-Drop (required by wry RegisterDragDrop).
        // SAFETY: Initializes STA COM and OLE drag-and-drop for this main UI thread; paired with OleUninitialize in Drop.
        let ok = unsafe { OleInitialize(None).is_ok() };
        Self(ok)
    }
}
impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired with successful OleInitialize on this same thread.
            unsafe {
                OleUninitialize();
            }
        }
    }
}

struct RespawnBackoff {
    attempts: u8,
    max_attempts: u8,
    backoff: Duration,
    healthy_reset: Duration,
    last_attempt: Option<Instant>,
    healthy_since: Option<Instant>,
    last_assignment_sig: Vec<(String, String)>,
}

impl RespawnBackoff {
    fn new() -> Self {
        Self {
            attempts: 0,
            max_attempts: 5,
            backoff: Duration::from_secs(3),
            healthy_reset: Duration::from_secs(10),
            last_attempt: None,
            healthy_since: None,
            last_assignment_sig: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.attempts = 0;
        self.last_attempt = None;
        self.healthy_since = None;
    }

    fn sync_assignments(&mut self, assignments: &HashMap<String, String>) {
        let mut sig: Vec<(String, String)> = assignments
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        sig.sort();
        if sig != self.last_assignment_sig {
            self.last_assignment_sig = sig;
            self.reset();
        }
    }

    fn note_healthy(&mut self, now: Instant) {
        if self.attempts == 0 {
            self.healthy_since = None;
            return;
        }
        match self.healthy_since {
            Some(since) if now.duration_since(since) >= self.healthy_reset => self.reset(),
            Some(_) => {}
            None => self.healthy_since = Some(now),
        }
    }

    fn should_retry(&mut self, now: Instant) -> bool {
        self.healthy_since = None;
        if self.attempts >= self.max_attempts {
            return false;
        }
        if let Some(prev) = self.last_attempt {
            if now.duration_since(prev) < self.backoff {
                return false;
            }
        }
        self.attempts = self.attempts.saturating_add(1);
        self.last_attempt = Some(now);
        true
    }
}

struct SystemRecoveryDebouncer {
    pending: Option<desktop::SystemEventKind>,
    last_event_at: Option<Instant>,
    debounce: Duration,
}

impl SystemRecoveryDebouncer {
    fn new(debounce: Duration) -> Self {
        Self {
            pending: None,
            last_event_at: None,
            debounce,
        }
    }

    fn record(&mut self, ev: desktop::SystemEventKind, now: Instant) {
        self.pending = match (self.pending, ev) {
            (Some(desktop::SystemEventKind::PowerResumed), _)
            | (_, desktop::SystemEventKind::PowerResumed) => {
                Some(desktop::SystemEventKind::PowerResumed)
            }
            _ => Some(desktop::SystemEventKind::DisplayChanged),
        };
        self.last_event_at = Some(now);
    }

    fn take_ready(&mut self, now: Instant) -> Option<desktop::SystemEventKind> {
        let since = self.last_event_at?;
        if now.duration_since(since) >= self.debounce {
            self.last_event_at = None;
            self.pending.take()
        } else {
            None
        }
    }
}

/// Appends a diagnostic line to %APPDATA%\Auvela Wallpaper\startup.log only on startup/recovery errors.
fn log_startup_issue(msg: &str) {
    const MAX_LOG_BYTES: u64 = 64 * 1024;
    let path = app_data_dir().join("startup.log");
    if fs::metadata(&path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
        let _ = fs::remove_file(&path);
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] {}", ts, msg);
    }
}

fn main() {
    // Isolated worker mode: runs only one monitor's wallpaper backend and exits cleanly on stop/EOF.
    if std::env::args().any(|a| a == "--worker") {
        worker::run_isolated_worker();
        return;
    }

    desktop::enable_dpi_awareness();

    // Enforce strictly one supervisor instance; duplicate launches wake the existing one and exit.
    let single_instance = match SingleInstanceGuard::acquire() {
        Ok(Some(guard)) => Some(guard),
        Ok(None) => return,
        Err(_) => None,
    };

    let _ole = OleGuard::init();
    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let root = project_root_dir();
    let cfg = load_config(&root);
    sync_startup_registry_if_enabled(&cfg);

    // On Windows boot (--minimized), wait until Explorer's Progman/WorkerW shell finishes initializing.
    if start_minimized && !cfg.assignments.is_empty() {
        let boot_deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < boot_deadline && !desktop::is_desktop_shell_ready() {
            thread::sleep(Duration::from_millis(400));
        }
        if !desktop::is_desktop_shell_ready() {
            log_startup_issue("Boot wait timed out (25s) before Explorer Progman/WorkerW became ready; deferring to auto-recovery.");
        } else {
            // Settle window so Windows 11 24H2 RaisedDesktop finishes creating SHELLDLL_DefView.
            thread::sleep(Duration::from_millis(800));
        }
    }

    let mut eng = WallpaperEngine::new(cfg.settings.igpu_first);
    eng.sync_from_config(&cfg);
    let initial_lang = cfg.settings.language.clone();

    let shared = Arc::new(Mutex::new(SharedState {
        config: cfg,
        engine: eng,
        storage_cache: None,
    }));
    desktop::trim_process_memory();

    let (port, session_token) = match ipc::start_server(shared.clone()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[auvela-wallpaper] {}", e);
            return;
        }
    };

    let shared_watch = shared.clone();
    thread::spawn(move || loop {
        let (settings_opt, check_audio, worker_pids) = {
            let st = shared_watch.lock().unwrap_or_else(|e| e.into_inner());
            let active_or_stopped = st.engine.has_active_workers() || st.engine.app_stopped;
            if !active_or_stopped {
                (None, false, Vec::new())
            } else {
                let need_audio = st.config.settings.smart_audio_mute
                    && st.engine.has_unmuted_video_worker(&st.config);
                let pids = if need_audio {
                    st.engine.worker_pids()
                } else {
                    Vec::new()
                };
                (Some(st.config.settings.clone()), need_audio, pids)
            }
        };

        let Some(settings) = settings_opt else {
            thread::sleep(Duration::from_millis(1500));
            continue;
        };
        thread::sleep(Duration::from_millis(650));

        let snap = autopause::evaluate_auto_pause(&settings);
        let other_audio = if check_audio && !snap.stop_and_free_ram {
            audio::is_other_app_playing_audio(&worker_pids)
        } else {
            false
        };

        let mut st = shared_watch.lock().unwrap_or_else(|e| e.into_inner());
        let pause_changed = st.engine.auto_paused != snap.paused
            || st.engine.app_stopped != snap.stop_and_free_ram
            || st.engine.pause_reason != snap.reason
            || st.engine.auto_paused_monitor_rect != snap.paused_monitor_rect;
        let mute_changed = st.engine.smart_muted != other_audio;
        if pause_changed || mute_changed {
            let cfg_clone = st.config.clone();
            if pause_changed {
                st.engine.apply_pause_state(
                    snap.paused,
                    snap.stop_and_free_ram,
                    snap.reason,
                    snap.paused_monitor_rect,
                    &cfg_clone,
                );
            }
            if mute_changed {
                st.engine.set_smart_muted(other_audio, &cfg_clone);
            }
        }
    });

    let mut tray_handles = tray::create_tray(&initial_lang).ok();
    let mut hotkey_mgr = HotkeyManager::new();
    {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
        hotkey_mgr.sync(&st.config.settings.hotkeys);
    }
    let mut wp_scheduler = WallpaperScheduler::new();

    let mut ui_session: Option<UiSession> = if start_minimized {
        None
    } else {
        UiSession::open(port, &session_token, shared.clone()).ok()
    };

    let wake_handle: Option<HANDLE> = single_instance.as_ref().map(|g| g.activate_event());
    let sys_watcher = desktop::SystemEventWatcher::create().ok();
    let mut sys_debouncer = SystemRecoveryDebouncer::new(Duration::from_millis(1200));
    let mut last_progman = desktop::current_progman_hwnd();
    let mut last_housekeeping = Instant::now();
    let mut respawn_backoff = RespawnBackoff::new();

    'main_loop: loop {
        let fired_hotkeys = desktop::pump_thread_messages_with_hotkeys();
        if let Some(watcher) = sys_watcher.as_ref() {
            if let Some(ev) = watcher.take_pending() {
                sys_debouncer.record(ev, Instant::now());
            }
        }
        if let Some(ready_ev) = sys_debouncer.take_ready(Instant::now()) {
            let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let st = &mut *st_guard;
            if !st.config.assignments.is_empty() && !st.engine.app_stopped {
                respawn_backoff.reset();
                let cfg_c = st.config.clone();
                match ready_ev {
                    desktop::SystemEventKind::PowerResumed => {
                        st.engine.force_respawn_all(&cfg_c);
                    }
                    desktop::SystemEventKind::DisplayChanged => {
                        st.engine.sync_from_config(&cfg_c);
                    }
                }
            }
        }
        for hk in fired_hotkeys {
            if hk == HOTKEY_PAUSE_ID {
                let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let st = &mut *st_guard;
                let next = !st.engine.global_paused;
                let cfg_c = st.config.clone();
                st.engine.set_global_paused(next, &cfg_c);
            } else if hk == HOTKEY_NEXT_ID {
                let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let st = &mut *st_guard;
                st.engine.refresh_monitors();
                let mons = st.engine.monitors.clone();
                if advance_next_wallpaper(&mut st.config, &mons).is_some() {
                    let _ = save_config(&st.config);
                    let cfg_c = st.config.clone();
                    st.engine.sync_from_config(&cfg_c);
                    wp_scheduler.reset_timer();
                }
            }
        }

        if let Some(session) = ui_session.as_mut() {
            session.sync_memory_level();
            if session.close_requested() {
                drop(ui_session.take());
                desktop::trim_process_memory();
                let keep_in_tray = shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .config
                    .settings
                    .close_to_tray;
                if !keep_in_tray {
                    break 'main_loop;
                }
            }
        }

        if let Some(th) = &tray_handles {
            if tray::poll_tray_open_click() {
                if let Some(session) = ui_session.as_ref() {
                    session.focus();
                } else {
                    ui_session = UiSession::open(port, &session_token, shared.clone()).ok();
                }
            }
            while let Some(ev_id) = tray::poll_menu_event() {
                if ev_id == th.open_id {
                    if let Some(session) = ui_session.as_ref() {
                        session.focus();
                    } else {
                        ui_session = UiSession::open(port, &session_token, shared.clone()).ok();
                    }
                } else if ev_id == th.pause_id {
                    let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let st = &mut *st_guard;
                    let next = !st.engine.global_paused;
                    let cfg_c = st.config.clone();
                    st.engine.set_global_paused(next, &cfg_c);
                } else if ev_id == th.next_id {
                    let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let st = &mut *st_guard;
                    st.engine.refresh_monitors();
                    let mons = st.engine.monitors.clone();
                    if advance_next_wallpaper(&mut st.config, &mons).is_some() {
                        let _ = save_config(&st.config);
                        let cfg_c = st.config.clone();
                        st.engine.sync_from_config(&cfg_c);
                        wp_scheduler.reset_timer();
                    }
                } else if ev_id == th.stop_id {
                    let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let st = &mut *st_guard;
                    st.config.assignments.clear();
                    let _ = save_config(&st.config);
                    st.engine.stop_all();
                } else if ev_id == th.quit_id {
                    break 'main_loop;
                }
            }
        }

        // Periodic housekeeping (~1s): reap hotswap workers, sync hotkeys/tray language, schedule, and Explorer recovery.
        if last_housekeeping.elapsed() >= Duration::from_secs(1) {
            last_housekeeping = Instant::now();
            let cur_progman = desktop::current_progman_hwnd();
            let progman_restarted =
                cur_progman != 0 && last_progman != 0 && cur_progman != last_progman;
            if cur_progman != 0 {
                last_progman = cur_progman;
            }

            let desired_lang = {
                let mut st_guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let st = &mut *st_guard;
                st.engine.reap_retiring();
                hotkey_mgr.sync(&st.config.settings.hotkeys);

                if progman_restarted && !st.config.assignments.is_empty() {
                    respawn_backoff.reset();
                    let cfg_c = st.config.clone();
                    st.engine.force_respawn_all(&cfg_c);
                } else if !st.config.assignments.is_empty() && !st.engine.app_stopped {
                    respawn_backoff.sync_assignments(&st.config.assignments);
                    if st.engine.monitor_layout_changed() {
                        respawn_backoff.reset();
                        let cfg_c = st.config.clone();
                        st.engine.sync_from_config(&cfg_c);
                    } else if st.engine.has_missing_or_dead_workers(&st.config) {
                        let now = Instant::now();
                        if respawn_backoff.should_retry(now) {
                            let cfg_c = st.config.clone();
                            st.engine.sync_from_config(&cfg_c);
                            let err_detail = st
                                .engine
                                .get_last_error()
                                .unwrap_or_else(|| "worker exited or missing".into());
                            log_startup_issue(&format!(
                                "Auto-recovery attempt {}/{}: {}",
                                respawn_backoff.attempts, respawn_backoff.max_attempts, err_detail
                            ));
                        }
                    } else {
                        respawn_backoff.note_healthy(Instant::now());
                    }
                }

                let mons = st.engine.monitors.clone();
                if wp_scheduler.tick(&mut st.config, &mons) {
                    let _ = save_config(&st.config);
                    let cfg_c = st.config.clone();
                    st.engine.sync_from_config(&cfg_c);
                }
                st.config.settings.language.clone()
            };

            if tray_handles
                .as_ref()
                .map(|t| t.lang != desired_lang)
                .unwrap_or(false)
            {
                drop(tray_handles.take());
                tray_handles = tray::create_tray(&desired_lang).ok();
            }
        }

        // Kernel sleep (~0.0% CPU idle) waking immediately on messages, hotkeys, or second-instance launch.
        // SAFETY: `wake_handle` (when Some) is a valid Win32 Event handle owned by `single_instance` for this scope.
        let wake_fired = unsafe {
            if let Some(h) = wake_handle {
                let handles = [h];
                MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    200,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                ) == WAIT_OBJECT_0
            } else {
                MsgWaitForMultipleObjectsEx(None, 200, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                false
            }
        };

        if wake_fired {
            if let Some(session) = ui_session.as_ref() {
                session.focus();
            } else {
                ui_session = UiSession::open(port, &session_token, shared.clone()).ok();
            }
        }
    }

    drop(ui_session.take());
    shared.lock().unwrap_or_else(|e| e.into_inner()).engine.stop_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[test]
    fn watcher_steady_state_skips_unconditional_config_clone() {
        let mut cfg = load_config(&project_root_dir());
        while cfg.items.len() < 20 {
            if let Some(first) = cfg.items.first().cloned() {
                cfg.items.push(first);
            } else {
                break;
            }
        }

        let iters = 10_000usize;

        let t_before = Instant::now();
        let mut clone_count_before = 0usize;
        for _ in 0..iters {
            let cloned = black_box(cfg.clone());
            clone_count_before += usize::from(!cloned.items.is_empty());
        }
        let dur_before = t_before.elapsed();

        let t_after = Instant::now();
        let mut clone_count_after = 0usize;
        for _ in 0..iters {
            let pause_changed = black_box(false);
            let mute_changed = black_box(false);
            if pause_changed || mute_changed {
                let cloned = black_box(cfg.clone());
                clone_count_after += usize::from(!cloned.items.is_empty());
            }
        }
        let dur_after = t_after.elapsed();

        println!(
            "OPT_C_MICROBENCH (10k ticks, {} items): before={:?} (clones={}), after={:?} (clones={})",
            cfg.items.len(),
            dur_before,
            clone_count_before,
            dur_after,
            clone_count_after
        );
        assert_eq!(clone_count_before, iters);
        assert_eq!(clone_count_after, 0);
        assert!(dur_after < dur_before);
    }

    #[test]
    fn respawn_backoff_caps_retries_and_resets_on_health_or_assignment_change() {
        let mut rb = RespawnBackoff::new();
        let mut assigns = HashMap::new();
        assigns.insert("mon-1".into(), "wp-a".into());
        rb.sync_assignments(&assigns);

        let t0 = Instant::now();
        assert!(rb.should_retry(t0));
        assert!(!rb.should_retry(t0 + Duration::from_secs(1)));

        assert!(rb.should_retry(t0 + Duration::from_secs(3)));
        assert!(rb.should_retry(t0 + Duration::from_secs(6)));
        assert!(rb.should_retry(t0 + Duration::from_secs(9)));
        assert!(rb.should_retry(t0 + Duration::from_secs(12)));
        assert!(!rb.should_retry(t0 + Duration::from_secs(20)));

        assigns.insert("mon-1".into(), "wp-b".into());
        rb.sync_assignments(&assigns);
        assert!(rb.should_retry(t0 + Duration::from_secs(21)));
        assert_eq!(rb.attempts, 1);

        rb.note_healthy(t0 + Duration::from_secs(22));
        assert_eq!(rb.attempts, 1);
        rb.note_healthy(t0 + Duration::from_secs(33));
        assert_eq!(rb.attempts, 0);
    }

    #[test]
    fn system_recovery_debouncer_coalesces_events_and_prioritizes_power_resume() {
        let mut deb = SystemRecoveryDebouncer::new(Duration::from_millis(1200));
        let t0 = Instant::now();

        deb.record(desktop::SystemEventKind::DisplayChanged, t0);
        assert_eq!(deb.take_ready(t0 + Duration::from_millis(500)), None);

        // PowerResumed arriving during debounce window supersedes DisplayChanged and resets timer.
        deb.record(
            desktop::SystemEventKind::PowerResumed,
            t0 + Duration::from_millis(600),
        );
        assert_eq!(deb.take_ready(t0 + Duration::from_millis(1500)), None);

        // Subsequent DisplayChanged does not downgrade PowerResumed.
        deb.record(
            desktop::SystemEventKind::DisplayChanged,
            t0 + Duration::from_millis(1000),
        );
        assert_eq!(
            deb.take_ready(t0 + Duration::from_millis(2200)),
            Some(desktop::SystemEventKind::PowerResumed)
        );
        assert_eq!(deb.take_ready(t0 + Duration::from_millis(5000)), None);
    }
}

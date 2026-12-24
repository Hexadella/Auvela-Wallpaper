#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod autopause;
mod config;
mod desktop;
mod engine;
mod hotkeys;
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

use config::{load_config, project_root_dir, save_config, sync_startup_registry_if_enabled};
use engine::WallpaperEngine;
use hotkeys::{HotkeyManager, HOTKEY_NEXT_ID, HOTKEY_PAUSE_ID};
use instance::SingleInstanceGuard;
use ipc::SharedState;
use scheduler::{advance_next_wallpaper, WallpaperScheduler};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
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
        let boot_deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < boot_deadline && !desktop::is_desktop_shell_ready() {
            thread::sleep(Duration::from_millis(400));
        }
        // Small settle window so Windows 11 24H2 RaisedDesktop finishes creating SHELLDLL_DefView.
        thread::sleep(Duration::from_millis(600));
    }

    let mut eng = WallpaperEngine::new(cfg.settings.igpu_first);
    eng.sync_from_config(&cfg);
    let initial_lang = cfg.settings.language.clone();

    let shared = Arc::new(Mutex::new(SharedState {
        config: cfg,
        engine: eng,
    }));
    desktop::trim_process_memory();

    let port = match ipc::start_server(shared.clone()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[rust-wpp] {}", e);
            return;
        }
    };

    let shared_watch = shared.clone();
    thread::spawn(move || loop {
        let (should_monitor, settings, check_audio, worker_pids) = {
            let st = shared_watch.lock().unwrap_or_else(|e| e.into_inner());
            let active_or_stopped = st.engine.has_active_workers() || st.engine.app_stopped;
            let need_audio = st.config.settings.smart_audio_mute
                && st.engine.has_unmuted_video_worker(&st.config);
            let pids = if need_audio {
                st.engine.worker_pids()
            } else {
                Vec::new()
            };
            (active_or_stopped, st.config.settings.clone(), need_audio, pids)
        };

        if !should_monitor {
            thread::sleep(Duration::from_millis(1500));
            continue;
        }
        thread::sleep(Duration::from_millis(650));

        let snap = autopause::evaluate_auto_pause(&settings);
        let other_audio = if check_audio && !snap.stop_and_free_ram {
            audio::is_other_app_playing_audio(&worker_pids)
        } else {
            false
        };

        let mut st = shared_watch.lock().unwrap_or_else(|e| e.into_inner());
        let cfg_clone = st.config.clone();
        if st.engine.auto_paused != snap.paused
            || st.engine.app_stopped != snap.stop_and_free_ram
            || st.engine.pause_reason != snap.reason
        {
            st.engine.apply_pause_state(
                snap.paused,
                snap.stop_and_free_ram,
                snap.reason,
                &cfg_clone,
            );
        }
        if st.engine.smart_muted != other_audio {
            st.engine.set_smart_muted(other_audio, &cfg_clone);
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
        UiSession::open(port, shared.clone()).ok()
    };

    let wake_handle: Option<HANDLE> = single_instance.as_ref().map(|g| g.activate_event());
    let mut last_progman = desktop::current_progman_hwnd();
    let mut last_housekeeping = Instant::now();

    'main_loop: loop {
        let fired_hotkeys = desktop::pump_thread_messages_with_hotkeys();
        for hk in fired_hotkeys {
            if hk == HOTKEY_PAUSE_ID {
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                let next = !st.engine.global_paused;
                let cfg_c = st.config.clone();
                st.engine.set_global_paused(next, &cfg_c);
            } else if hk == HOTKEY_NEXT_ID {
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
                    ui_session = UiSession::open(port, shared.clone()).ok();
                }
            }
            while let Some(ev_id) = tray::poll_menu_event() {
                if ev_id == th.open_id {
                    if let Some(session) = ui_session.as_ref() {
                        session.focus();
                    } else {
                        ui_session = UiSession::open(port, shared.clone()).ok();
                    }
                } else if ev_id == th.pause_id {
                    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let next = !st.engine.global_paused;
                    let cfg_c = st.config.clone();
                    st.engine.set_global_paused(next, &cfg_c);
                } else if ev_id == th.next_id {
                    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                    st.engine.refresh_monitors();
                    let mons = st.engine.monitors.clone();
                    if advance_next_wallpaper(&mut st.config, &mons).is_some() {
                        let _ = save_config(&st.config);
                        let cfg_c = st.config.clone();
                        st.engine.sync_from_config(&cfg_c);
                        wp_scheduler.reset_timer();
                    }
                } else if ev_id == th.stop_id {
                    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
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
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                st.engine.reap_retiring();
                hotkey_mgr.sync(&st.config.settings.hotkeys);

                if progman_restarted && !st.config.assignments.is_empty() {
                    let cfg_c = st.config.clone();
                    st.engine.force_respawn_all(&cfg_c);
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
                ui_session = UiSession::open(port, shared.clone()).ok();
            }
        }
    }

    drop(ui_session.take());
    shared.lock().unwrap_or_else(|e| e.into_inner()).engine.stop_all();
}

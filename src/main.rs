#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autopause;
mod config;
mod desktop;
mod engine;
mod instance;
mod ipc;
mod mpv_backend;
mod shader_backend;
mod tray;
mod ui_host;
mod web_backend;

use config::{load_config, project_root_dir, save_config};
use engine::WallpaperEngine;
use instance::SingleInstanceGuard;
use ipc::SharedState;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use ui_host::UiSession;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT,
};

struct ComGuard(bool);
impl ComGuard {
    fn init_sta() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        Self(ok)
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn main() {
    desktop::enable_dpi_awareness();

    // Enforce strictly one rust-wpp.exe instance; duplicate launches wake the existing one and exit.
    let single_instance = match SingleInstanceGuard::acquire() {
        Ok(Some(guard)) => Some(guard),
        Ok(None) => return,
        Err(_) => None,
    };

    let _com = ComGuard::init_sta();
    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let root = project_root_dir();
    let cfg = load_config(&root);
    let mut eng = WallpaperEngine::new(cfg.settings.igpu_first);
    eng.sync_from_config(&cfg);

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
        let (has_workers, settings) = {
            let st = shared_watch.lock().unwrap();
            (st.engine.has_active_workers(), st.config.settings.clone())
        };
        if !has_workers {
            thread::sleep(Duration::from_millis(1500));
            continue;
        }
        thread::sleep(Duration::from_millis(650));
        let snap = autopause::evaluate_auto_pause(&settings);
        let mut st = shared_watch.lock().unwrap();
        if st.engine.auto_paused != snap.paused || st.engine.pause_reason != snap.reason {
            st.engine.apply_pause_state(snap.paused, snap.reason);
        }
    });

    let tray_handles = tray::create_tray().ok();
    let mut ui_session: Option<UiSession> = if start_minimized {
        None
    } else {
        UiSession::open(port).ok()
    };

    let wake_handle: Option<HANDLE> = single_instance.as_ref().map(|g| g.activate_event());

    'main_loop: loop {
        desktop::pump_thread_messages();

        if let Some(session) = ui_session.as_mut() {
            session.sync_memory_level();
            if session.close_requested() {
                // Dropping UiSession destroys WebView2 completely (~0 MB UI RAM).
                drop(ui_session.take());
                desktop::trim_process_memory();
                let keep_in_tray = shared.lock().unwrap().config.settings.close_to_tray;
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
                    ui_session = UiSession::open(port).ok();
                }
            }
            while let Some(ev_id) = tray::poll_menu_event() {
                if ev_id == th.open_id {
                    if let Some(session) = ui_session.as_ref() {
                        session.focus();
                    } else {
                        ui_session = UiSession::open(port).ok();
                    }
                } else if ev_id == th.pause_id {
                    let mut st = shared.lock().unwrap();
                    let next = !st.engine.global_paused;
                    st.engine.set_global_paused(next);
                } else if ev_id == th.stop_id {
                    let mut st = shared.lock().unwrap();
                    st.config.assignments.clear();
                    let _ = save_config(&st.config);
                    st.engine.stop_all();
                } else if ev_id == th.quit_id {
                    break 'main_loop;
                }
            }
        }

        // Kernel sleep (~0.0% CPU idle) waking immediately on window messages or second-instance launch.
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
                ui_session = UiSession::open(port).ok();
            }
        }
    }

    drop(ui_session.take());
    shared.lock().unwrap().engine.stop_all();
}

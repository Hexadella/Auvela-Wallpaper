use crate::config::Settings;
use std::mem::size_of;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed,
};

#[derive(Debug, Clone, Default)]
pub struct PauseSnapshot {
    pub paused: bool,
    pub reason: Option<String>,
}

pub fn evaluate_auto_pause(settings: &Settings) -> PauseSnapshot {
    if settings.pause_locked && is_workstation_locked() {
        return PauseSnapshot {
            paused: true,
            reason: Some("Layar terkunci".into()),
        };
    }

    if settings.pause_battery && is_on_battery() {
        return PauseSnapshot {
            paused: true,
            reason: Some("Mode baterai".into()),
        };
    }

    if settings.pause_fullscreen || settings.pause_maximized {
        if let Some(reason) = check_foreground_occlusion(settings.pause_fullscreen, settings.pause_maximized) {
            return PauseSnapshot {
                paused: true,
                reason: Some(reason),
            };
        }
    }

    PauseSnapshot::default()
}

fn is_on_battery() -> bool {
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_ok() {
            return status.ACLineStatus == 0;
        }
    }
    false
}

fn is_workstation_locked() -> bool {
    unsafe {
        // OpenInputDesktop fails while the Winlogon lock screen or UAC secure desktop is active.
        match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(0x0001)) {
            Ok(hdesk) => {
                let _ = CloseDesktop(hdesk);
                false
            }
            Err(_) => true,
        }
    }
}

fn check_foreground_occlusion(check_fullscreen: bool, check_maximized: bool) -> Option<String> {
    unsafe {
        let fg: HWND = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return None;
        }

        // Ignore our own UI windows so previewing in Rust-WPP does not pause wallpapers.
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }

        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(fg, &mut class_buf) as usize;
        let class_name = String::from_utf16_lossy(&class_buf[..len]);
        if matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
        ) {
            return None;
        }

        let mut win_rect = RECT::default();
        if GetWindowRect(fg, &mut win_rect).is_err() {
            return None;
        }

        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mon_info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mon_info).as_bool() {
            return None;
        }

        let mr = mon_info.rcMonitor;
        let covers_screen = win_rect.left <= mr.left
            && win_rect.top <= mr.top
            && win_rect.right >= mr.right
            && win_rect.bottom >= mr.bottom;

        if check_fullscreen && covers_screen {
            return Some("Aplikasi fullscreen aktif".into());
        }

        if check_maximized && IsZoomed(fg).as_bool() {
            return Some("Jendela maximized aktif".into());
        }
    }
    None
}

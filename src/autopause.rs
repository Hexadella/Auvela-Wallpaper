use crate::config::{AppRuleAction, Settings};
use std::mem::size_of;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PauseSnapshot {
    pub paused: bool,
    pub stop_and_free_ram: bool,
    pub reason: Option<String>,
    /// When `pause_per_monitor` is enabled, identifies the exact occluded monitor rect `(x, y, w, h)`.
    pub paused_monitor_rect: Option<(i32, i32, i32, i32)>,
}

pub fn evaluate_auto_pause(settings: &Settings) -> PauseSnapshot {
    if settings.pause_locked && is_workstation_locked() {
        return PauseSnapshot {
            paused: true,
            stop_and_free_ram: false,
            reason: Some("Screen locked".into()),
            paused_monitor_rect: None,
        };
    }

    if settings.pause_battery && is_on_battery() {
        return PauseSnapshot {
            paused: true,
            stop_and_free_ram: false,
            reason: Some("On battery".into()),
            paused_monitor_rect: None,
        };
    }

    // Evaluate Per-App Rules first so Stop / Pause / Keep take precedence over generic occlusion rules.
    if !settings.app_rules.is_empty() {
        if let Some(exe) = foreground_exe_name() {
            let exe_lower = exe.to_ascii_lowercase();
            let exe_stem = exe_lower.strip_suffix(".exe").unwrap_or(&exe_lower);
            for rule in &settings.app_rules {
                let target = rule.exe_name.trim().to_ascii_lowercase();
                if target.is_empty() {
                    continue;
                }
                let target_stem = target.strip_suffix(".exe").unwrap_or(&target);
                if exe_lower == target || exe_stem == target_stem {
                    return match rule.action {
                        AppRuleAction::Stop => PauseSnapshot {
                            paused: true,
                            stop_and_free_ram: true,
                            reason: Some(format!("Stopped for {}", exe)),
                            paused_monitor_rect: None,
                        },
                        AppRuleAction::Pause => PauseSnapshot {
                            paused: true,
                            stop_and_free_ram: false,
                            reason: Some(format!("Paused for {}", exe)),
                            paused_monitor_rect: None,
                        },
                        AppRuleAction::Keep => PauseSnapshot::default(),
                    };
                }
            }
        }
    }

    if settings.pause_fullscreen || settings.pause_maximized {
        if let Some((reason, mon_rect)) =
            check_foreground_occlusion(settings.pause_fullscreen, settings.pause_maximized)
        {
            return PauseSnapshot {
                paused: true,
                stop_and_free_ram: false,
                reason: Some(reason),
                paused_monitor_rect: if settings.pause_per_monitor {
                    Some(mon_rect)
                } else {
                    None
                },
            };
        }
    }

    PauseSnapshot::default()
}

fn foreground_exe_name() -> Option<String> {
    // SAFETY: Read-only Win32 window/process query; `hproc` is closed via CloseHandle before returning.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(hproc);
        if !ok || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        std::path::Path::new(&full)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
    }
}

fn is_on_battery() -> bool {
    // SAFETY: `status` is a valid stack-allocated SYSTEM_POWER_STATUS buffer.
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_ok() {
            return status.ACLineStatus == 0;
        }
    }
    false
}

fn is_workstation_locked() -> bool {
    // SAFETY: Opened desktop handle is closed immediately via CloseDesktop on success.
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

fn check_foreground_occlusion(
    check_fullscreen: bool,
    check_maximized: bool,
) -> Option<(String, (i32, i32, i32, i32))> {
    // SAFETY: Read-only Win32 window/monitor geometry queries with valid stack buffers.
    unsafe {
        let fg: HWND = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return None;
        }

        // Ignore our own UI windows so previewing in Auvela Wallpaper does not pause wallpapers.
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
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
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
        let mon_rect = (mr.left, mr.top, mr.right - mr.left, mr.bottom - mr.top);
        let covers_screen = win_rect.left <= mr.left
            && win_rect.top <= mr.top
            && win_rect.right >= mr.right
            && win_rect.bottom >= mr.bottom;

        if check_fullscreen && covers_screen {
            return Some(("Fullscreen app active".into(), mon_rect));
        }

        if check_maximized && IsZoomed(fg).as_bool() {
            return Some(("Maximized window active".into(), mon_rect));
        }
    }
    None
}

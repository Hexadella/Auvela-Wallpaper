use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, EVENT_MODIFY_STATE,
};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

const MUTEX_NAME: &str = "Local\\auvela-wallpaper-single-instance-v1";
const ACTIVATE_EVENT_NAME: &str = "Local\\auvela-wallpaper-activate-v1";

pub struct SingleInstanceGuard {
    mutex: HANDLE,
    activate_event: HANDLE,
}

impl SingleInstanceGuard {
    /// Returns Ok(Some(guard)) for the first instance, or signals the existing one and returns Ok(None).
    pub fn acquire() -> Result<Option<Self>, String> {
        let mutex_w: Vec<u16> = MUTEX_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        let event_w: Vec<u16> = ACTIVATE_EVENT_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `mutex_w` and `event_w` are NUL-terminated UTF-16 strings outliving Win32 calls;
        // every created/opened handle is closed on error or in Drop.
        unsafe {
            let mutex = CreateMutexW(None, false, PCWSTR(mutex_w.as_ptr()))
                .map_err(|e| format!("CreateMutexW failed: {}", e))?;

            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(mutex);
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_w.as_ptr())) {
                    let _ = SetEvent(ev);
                    let _ = CloseHandle(ev);
                }
                return Ok(None);
            }

            let activate_event = match CreateEventW(None, false, false, PCWSTR(event_w.as_ptr())) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(mutex);
                    return Err(format!("CreateEventW failed: {}", e));
                }
            };

            Ok(Some(Self {
                mutex,
                activate_event,
            }))
        }
    }

    pub fn activate_event(&self) -> HANDLE {
        self.activate_event
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Handles are owned exclusively by `SingleInstanceGuard` and closed at most once.
        unsafe {
            if !self.activate_event.is_invalid() {
                let _ = CloseHandle(self.activate_event);
                self.activate_event = HANDLE::default();
            }
            if !self.mutex.is_invalid() {
                let _ = CloseHandle(self.mutex);
                self.mutex = HANDLE::default();
            }
        }
    }
}

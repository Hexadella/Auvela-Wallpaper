use crate::config::HotkeyConfig;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};

pub const HOTKEY_PAUSE_ID: i32 = 1;
pub const HOTKEY_NEXT_ID: i32 = 2;

pub struct HotkeyManager {
    registered: Vec<i32>,
    last_sig: String,
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            registered: Vec::new(),
            last_sig: String::new(),
        }
    }

    pub fn sync(&mut self, cfg: &HotkeyConfig) {
        let sig = format!("{}:{}:{}", cfg.enabled, cfg.pause_combo, cfg.next_combo);
        if sig == self.last_sig {
            return;
        }
        self.last_sig = sig;
        self.unregister_all();

        if !cfg.enabled {
            return;
        }
        if let Some((mods, vk)) = parse_hotkey_combo(&cfg.pause_combo) {
            // SAFETY: Thread-level Win32 hotkey registration (NULL HWND) cleaned up in Drop.
            if unsafe { RegisterHotKey(HWND::default(), HOTKEY_PAUSE_ID, mods, vk).is_ok() } {
                self.registered.push(HOTKEY_PAUSE_ID);
            }
        }
        if let Some((mods, vk)) = parse_hotkey_combo(&cfg.next_combo) {
            // SAFETY: Thread-level Win32 hotkey registration (NULL HWND) cleaned up in Drop.
            if unsafe { RegisterHotKey(HWND::default(), HOTKEY_NEXT_ID, mods, vk).is_ok() } {
                self.registered.push(HOTKEY_NEXT_ID);
            }
        }
    }

    fn unregister_all(&mut self) {
        for id in self.registered.drain(..) {
            // SAFETY: Unregisters hotkey IDs previously registered on this thread.
            unsafe {
                let _ = UnregisterHotKey(HWND::default(), id);
            }
        }
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

fn parse_hotkey_combo(combo: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;

    for raw in combo.split('+') {
        let tok = raw.trim().to_ascii_uppercase();
        match tok.as_str() {
            "" => {}
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" => mods |= MOD_WIN,
            "SPACE" => vk = Some(0x20),
            "RIGHT" => vk = Some(0x27),
            "LEFT" => vk = Some(0x25),
            "UP" => vk = Some(0x26),
            "DOWN" => vk = Some(0x28),
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_uppercase() || b.is_ascii_digit() {
                    vk = Some(u32::from(b));
                }
            }
            s if s.starts_with('F') => {
                if let Ok(n) = s[1..].parse::<u32>() {
                    if (1..=12).contains(&n) {
                        vk = Some(0x6F + n);
                    }
                }
            }
            _ => return None,
        }
    }

    vk.map(|k| (mods, k))
}

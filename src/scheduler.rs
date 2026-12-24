use crate::config::AppConfig;
use crate::desktop::MonitorInfo;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::System::SystemInformation::GetLocalTime;

pub struct WallpaperScheduler {
    last_rotated: Instant,
    last_is_day: Option<bool>,
}

impl WallpaperScheduler {
    pub fn new() -> Self {
        Self {
            last_rotated: Instant::now(),
            last_is_day: None,
        }
    }

    pub fn reset_timer(&mut self) {
        self.last_rotated = Instant::now();
    }

    /// Evaluates Day/Night schedule and Playlist rotation; returns true if config assignments changed.
    pub fn tick(&mut self, cfg: &mut AppConfig, monitors: &[MonitorInfo]) -> bool {
        if monitors.is_empty() || cfg.items.is_empty() {
            return false;
        }

        if cfg.settings.schedule.enabled {
            let hour = local_hour();
            let day_s = cfg.settings.schedule.day_start_hour.min(23);
            let night_s = cfg.settings.schedule.night_start_hour.min(23);
            let is_day = if day_s < night_s {
                hour >= day_s && hour < night_s
            } else {
                hour >= day_s || hour < night_s
            };

            if self.last_is_day != Some(is_day) {
                let target_id = if is_day {
                    cfg.settings.schedule.day_item_id.as_deref()
                } else {
                    cfg.settings.schedule.night_item_id.as_deref()
                };
                self.last_is_day = Some(is_day);
                if let Some(id) = target_id {
                    if cfg.items.iter().any(|i| i.id == id) {
                        let primary_id = monitors[0].id.clone();
                        if cfg.assignments.get(&primary_id).map(|s| s.as_str()) != Some(id) {
                            cfg.assignments.insert(primary_id, id.to_string());
                            self.last_rotated = Instant::now();
                            return true;
                        }
                    }
                }
            }
            return false;
        } else {
            self.last_is_day = None;
        }

        if cfg.settings.playlist.enabled {
            let mins = cfg.settings.playlist.interval_mins.clamp(1, 1440);
            if self.last_rotated.elapsed() >= Duration::from_secs(u64::from(mins) * 60) {
                self.last_rotated = Instant::now();
                return advance_next_wallpaper(cfg, monitors).is_some();
            }
        }

        false
    }
}

/// Switches primary monitor to the next wallpaper in the playlist (or full library if playlist is empty).
pub fn advance_next_wallpaper(cfg: &mut AppConfig, monitors: &[MonitorInfo]) -> Option<String> {
    if monitors.is_empty() || cfg.items.is_empty() {
        return None;
    }

    let pool: Vec<String> = if !cfg.settings.playlist.item_ids.is_empty() {
        cfg.settings
            .playlist
            .item_ids
            .iter()
            .filter(|id| cfg.items.iter().any(|i| &i.id == *id))
            .cloned()
            .collect()
    } else {
        cfg.items.iter().map(|i| i.id.clone()).collect()
    };

    if pool.is_empty() {
        return None;
    }

    let primary_id = monitors[0].id.clone();
    let current = cfg.assignments.get(&primary_id).cloned();

    let next_id = if pool.len() == 1 {
        pool[0].clone()
    } else if cfg.settings.playlist.shuffle {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos() as usize;
        let mut idx = seed % pool.len();
        if current.as_deref() == Some(pool[idx].as_str()) {
            idx = (idx + 1) % pool.len();
        }
        pool[idx].clone()
    } else {
        let cur_idx = current
            .as_deref()
            .and_then(|c| pool.iter().position(|id| id == c));
        let next_idx = match cur_idx {
            Some(i) => (i + 1) % pool.len(),
            None => 0,
        };
        pool[next_idx].clone()
    };

    cfg.assignments.insert(primary_id, next_id.clone());
    Some(next_id)
}

fn local_hour() -> u8 {
    // SAFETY: `GetLocalTime` is a pure read-only Win32 system clock call returning SYSTEMTIME by value.
    unsafe { GetLocalTime().wHour as u8 }
}

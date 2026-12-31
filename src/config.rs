use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Once;

const APP_DATA_DIR_NAME: &str = "Auvela Wallpaper";
const LEGACY_APP_DATA_DIR_NAME: &str = "Rust-WPP";
const STARTUP_REG_VALUE_NAME: &str = "Auvela Wallpaper";
const LEGACY_STARTUP_REG_VALUE_NAME: &str = "Rust-WPP";
static LEGACY_MIGRATION_ONCE: Once = Once::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperKind {
    Video,
    Web,
    Shader,
    Image,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    Cover,
    Contain,
    Stretch,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum MonitorMode {
    PerMonitor,
    Clone,
    Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallpaperItem {
    pub id: String,
    pub title: String,
    pub desc: String,
    #[serde(rename = "type")]
    pub kind: WallpaperKind,
    pub source_path: String,
    pub thumb: String,
    pub res: String,
    pub res_rank: u8,
    pub fps: u32,
    pub ratio: String,
    pub added_order: u64,
    pub fav: bool,
    pub fit: FitMode,
    pub speed: f32,
    pub volume: u32,
    pub ambient_a: String,
    pub ambient_b: String,
    #[serde(default)]
    pub managed_dir: Option<String>,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub shader_hue: f32,
    #[serde(default = "default_shader_unit")]
    pub shader_brightness: f32,
    #[serde(default = "default_shader_unit")]
    pub shader_intensity: f32,
    #[serde(default)]
    pub video_brightness: i32,
    #[serde(default)]
    pub video_contrast: i32,
    #[serde(default)]
    pub video_saturation: i32,
}

fn default_shader_unit() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AppRuleAction {
    Stop,
    Pause,
    Keep,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRule {
    pub exe_name: String,
    pub action: AppRuleAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_playlist_interval")]
    pub interval_mins: u32,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub item_ids: Vec<String>,
}

fn default_playlist_interval() -> u32 {
    15
}

impl Default for PlaylistConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_mins: 15,
            shuffle: false,
            item_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayNightConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_day_hour")]
    pub day_start_hour: u8,
    #[serde(default = "default_night_hour")]
    pub night_start_hour: u8,
    #[serde(default)]
    pub day_item_id: Option<String>,
    #[serde(default)]
    pub night_item_id: Option<String>,
}

fn default_day_hour() -> u8 {
    7
}

fn default_night_hour() -> u8 {
    19
}

impl Default for DayNightConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            day_start_hour: 7,
            night_start_hour: 19,
            day_item_id: None,
            night_item_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_pause_hotkey")]
    pub pause_combo: String,
    #[serde(default = "default_next_hotkey")]
    pub next_combo: String,
}

fn default_true() -> bool {
    true
}

fn default_pause_hotkey() -> String {
    "Ctrl+Alt+P".to_string()
}

fn default_next_hotkey() -> String {
    "Ctrl+Alt+N".to_string()
}

fn default_language() -> String {
    "en".to_string()
}

fn default_clock_pos() -> String {
    "top-right".to_string()
}

fn default_clock_style() -> String {
    "editorial".to_string()
}

fn default_clock_opacity() -> u8 {
    90
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClockOverlayConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_clock_style")]
    pub style: String,
    #[serde(default = "default_clock_pos")]
    pub position: String,
    #[serde(default = "default_true")]
    pub use_24h: bool,
    #[serde(default = "default_true")]
    pub show_date: bool,
    #[serde(default = "default_clock_opacity")]
    pub opacity: u8,
}

impl Default for ClockOverlayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            style: default_clock_style(),
            position: default_clock_pos(),
            use_24h: true,
            show_date: true,
            opacity: default_clock_opacity(),
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            pause_combo: default_pause_hotkey(),
            next_combo: default_next_hotkey(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub igpu_first: bool,
    pub fps_limit: u32,
    pub pause_fullscreen: bool,
    pub pause_maximized: bool,
    pub pause_battery: bool,
    pub pause_locked: bool,
    #[serde(default)]
    pub pause_per_monitor: bool,
    pub run_startup: bool,
    pub close_to_tray: bool,
    pub reduce_motion: bool,
    pub theme: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_true")]
    pub smart_audio_mute: bool,
    #[serde(default)]
    pub downscale_4k_on_import: bool,
    #[serde(default)]
    pub web_keyboard_input: bool,
    #[serde(default)]
    pub sync_windows_accent: bool,
    #[serde(default)]
    pub clock_overlay: ClockOverlayConfig,
    #[serde(default)]
    pub app_rules: Vec<AppRule>,
    #[serde(default)]
    pub playlist: PlaylistConfig,
    #[serde(default)]
    pub schedule: DayNightConfig,
    #[serde(default)]
    pub hotkeys: HotkeyConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            igpu_first: true,
            fps_limit: 60,
            pause_fullscreen: true,
            pause_maximized: false,
            pause_battery: false,
            pause_locked: true,
            pause_per_monitor: false,
            run_startup: false,
            close_to_tray: true,
            reduce_motion: false,
            theme: "dark".to_string(),
            language: default_language(),
            smart_audio_mute: true,
            downscale_4k_on_import: false,
            web_keyboard_input: false,
            sync_windows_accent: false,
            clock_overlay: ClockOverlayConfig::default(),
            app_rules: Vec::new(),
            playlist: PlaylistConfig::default(),
            schedule: DayNightConfig::default(),
            hotkeys: HotkeyConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub monitor_mode: MonitorMode,
    pub assignments: HashMap<String, String>,
    pub settings: Settings,
    pub items: Vec<WallpaperItem>,
    #[serde(default)]
    pub seeded_builtins: Vec<String>,
}

fn copy_dir_non_destructive(src: &Path, dst: &Path, remaining_files: &mut usize) {
    if *remaining_files == 0 {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(src) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    if fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        if *remaining_files == 0 {
            break;
        }
        let path = entry.path();
        let Ok(e_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if e_meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if e_meta.is_dir() {
            copy_dir_non_destructive(&path, &target, remaining_files);
        } else if e_meta.is_file() {
            *remaining_files = remaining_files.saturating_sub(1);
            if !target.exists() {
                let _ = fs::copy(&path, &target);
            }
        }
    }
}

fn rewrite_path_prefix_ci(raw_path: &str, old_root: &Path, new_root: &Path) -> String {
    let old_norm = old_root
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    if old_norm.is_empty() {
        return raw_path.to_string();
    }
    let candidate_norm = raw_path.replace('/', "\\");
    let old_lower = old_norm.to_ascii_lowercase();
    let cand_lower = candidate_norm.to_ascii_lowercase();
    if cand_lower == old_lower {
        return new_root.to_string_lossy().into_owned();
    }
    if let Some(rest) = candidate_norm.get(old_norm.len()..) {
        if cand_lower.starts_with(&old_lower) && rest.starts_with('\\') {
            let new_norm = new_root
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_string();
            return format!("{}{}", new_norm, rest);
        }
    }
    raw_path.to_string()
}

/// Safely migrates v1.0.0 (%APPDATA%\Rust-WPP) config, thumbnails, and managed library
/// into %APPDATA%\Auvela Wallpaper once without deleting the legacy backup or creating duplicates.
fn migrate_legacy_appdata_dir(legacy_dir: &Path, new_dir: &Path) -> bool {
    let new_cfg_path = new_dir.join("config.json");
    let legacy_cfg_path = legacy_dir.join("config.json");
    if new_cfg_path.is_file() || !legacy_cfg_path.is_file() {
        return false;
    }
    if fs::create_dir_all(new_dir).is_err() {
        return false;
    }

    let mut budget = 16_384usize;
    for sub in ["thumbs", "library", "web"] {
        let src_sub = legacy_dir.join(sub);
        if src_sub.is_dir() {
            copy_dir_non_destructive(&src_sub, &new_dir.join(sub), &mut budget);
        }
    }

    match fs::read_to_string(&legacy_cfg_path) {
        Ok(raw) => match serde_json::from_str::<AppConfig>(&raw) {
            Ok(mut cfg) => {
                for item in &mut cfg.items {
                    item.source_path =
                        rewrite_path_prefix_ci(&item.source_path, legacy_dir, new_dir);
                    if let Some(ref mdir) = item.managed_dir {
                        item.managed_dir =
                            Some(rewrite_path_prefix_ci(mdir, legacy_dir, new_dir));
                    }
                }
                if let Ok(data) = serde_json::to_string_pretty(&cfg) {
                    let tmp = new_dir.join("config.json.tmp");
                    if fs::write(&tmp, data).is_ok() {
                        fs::rename(&tmp, &new_cfg_path)
                            .or_else(|_| {
                                let res = fs::copy(&tmp, &new_cfg_path).map(|_| ());
                                let _ = fs::remove_file(&tmp);
                                res
                            })
                            .is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            Err(_) => fs::copy(&legacy_cfg_path, &new_cfg_path).is_ok(),
        },
        Err(_) => false,
    }
}

pub fn app_data_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join(APP_DATA_DIR_NAME);
    let legacy = base.join(LEGACY_APP_DATA_DIR_NAME);
    LEGACY_MIGRATION_ONCE.call_once(|| {
        let _ = migrate_legacy_appdata_dir(&legacy, &dir);
    });
    if !dir.join("thumbs").exists() {
        let _ = fs::create_dir_all(dir.join("thumbs"));
    }
    dir
}

/// Managed vault directory inside the app folder (<exe_dir>\library), falling back to %APPDATA%\Auvela Wallpaper\library.
pub fn library_storage_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let candidate = exe_dir.join("library");
            if candidate.is_dir() || fs::create_dir_all(&candidate).is_ok() {
                let probe = candidate.join(".write_probe");
                if fs::write(&probe, b"").is_ok() {
                    let _ = fs::remove_file(&probe);
                    return candidate;
                }
            }
        }
    }
    let fallback = app_data_dir().join("library");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub fn dir_size_bytes(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        if visited > 4096 {
            break;
        }
        visited += 1;
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    total
}

const BUILTIN_IDS: &[&str] = &[
    "ember-pulse",
    "copper-dunes",
    "alpine-mist",
    "glass-waves",
    "kyoto-rain",
    "basalt-coast",
    "orbital-eclipse",
];

const NEW_V120_BUILTINS: &[&str] = &["ember-pulse"];

pub fn project_root_dir() -> PathBuf {
    // Support running from target/release, target/debug, or directly from the repo root.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            if parent.join("design").exists() || parent.join("shaders").exists() {
                return parent.to_path_buf();
            }
            if let Some(grand) = parent.parent().and_then(|p| p.parent()) {
                if grand.join("design").exists() || grand.join("shaders").exists() {
                    return grand.to_path_buf();
                }
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn default_config(root: &Path) -> AppConfig {
    let shaders = root.join("shaders");
    let assets = root.join("design").join("assets");

    let items = vec![
        WallpaperItem {
            id: "ember-pulse".into(),
            title: "Ember Pulse (Audio)".into(),
            desc: "Audio-reactive WGSL GPU shader: acoustic ember rings and horizon waves driven in real time by Windows system audio.".into(),
            kind: WallpaperKind::Shader,
            source_path: shaders.join("ember-pulse.wgsl").to_string_lossy().into(),
            thumb: "/assets/ember-pulse.jpg".into(),
            res: "Native GPU".into(),
            res_rank: 4,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 7,
            fav: true,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(232, 118, 58, 0.30)".into(),
            ambient_b: "rgba(52, 42, 48, 0.28)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
        WallpaperItem {
            id: "copper-dunes".into(),
            title: "Copper Dunes".into(),
            desc: "Real-time WGSL GPU shader: desert dusk contours with warm terracotta and obsidian highlights.".into(),
            kind: WallpaperKind::Shader,
            source_path: shaders.join("copper-dunes.wgsl").to_string_lossy().into(),
            thumb: "/assets/copper-dunes.jpg".into(),
            res: "Native GPU".into(),
            res_rank: 4,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 6,
            fav: true,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(216, 108, 62, 0.28)".into(),
            ambient_b: "rgba(66, 70, 82, 0.24)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
        WallpaperItem {
            id: "alpine-mist".into(),
            title: "Alpine Mist".into(),
            desc: "Real-time WGSL GPU shader: layered dark pines and morning fog drifting toward snow peaks.".into(),
            kind: WallpaperKind::Shader,
            source_path: shaders.join("alpine-mist.wgsl").to_string_lossy().into(),
            thumb: "/assets/alpine-mist.jpg".into(),
            res: "Native GPU".into(),
            res_rank: 4,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 5,
            fav: false,
            fit: FitMode::Cover,
            speed: 0.85,
            volume: 0,
            ambient_a: "rgba(74, 114, 106, 0.24)".into(),
            ambient_b: "rgba(104, 130, 152, 0.22)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
        WallpaperItem {
            id: "glass-waves".into(),
            title: "Copper Glass Waves".into(),
            desc: "Real-time WGSL GPU shader: smoked glass sheets and frosted copper with crisp edge refraction.".into(),
            kind: WallpaperKind::Shader,
            source_path: shaders.join("glass-waves.wgsl").to_string_lossy().into(),
            thumb: "/assets/glass-waves.jpg".into(),
            res: "Native GPU".into(),
            res_rank: 4,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 4,
            fav: true,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(198, 112, 62, 0.24)".into(),
            ambient_b: "rgba(58, 56, 62, 0.26)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
        WallpaperItem {
            id: "kyoto-rain".into(),
            title: "Kyoto Rain".into(),
            desc: "Traditional wooden alley under amber lanterns and wet stone reflections at blue dusk.".into(),
            kind: WallpaperKind::Image,
            source_path: assets.join("kyoto-rain.jpg").to_string_lossy().into(),
            thumb: "/assets/kyoto-rain.jpg".into(),
            res: "16:9 HD".into(),
            res_rank: 3,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 3,
            fav: true,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(222, 126, 56, 0.28)".into(),
            ambient_b: "rgba(38, 62, 92, 0.28)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
        WallpaperItem {
            id: "basalt-coast".into(),
            title: "Icelandic Basalt Coast".into(),
            desc: "Aerial black volcanic cliffs wrapped in calm silver mist at twilight.".into(),
            kind: WallpaperKind::Image,
            source_path: assets.join("basalt-coast.jpg").to_string_lossy().into(),
            thumb: "/assets/basalt-coast.jpg".into(),
            res: "16:9 HD".into(),
            res_rank: 3,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 2,
            fav: false,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(72, 118, 146, 0.24)".into(),
            ambient_b: "rgba(182, 120, 84, 0.16)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
        WallpaperItem {
            id: "orbital-eclipse".into(),
            title: "Orbital Horizon".into(),
            desc: "Earth atmosphere curvature from low orbit with a thin amber dawn line over deep space.".into(),
            kind: WallpaperKind::Image,
            source_path: assets.join("orbital-eclipse.jpg").to_string_lossy().into(),
            thumb: "/assets/orbital-eclipse.jpg".into(),
            res: "16:9 HD".into(),
            res_rank: 3,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 1,
            fav: false,
            fit: FitMode::Cover,
            speed: 1.0,
            volume: 0,
            ambient_a: "rgba(220, 140, 74, 0.22)".into(),
            ambient_b: "rgba(42, 76, 122, 0.26)".into(),
            managed_dir: None,
            builtin: true,
            shader_hue: 0.0,
            shader_brightness: 1.0,
            shader_intensity: 1.0,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
        },
    ];

    AppConfig {
        monitor_mode: MonitorMode::PerMonitor,
        assignments: HashMap::new(),
        settings: Settings::default(),
        items,
        seeded_builtins: NEW_V120_BUILTINS.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn sync_new_builtins(cfg: &mut AppConfig, defaults: &AppConfig) -> bool {
    let mut changed = false;
    for &id in NEW_V120_BUILTINS {
        let already_seeded = cfg.seeded_builtins.iter().any(|s| s == id);
        let already_present = cfg.items.iter().any(|it| it.id == id);
        if !already_seeded {
            cfg.seeded_builtins.push(id.to_string());
            changed = true;
            if !already_present {
                if let Some(default_item) = defaults.items.iter().find(|it| it.id == id) {
                    cfg.items.insert(0, default_item.clone());
                }
            }
        }
    }
    changed
}

pub fn load_config(root: &Path) -> AppConfig {
    let path = app_data_dir().join("config.json");
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&raw) {
            if !cfg.items.is_empty() {
                let defaults = default_config(root);
                let mut repaired = sync_new_builtins(&mut cfg, &defaults);
                let default_paths: HashMap<String, String> = defaults
                    .items
                    .into_iter()
                    .map(|it| (it.id, it.source_path))
                    .collect();
                let legacy_web_root = app_data_dir().join("web");
                for item in &mut cfg.items {
                    if BUILTIN_IDS.contains(&item.id.as_str()) {
                        item.builtin = true;
                        if !Path::new(&item.source_path).exists() {
                            if let Some(fresh_path) = default_paths.get(&item.id) {
                                item.source_path = fresh_path.clone();
                                repaired = true;
                            }
                        }
                    }
                    if item.managed_dir.is_none() && !item.builtin {
                        let legacy_dir = legacy_web_root.join(&item.id);
                        if legacy_dir.is_dir() && item.source_path.starts_with(&*legacy_dir.to_string_lossy()) {
                            item.managed_dir = Some(legacy_dir.to_string_lossy().into_owned());
                        }
                    }
                }
                if repaired {
                    let _ = save_config(&cfg);
                }
                return cfg;
            }
        }
    }
    let cfg = default_config(root);
    let _ = save_config(&cfg);
    cfg
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let dir = app_data_dir();
    let path = dir.join("config.json");
    let tmp = dir.join("config.json.tmp");
    let data = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&tmp, data).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).or_else(|_| {
        let res = fs::copy(&tmp, &path).map(|_| ());
        let _ = fs::remove_file(&tmp);
        res
    }).map_err(|e| e.to_string())
}

pub fn set_windows_startup(enable: bool) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_BINARY, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let approved_subkey: Vec<u16> =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run\0"
            .encode_utf16()
            .collect();
    let val_name: Vec<u16> = format!("{}\0", STARTUP_REG_VALUE_NAME)
        .encode_utf16()
        .collect();
    let legacy_val_name: Vec<u16> = format!("{}\0", LEGACY_STARTUP_REG_VALUE_NAME)
        .encode_utf16()
        .collect();

    // SAFETY: All wide strings are NUL-terminated UTF-16 buffers outliving the Win32 registry calls,
    // and every opened HKEY is closed via RegCloseKey before returning.
    unsafe {
        let mut hkey = HKEY::default();
        let res = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if res.is_err() {
            return Err(format!("Failed to open Run key: {:?}", res));
        }

        // Always remove legacy v1.0.0 "Rust-WPP" startup entry to prevent duplicate launches.
        let _ = RegDeleteValueW(hkey, PCWSTR(legacy_val_name.as_ptr()));

        let result = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .to_string();
            let cmd = format!("\"{}\" --minimized\0", exe);
            let wide: Vec<u16> = cmd.encode_utf16().collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes))
        } else {
            RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()))
        };

        let _ = RegCloseKey(hkey);
        if result.is_err() && enable {
            return Err(format!("Failed to write startup entry: {:?}", result));
        }

        // Clear any Task Manager StartupApproved disabled override when enabling startup,
        // and remove legacy "Rust-WPP" override entry.
        let mut h_app = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(approved_subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut h_app,
            None,
        )
        .is_ok()
        {
            let _ = RegDeleteValueW(h_app, PCWSTR(legacy_val_name.as_ptr()));
            if enable {
                let enabled_blob: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                let _ = RegSetValueExW(
                    h_app,
                    PCWSTR(val_name.as_ptr()),
                    0,
                    REG_BINARY,
                    Some(&enabled_blob),
                );
            } else {
                let _ = RegDeleteValueW(h_app, PCWSTR(val_name.as_ptr()));
            }
            let _ = RegCloseKey(h_app);
        }
    }
    Ok(())
}

/// Refreshes the Run registry entry with the active executable path when startup is enabled.
pub fn sync_startup_registry_if_enabled(cfg: &AppConfig) {
    if cfg.settings.run_startup {
        let _ = set_windows_startup(true);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        default_config, migrate_legacy_appdata_dir, rewrite_path_prefix_ci, sync_new_builtins,
        AppConfig, FitMode, Settings, WallpaperItem, WallpaperKind,
    };
    use std::fs;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn web_keyboard_input_defaults_to_disabled_for_privacy() {
        let defaults = Settings::default();
        assert!(!defaults.web_keyboard_input);

        let parsed: Settings =
            serde_json::from_str(&serde_json::to_string(&defaults).expect("serialize"))
                .expect("deserialize");
        assert!(!parsed.web_keyboard_input);
    }

    #[test]
    fn legacy_v1_appdata_migrates_config_thumbs_and_library_idempotently() {
        let base = std::env::temp_dir().join(format!(
            "auvela-migrate-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let legacy = base.join("Rust-WPP");
        let new_dir = base.join("Auvela Wallpaper");
        fs::create_dir_all(legacy.join("thumbs")).expect("create legacy thumbs");
        fs::create_dir_all(legacy.join("library").join("local-1")).expect("create legacy lib");
        fs::write(legacy.join("thumbs").join("local-1.jpg"), b"thumb-bytes").expect("write thumb");
        fs::write(
            legacy.join("library").join("local-1").join("clip.mp4"),
            b"video-bytes",
        )
        .expect("write video");

        let mut cfg = default_config(&base);
        cfg.settings.run_startup = true;
        cfg.settings.language = "id".into();
        cfg.assignments.insert("mon-1".into(), "local-1".into());
        cfg.items.insert(
            0,
            WallpaperItem {
                id: "local-1".into(),
                title: "My Video".into(),
                desc: "Imported in v1.0.0".into(),
                kind: WallpaperKind::Video,
                source_path: legacy
                    .join("library")
                    .join("local-1")
                    .join("clip.mp4")
                    .to_string_lossy()
                    .into_owned(),
                thumb: "/thumbs/local-1.jpg".into(),
                res: "1080p".into(),
                res_rank: 3,
                fps: 60,
                ratio: "16:9".into(),
                added_order: 10,
                fav: true,
                fit: FitMode::Cover,
                speed: 1.0,
                volume: 0,
                ambient_a: "rgba(0,0,0,0)".into(),
                ambient_b: "rgba(0,0,0,0)".into(),
                managed_dir: Some(
                    legacy
                        .join("library")
                        .join("local-1")
                        .to_string_lossy()
                        .into_owned(),
                ),
                builtin: false,
                shader_hue: 0.0,
                shader_brightness: 1.0,
                shader_intensity: 1.0,
                video_brightness: 0,
                video_contrast: 0,
                video_saturation: 0,
            },
        );
        fs::write(
            legacy.join("config.json"),
            serde_json::to_string_pretty(&cfg).expect("serialize legacy"),
        )
        .expect("write legacy config");

        assert!(migrate_legacy_appdata_dir(&legacy, &new_dir));
        // Second call must be idempotent no-op.
        assert!(!migrate_legacy_appdata_dir(&legacy, &new_dir));

        // Legacy backup stays intact.
        assert!(legacy.join("config.json").is_file());
        // New files exist.
        assert_eq!(
            fs::read(new_dir.join("thumbs").join("local-1.jpg")).expect("new thumb"),
            b"thumb-bytes"
        );
        assert_eq!(
            fs::read(new_dir.join("library").join("local-1").join("clip.mp4")).expect("new vid"),
            b"video-bytes"
        );

        let migrated: AppConfig = serde_json::from_str(
            &fs::read_to_string(new_dir.join("config.json")).expect("read new config"),
        )
        .expect("parse migrated config");
        assert!(migrated.settings.run_startup);
        assert_eq!(migrated.settings.language, "id");
        assert_eq!(migrated.assignments.get("mon-1").map(String::as_str), Some("local-1"));
        assert_eq!(migrated.items.len(), cfg.items.len());

        let item = migrated
            .items
            .iter()
            .find(|i| i.id == "local-1")
            .expect("migrated item");
        assert_eq!(
            Path::new(&item.source_path),
            new_dir.join("library").join("local-1").join("clip.mp4")
        );
        assert_eq!(
            item.managed_dir.as_deref().map(Path::new),
            Some(new_dir.join("library").join("local-1").as_path())
        );

        // Prefix rewrite must not corrupt sibling directories with shared prefix.
        let sibling = r"C:\Users\Test\AppData\Roaming\Rust-WPP-Backup\a.mp4";
        assert_eq!(
            rewrite_path_prefix_ci(
                sibling,
                Path::new(r"C:\Users\Test\AppData\Roaming\Rust-WPP"),
                Path::new(r"C:\Users\Test\AppData\Roaming\Auvela Wallpaper"),
            ),
            sibling
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_new_builtins_seeds_once_and_respects_user_deletion() {
        let defaults = default_config(Path::new("."));
        let mut legacy_cfg = defaults.clone();
        legacy_cfg.items.retain(|it| it.id != "ember-pulse");
        legacy_cfg.seeded_builtins.clear();

        assert!(sync_new_builtins(&mut legacy_cfg, &defaults));
        assert!(legacy_cfg.items.iter().any(|it| it.id == "ember-pulse"));
        assert!(legacy_cfg.seeded_builtins.iter().any(|s| s == "ember-pulse"));

        // If the user removes the builtin later, subsequent launches must not resurrect it.
        legacy_cfg.items.retain(|it| it.id != "ember-pulse");
        assert!(!sync_new_builtins(&mut legacy_cfg, &defaults));
        assert!(!legacy_cfg.items.iter().any(|it| it.id == "ember-pulse"));
    }
}

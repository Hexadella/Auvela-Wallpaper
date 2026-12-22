use image::imageops::FilterType;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

const LOGO_PNG: &[u8] = include_bytes!("../design/assets/logo.png");

pub struct TrayHandles {
    pub _tray: TrayIcon,
    pub lang: String,
    pub open_id: String,
    pub pause_id: String,
    pub next_id: String,
    pub stop_id: String,
    pub quit_id: String,
}

fn tray_labels(lang: &str) -> (&'static str, &'static str, &'static str, &'static str, &'static str, &'static str) {
    match lang {
        "id" => (
            "Buka Galeri Rust-WPP",
            "Jeda / Putar Wallpaper",
            "Wallpaper Berikutnya",
            "Hentikan Wallpaper",
            "Keluar Rust-WPP",
            "Rust-WPP, Live Wallpaper Engine",
        ),
        "zh-CN" => (
            "打开 Rust-WPP 图库",
            "暂停 / 恢复壁纸",
            "下一张壁纸",
            "停止壁纸",
            "退出 Rust-WPP",
            "Rust-WPP 动态壁纸引擎",
        ),
        "tr" => (
            "Rust-WPP Galerisini Aç",
            "Duvar Kağıdını Duraklat / Sürdür",
            "Sonraki Duvar Kağıdı",
            "Duvar Kağıdını Durdur",
            "Rust-WPP'den Çık",
            "Rust-WPP Canlı Duvar Kağıdı Motoru",
        ),
        _ => (
            "Open Rust-WPP Gallery",
            "Pause / Resume Wallpaper",
            "Next Wallpaper",
            "Stop Wallpaper",
            "Quit Rust-WPP",
            "Rust-WPP, Live Wallpaper Engine",
        ),
    }
}

pub fn create_tray(lang: &str) -> Result<TrayHandles, String> {
    let (l_open, l_pause, l_next, l_stop, l_quit, l_tip) = tray_labels(lang);
    let menu = Menu::new();
    let open_item = MenuItem::new(l_open, true, None);
    let pause_item = MenuItem::new(l_pause, true, None);
    let next_item = MenuItem::new(l_next, true, None);
    let stop_item = MenuItem::new(l_stop, true, None);
    let quit_item = MenuItem::new(l_quit, true, None);

    menu.append(&open_item).map_err(|e| e.to_string())?;
    menu.append(&pause_item).map_err(|e| e.to_string())?;
    menu.append(&next_item).map_err(|e| e.to_string())?;
    menu.append(&stop_item).map_err(|e| e.to_string())?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| e.to_string())?;
    menu.append(&quit_item).map_err(|e| e.to_string())?;

    let icon = build_logo_tray_icon()?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(l_tip)
        .with_icon(icon)
        .build()
        .map_err(|e| format!("Failed creating system tray: {}", e))?;

    Ok(TrayHandles {
        _tray: tray,
        lang: lang.to_string(),
        open_id: open_item.id().0.clone(),
        pause_id: pause_item.id().0.clone(),
        next_id: next_item.id().0.clone(),
        stop_id: stop_item.id().0.clone(),
        quit_id: quit_item.id().0.clone(),
    })
}

pub fn poll_menu_event() -> Option<String> {
    MenuEvent::receiver().try_recv().ok().map(|e| e.id.0)
}

pub fn poll_tray_open_click() -> bool {
    let mut open = false;
    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
        match ev {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => open = true,
            _ => {}
        }
    }
    open
}

fn build_logo_tray_icon() -> Result<Icon, String> {
    let img = image::load_from_memory(LOGO_PNG)
        .map_err(|e| e.to_string())?
        .resize_exact(32, 32, FilterType::Lanczos3)
        .to_rgba8();
    Icon::from_rgba(img.into_raw(), 32, 32).map_err(|e| e.to_string())
}

<p align="center">
  <img src="design/assets/logo.png" alt="Auvela Wallpaper Logo" width="104" />
</p>

<h1 align="center">Auvela Wallpaper</h1>

<p align="center">
  Free, open-source, lightweight live wallpaper engine for Windows 10 and Windows 11 (24H2+) written from scratch in Rust.
</p>

> A fun side project built through vibe coding, inspired by [frame-rust](https://github.com/aliumutidiz/frame-rust).
> (Proyek santai hasil vibe coding yang terinspirasi dari frame-rust.)

## Screenshots

### Gallery & Live Wallpaper Playback
![Auvela Wallpaper Gallery Hero](docs/screenshots/gallery-hero.jpg)

### Library Grid & 4K-to-1080p Optimized Collection
![Auvela Wallpaper Gallery Grid](docs/screenshots/gallery-grid.jpg)

### Discover Online Wallpapers (HD Live Videos & Static 4K Images)
![Auvela Wallpaper Discover Tab](docs/screenshots/discover-online.jpg)

### Interactive HTML / WebGL Desktop Wallpaper
![Auvela Wallpaper Interactive Web Wallpaper](docs/screenshots/interactive-web-html.jpg)

## Measured Resource Footprint

Measured on Windows 11 Build 26300 (AMD Radeon 760M iGPU + NVIDIA RTX 4050 dGPU, release build):

| Workload | Working Set RAM | CPU | Discrete GPU (dGPU) |
| --- | --- | --- | --- |
| Idle in System Tray (`--minimized`) | **~6.5 MB** | ~0% | 0% |
| 1080p `.mp4` (UI closed to tray) | **20-30 MB** | ~1% | 0% |
| 1080p `.mp4` (UI open) | 60-80 MB | 1-2% | 0% |
| 4K `.mp4` (UI closed to tray) | 80-100 MB | ~1% | 0% |
| Per-App Rule active (`Stop & free RAM`) | **~6.5 MB** | ~0% | 0% |

Closing the gallery window (`X`) tears down WebView2 completely (0 MB browser RAM) while keeping wallpapers active in the system tray.

## Features (v1.1.0)

- **Windows 11 24H2+ Raised Desktop & Win10 WorkerW support:** Embeds behind desktop icons with zero click blocking, zero Explorer freezes, boot-ready startup wait, and automatic recovery if Explorer restarts.
- **Isolated Split-Worker Architecture (`--worker` + Win32 Job Object):** Keeps the tray supervisor tiny, reclaims 100% of worker memory when switching or stopping wallpapers, isolates crashes, and uses zero-flicker overlap hotswap.
- **Multi-format playback:**
  - **Video & animated media** (`libmpv` D3D11VA zero-copy): `.mp4`, `.webm`, `.mkv`, `.mov`, `.avi`, `.gif`, animated `.webp`, and more.
  - **WGSL GPU Shaders & Static Images** (`wgpu` DX12 LowPower): 3 bundled GPU shaders and 6 bundled artworks with capped 2-4 MiB DX12 suballocator blocks and up to 16K texture support.
  - **Interactive HTML / WebGL Wallpapers** (WebView2): `.html`, unpacked folders, `project.json`, `.zip`, `.pkg`, and `https://` URLs with desktop mouse/drag and keyboard forwarding.
- **4 Languages Built-in (UI, Tray, and Installer):** English (default), Bahasa Indonesia, Mandarin / Simplified Chinese (`简体中文`), and Turkish (`Türkçe`).
- **Playlist & Day/Night Schedule:** Auto-rotate wallpapers every 5 / 15 / 30 / 60 minutes (sequential or shuffle), or switch daytime/nighttime wallpapers automatically using the Windows clock.
- **Per-App Rules & Smart Audio Mute (WASAPI):** Configure specific `.exe` apps (games, Blender, OBS) to Stop & free RAM completely, Pause, or Keep playing; automatically mute wallpaper video audio whenever another app plays sound.
- **Direct Drag & Drop, `.pkg` Unpacker, 4K->1080p Transcode, & Online Gallery:** Drop files directly onto the window, unpack Wallpaper Engine `.pkg` archives, optionally downscale 4K videos to 1080p via FFmpeg on import, and browse/download static HD/4K wallpapers directly from Wallhaven.
- **Global Hotkeys:** Customizable system-wide shortcuts (`Ctrl+Alt+P` pause/resume, `Ctrl+Alt+N` next wallpaper).
- **Managed Local Storage & Clean Delete:** Imported files are copied into `library/` so deleting original files in `Downloads` never breaks wallpapers, with Explorer reveal and verified permanent delete.
- **SSD-Friendly:** Disables continuous `libmpv` and WebView2 disk shader caches and writes `config.json` atomically only on user changes.

## Download & Install

Download from the **Releases** page:

- **`Auvela-Wallpaper-v1.1.0-Setup.exe`** (Recommended): Multilingual Windows installer (English default, Indonesian, Chinese Simplified, Turkish) with automatic runtime prerequisite check/install (Visual C++ 2015-2022 Redistributable x64, WebView2 Runtime, optional FFmpeg), Start Menu & Desktop shortcuts, in-place upgrade from Rust-WPP v1.0.0, and a clean uninstaller.
- **`Auvela-Wallpaper-v1.1.0-win64-portable.zip`**: Self-contained portable package with bilingual `README.txt` (English + Bahasa Indonesia) and `Check-System-Requirements.bat`.

## Build from Source

### Requirements
1. **Rust toolchain** (`stable-x86_64-pc-windows-msvc`)
2. **Visual Studio 2022 Build Tools** (Desktop development with C++ + Windows 10/11 SDK)
3. **`libmpv-2.dll`** (fetched via script below; not tracked in git due to GitHub's 100 MB file limit)
4. **Inno Setup 6** (optional, for building `Setup.exe`)

### Commands

```powershell
# 1. Fetch official x86_64 libmpv-2.dll into libs\
.\scripts\fetch-libmpv.ps1

# 2. Build optimized release binary
cargo build --release

# 3. Copy libmpv-2.dll beside the executable
Copy-Item .\libs\libmpv-2.dll .\target\release\libmpv-2.dll

# 4. Launch Auvela Wallpaper
.\target\release\auvela-wallpaper.exe
```

To build both `Auvela-Wallpaper-v1.1.0-Setup.exe` and `Auvela-Wallpaper-v1.1.0-win64-portable.zip` into `dist/`:

```powershell
.\scripts\build-dist.ps1
```

## License

MIT License. See [LICENSE](LICENSE).

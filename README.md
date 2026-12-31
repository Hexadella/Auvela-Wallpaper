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

## Features (v1.2.1)

- **Windows 11 24H2+ Raised Desktop & Win10 WorkerW support:** Embeds behind desktop icons with zero click blocking, zero Explorer freezes, boot-ready startup auto-recovery (`startup.log`), and automatic recovery on Explorer restart, Sleep/Hibernate resume (`WM_POWERBROADCAST`), or monitor hotplug (`WM_DISPLAYCHANGE`).
- **Isolated Split-Worker Architecture (`--worker` + Win32 Job Object):** Keeps the tray supervisor tiny (~6.5 MB idle), reclaims 100% of worker memory when switching or stopping wallpapers, isolates crashes, and uses zero-flicker overlap hotswap.
- **Multi-format playback:**
  - **Video & animated media** (`libmpv` D3D11VA zero-copy): `.mp4`, `.webm`, `.mkv`, `.mov`, `.avi`, `.gif`, animated `.webp`, muted audio pipeline gating (`aid=no` when volume is 0), real-time GPU Brightness/Dim, Contrast & Saturation sliders, and optional FFmpeg Trim & 0.5s Seamless Loop Crossfade.
  - **WGSL GPU Shaders** (`wgpu` DX12 LowPower): 4 bundled GPU shaders including **Ember Pulse (Audio)** powered by lightweight Windows WASAPI endpoint metering (`IAudioMeterInformation`), plus real-time Hue, Brightness, and Effect/Audio Intensity sliders.
  - **Ultra-Light Static Images** (Native Win32 GDI): renders static wallpapers without spawning a DX12 GPU swapchain (~10 MB RAM, 0% GPU).
  - **Interactive HTML / WebGL Wallpapers** (WebView2): `.html`, unpacked folders, `project.json`, pure-Rust `.zip` extractor, `.pkg`, `.auvela` packs, and `https://` URLs with desktop mouse/drag forwarding and opt-in keyboard privacy control.
- **Multi-Monitor & Smart Auto-Pause:** Per-Monitor, Clone, and Span modes with optional **Per-Monitor Auto-Pause** (pauses only the covered screen during fullscreen/maximized apps), plus Per-App Rules (`Stop & free RAM`, `Pause`, `Keep`) and Smart Audio Mute (WASAPI).
- **Desktop Enhancements (0% Overhead When Off):**
  - **Live Proof of Lightness Badge:** Shows active Engine RAM, `dGPU 0% (iGPU)`, and Game Mode status while the Gallery window is open.
  - **Universal Cinematic Clock & Date Overlay (4 Styles):** Optional native Win32 GDI layered clock (**Editorial Floating**, **Frosted Capsule**, **Chrono Ring**, and **Architectural Split HUD**) over any Video, Shader, or Image wallpaper (updates 1x/minute, 0 MB when disabled).
  - **Auto-Sync Windows 11 Accent Color:** Optional one-shot dominant color sync with Windows DWM/Explorer taskbar on wallpaper switch.
- **Discover Online Wallpapers & Community Packs:** Browse animated HD video loops (Wikimedia Commons) and static HD/4K wallpapers (Wallhaven), export/import 1-file shareable `.auvela` packs (with thumbnail & presets), and run portable `.zip` Backup & Restore.
- **4 Languages Built-in (UI, Tray, and Installer):** English (default), Bahasa Indonesia, Mandarin / Simplified Chinese (`简体中文`), and Turkish (`Türkçe`).
- **Zero Telemetry & Manual Update Check:** No background network traffic; optional manual "Check for updates" button against GitHub Releases.
- **Hardened Local Security:** Dual-port loopback IPC isolation, main-frame-only WebView2 session token injection (never exposed on HTTP `GET /`), pure-Rust streaming ZIP & `.pkg` extraction (no `tar.exe`), strict HTTPS allowlists, and SHA-256 verification for `libmpv-2.dll`.
- **SSD-Friendly:** Disables continuous `libmpv` and WebView2 disk shader caches and writes `config.json` atomically only on user changes.

## Download & Install

Download from the **Releases** page:

- **`Auvela-Wallpaper-v1.2.1-Setup.exe`** (Recommended): Multilingual Windows installer (English default, Indonesian, Chinese Simplified, Turkish) with automatic runtime prerequisite check/install (Visual C++ 2015-2022 Redistributable x64, WebView2 Runtime, optional FFmpeg), Start Menu & Desktop shortcuts, in-place upgrade from v1.0.0/v1.1.0/v1.2.0, and a clean uninstaller.
- **`Auvela-Wallpaper-v1.2.1-win64-portable.zip`**: Self-contained portable package with bilingual `README.txt` (English + Bahasa Indonesia) and `Check-System-Requirements.bat`.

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

To build both `Auvela-Wallpaper-v1.2.1-Setup.exe` and `Auvela-Wallpaper-v1.2.1-win64-portable.zip` into `dist/`:

```powershell
.\scripts\build-dist.ps1
```

## License

MIT License. See [LICENSE](LICENSE).

# Rust-WPP

Lightweight live wallpaper engine for Windows 10 and Windows 11 written in Rust. Built to keep idle RAM, CPU, and discrete laptop GPU usage near zero while supporting native WGSL shaders, hardware-decoded video (`libmpv`), static images, and interactive HTML/WebGL wallpapers behind desktop icons.

## Measured Resource Footprint

Measured on Windows 11 Build 26300 (hybrid AMD Radeon 760M iGPU + NVIDIA dGPU, 1080p display, release build `v0.6.0`):

| Workload | Working Set RAM | CPU | Discrete GPU (dGPU) |
| --- | --- | --- | --- |
| Idle in System Tray (`--minimized`) | **6.4 MB** | ~0% | 0% |
| 1080p `.mp4` (UI closed to tray) | **20-30 MB** | ~1% | 0% |
| 1080p `.mp4` (UI open) | 60-80 MB | 1-2% | 0% |
| 4K `.mp4` (UI closed to tray) | 80-100 MB | ~1% | 0% |
| 4K `.mp4` (UI open) | 80-150 MB | 1-2% | 0% |

Closing the gallery window (`X`) tears down the WebView2 UI completely (0 MB browser RAM) while keeping desktop wallpapers active in the system tray.

## Features

- **Windows 11 24H2+ Raised Desktop & Classic Win10 WorkerW support:** Keeps desktop icons visible and responsive with zero click blocking or Explorer freezes (`WS_EX_NOREDIRECTIONBITMAP` + `MsgWaitForMultipleObjectsEx` message pumping).
- **Hardware-accelerated Video (`libmpv` D3D11VA zero-copy):** Supports `.mp4`, `.webm`, `.mkv`, `.mov`, `.avi`, `.gif`, animated `.webp`, and more with a 4-tier GPU/software fallback chain and zero continuous SSD cache writes.
- **Native WGSL Shaders & Static Images (`wgpu` DX12):** Runs on LowPower iGPU by default with capped 2-4 MiB DX12 suballocator blocks and configurable FPS limit (30/60/120 FPS).
- **Interactive HTML / WebGL Wallpapers (WebView2):** Supports local `.html`, unpacked folders, Wallpaper Engine `project.json`, `.zip` archives, and live `https://` URLs with trusted mouse/keyboard forwarding (drag effects, clicks, and keyboard shortcuts like `S` settings panels while focused on desktop).
- **Multi-monitor modes:** Per-Monitor, Clone, and Span across connected displays.
- **Managed App Storage & Clean Delete:** Imported files are copied into the app's local `library/` folder so deleting files from `Downloads` never breaks wallpapers. Inspect stored files directly in Explorer or permanently delete them to reclaim disk space.
- **Auto-Pause Rules:** Automatically pauses rendering when a fullscreen app runs, screen locks, window maximizes (optional), or laptop switches to battery (optional).
- **Single-Instance & Native Tray:** Re-opening the app focuses the existing window; left-click or menu opens the gallery from the system tray.

## Download & Install (End Users)

Download the latest release from the **Releases** tab:

- **`Rust-WPP-v0.6.0-Setup.exe`** (Recommended): Windows installer with Start Menu/Desktop shortcuts, automatic check/install option for missing runtime prerequisites (Visual C++ 2015-2022 Redistributable x64, WebView2 Runtime, optional FFmpeg), and a clean uninstaller.
- **`Rust-WPP-v0.6.0-win64-portable.zip`**: Self-contained portable folder with `Cek-Syarat-Sistem.bat` prerequisite checker.

## Build from Source

### Prerequisites

1. **Rust toolchain** (`stable-x86_64-pc-windows-msvc`)
2. **Visual Studio 2022 Build Tools** (Desktop development with C++ + Windows 10/11 SDK)
3. **`libmpv-2.dll`** (not tracked in git due to GitHub's 100 MB file limit)
4. **Inno Setup 6** (optional, only for building `Setup.exe`)

### Steps

```powershell
# 1. Fetch official libmpv-2.dll (x86_64) into libs\
.\scripts\fetch-libmpv.ps1

# 2. Build optimized release binary
cargo build --release

# 3. Copy libmpv-2.dll next to the binary
Copy-Item .\libs\libmpv-2.dll .\target\release\libmpv-2.dll

# 4. Run Rust-WPP
.\target\release\rust-wpp.exe
```

To build both `Rust-WPP-v0.6.0-Setup.exe` and `Rust-WPP-v0.6.0-win64-portable.zip` into `dist/`:

```powershell
.\scripts\build-dist.ps1
```

## Project Structure

- `src/main.rs`: Single-instance guard, tray loop, auto-pause monitor, on-demand UI lifecycle.
- `src/desktop.rs`: Win10/Win11 24H2+ Progman/WorkerW embedding, DXGI iGPU detection, Working Set trimming.
- `src/engine.rs`: Per-monitor / Clone / Span worker coordinator.
- `src/mpv_backend.rs`: Dynamic FFI loader for `libmpv-2.dll` with zero-copy D3D11VA & low-RAM tuning.
- `src/shader_backend.rs`: DX12-only `wgpu` renderer for WGSL shaders and images.
- `src/web_backend.rs`: WebView2 desktop host with custom HTTPS protocol and CDP input forwarding.
- `src/ui_host.rs`: Native Win32 dark-titlebar window hosting on-demand WebView2 gallery UI.
- `src/ipc.rs`: Localhost HTTP API, managed `library/` vault, thumbnail extraction, and Explorer reveal.
- `ui/index.html`: Gallery, Monitor map, Detail sheet, and Settings interface.
- `shaders/`: Built-in WGSL GPU shaders (`copper-dunes`, `alpine-mist`, `glass-waves`).
- `installer/rust-wpp.iss`: Inno Setup 6 Windows installer & clean uninstaller script.

## License

MIT License. See [LICENSE](LICENSE).

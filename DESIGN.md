# Auvela Wallpaper Design System (v2: Cinematic Ambient Gallery)

> Reading this as: desktop live wallpaper gallery for Windows 11 users, in an ambient cinematic darkroom language inspired by Apple TV / macOS Sequoia Aerial Gallery and Backdrop, dial `ENERGY 3 / RHYTHM 3 / MOTION 2`.

## 1. Visual Direction & Soul

v1 terasa terlalu kaku karena 3 kolom sempit dan `<canvas>` garis prosedural sederhana. v2 merombak total pengalaman menjadi **galeri sinematik penuh layar**:

- **Artwork menjadi bintang utama:** Tidak ada jepitan sidebar tebal + inspector permanen. Navigasi diringkas menjadi **floating top bar** tipis sehingga panggung hero dan grid 16:9 bernapas lega di seluruh lebar jendela.
- **Ambient Backdrop Adaptif (R-01, tujuan nyata):** Latar jendela menyerap rona warna hangat/dingin yang sangat lembut dari wallpaper yang sedang dipilih (seperti mode ambient TV modern), sehingga antarmuka terasa hidup dan menyatu dengan karya yang dipratinjau.
- **Slide-Over Detail Sheet:** Panel detail muncul halus dari kanan *hanya saat dibutuhkan* (klik `Atur & Detail`), menjaga tampilan utama tetap bersih, lapang, dan fokus pada visual.
- **Nama & identitas:** Wordmark teks `Auvela Wallpaper` dengan aksen **Burnt Rust / Copper** (`#E06D3E` dark / `#B3461C` light).

## 2. Color Tokens (WCAG 2.1 AA Verified)

### Dark Theme: Cinema Obsidian (Default)
Alasan default gelap (R-21): seperti ruang pameran fotografi/bioskop, antarmuka gelap mencegah kontras putih merusak persepsi warna wallpaper resolusi tinggi. Toggle tema terang tetap tersedia penuh (R-34).

| Token | Hex | Peran | Kontras Terverifikasi |
|---|---|---|---|
| `--bg-canvas` | `#0E0F12` | Dasar jendela | Base |
| `--bg-surface` | `#16181D` | Sheet, dialog, dropdown | Base |
| `--bg-elevated` | `#1F2229` | Hover, baris aktif | Base |
| `--border-hairline` | `rgba(255,255,255,0.09)` | Garis tepi halus | Dekoratif |
| `--border-control` | `#6E7380` | Garis kontrol interaktif | 3.63:1 di surface |
| `--text-primary` | `#F4F2EE` | Judul, label utama | >= 14.8:1 |
| `--text-secondary` | `#B0B2BA` | Metadata, subjudul | >= 7.4:1 |
| `--accent` | `#E06D3E` | Aksi utama (`#111214` teks) | 5.74:1 |
| `--accent-text` | `#EC8A5E` | Teks aktif, focus ring | >= 6.9:1 |

### Light Theme: Gallery Paper

| Token | Hex | Peran | Kontras Terverifikasi |
|---|---|---|---|
| `--bg-canvas` | `#F5F3EF` | Dasar kertas hangat | Base |
| `--bg-surface` | `#FFFFFF` | Sheet, dialog, dropdown | Base |
| `--bg-elevated` | `#EBE7E0` | Hover, baris aktif | Base |
| `--border-control` | `#7A766E` | Garis kontrol interaktif | 4.04:1 |
| `--text-primary` | `#18191C` | Judul, label utama | >= 15.4:1 |
| `--text-secondary` | `#52545B` | Metadata, subjudul | >= 6.5:1 |
| `--accent` | `#B3461C` | Aksi utama (teks `#FFFFFF`) | 5.51:1 |
| `--accent-text` | `#A84118` | Teks aktif, focus ring | >= 5.4:1 |

## 3. Typography (R-06)

- **UI & Editorial Hero:** `'Segoe UI Variable Display', 'Segoe UI Variable', 'Segoe UI', system-ui, sans-serif` (native Windows 11, tajam di layar DPI tinggi, judul hero `42px` tight tracking `-0.03em`).
- **Spesifikasi teknis:** `'Cascadia Mono', 'Consolas', monospace` dengan `tabular-nums` hanya untuk resolusi, FPS, dan ukuran layar.

## 4. Layout Rhythm & Dose Caps

- **Hero Sinematik Full-Bleed:** Aspect-ratio lebar di atas dengan *soft vignette scrim* di kiri bawah (memastikan kontras teks >= 8:1), menampilkan judul wallpaper aktif, spesifikasi singkat, aksi utama `Terapkan ke Desktop`, `Atur & Detail`, dan `Jeda / Putar` (Ken Burns gerak lambat halus).
- **Bar Filter Minimal:** Tab kategori bersih (`Semua`, `Favorit`, `Video`, `Web`, `Shader`), pencarian, urutkan, dan toggle Grid/Daftar.
- **Grid Galeri Lega:** 3 kolom di layar desktop (`gap: 24px`), thumbnail 16:9 dengan transisi zoom halus (`scale(1.03)`) saat hover/fokus, overlay cepat `Terapkan` & `Favorit` muncul saat interaksi, teks bersih di bawah thumbnail tanpa kotak bertumpuk.
- **Glassmorphism (R-10):** Dibatasi hanya pada **2 elemen**: floating top navigation bar dan slide-over detail sheet.
- **Ambient Glow (R-13):** Hanya 1 lapisan latar belakang ambient halus yang warnanya berubah dinamis mengikuti wallpaper aktif. Nol glow neon pada kartu/tombol/badge.
- **Motion (R-19 / R-39):** Efek zoom pelan (*slow Ken Burns drift*) pada hero sebagai simulasi live wallpaper, berhenti otomatis pada `prefers-reduced-motion: reduce` atau saat tombol `Jeda gerak` ditekan.

## 5. Assets

Artwork pratinjau di `design/assets/` (`kyoto-rain.jpg`, `basalt-coast.jpg`, `copper-dunes.jpg`, `alpine-mist.jpg`, `orbital-eclipse.jpg`, `glass-waves.jpg`) dibuat khusus untuk prototipe galeri ini tanpa watermark atau materi berhak cipta.

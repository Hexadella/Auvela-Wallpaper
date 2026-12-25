use crate::config::{
    app_data_dir, default_config, library_storage_dir, AppConfig, FitMode, WallpaperItem,
    WallpaperKind,
};
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const BACKUP_FORMAT: &str = "auvela-backup-v1";
const PACK_FORMAT: &str = "auvela-pack-v1";
const PORTABLE_LIB_PREFIX: &str = "__AUVELA_LIB__/";
const MAX_BACKUP_BYTES: u64 = 600 * 1024 * 1024;
const MAX_BACKUP_FILES: usize = 4096;
const MAX_PACK_THUMB_BYTES: u64 = 4 * 1024 * 1024;
const STREAM_BUF_BYTES: usize = 65_536;

fn default_pack_unit() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuvelaPackManifest {
    pub format: String,
    pub title: String,
    #[serde(default)]
    pub desc: String,
    pub kind: WallpaperKind,
    pub entry_file: String,
    #[serde(default = "default_pack_fit")]
    pub fit: FitMode,
    #[serde(default = "default_pack_unit")]
    pub speed: f32,
    #[serde(default)]
    pub volume: u32,
    #[serde(default)]
    pub shader_hue: f32,
    #[serde(default = "default_pack_unit")]
    pub shader_brightness: f32,
    #[serde(default = "default_pack_unit")]
    pub shader_intensity: f32,
    #[serde(default)]
    pub video_brightness: i32,
    #[serde(default)]
    pub video_contrast: i32,
    #[serde(default)]
    pub video_saturation: i32,
    #[serde(default)]
    pub ambient_a: String,
    #[serde(default)]
    pub ambient_b: String,
}

fn default_pack_fit() -> FitMode {
    FitMode::Cover
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupManifest {
    format: String,
    app_version: String,
    created_unix: u64,
    item_count: usize,
    managed_item_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupSummary {
    pub file_count: usize,
    pub total_bytes: u64,
    pub item_count: usize,
    pub path: String,
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct CentralDirEntry {
    name: String,
    method: u16,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_header_offset: u32,
}

/// Pure-Rust streaming ZIP writer (non-ZIP64, Store + Deflate, UTF-8 names) compatible with
/// `ipc::extract_zip_safely` and standard Windows Explorer / 7-Zip extractors.
pub struct ZipArchiveWriter {
    file: File,
    entries: Vec<CentralDirEntry>,
    total_uncomp_bytes: u64,
}

impl ZipArchiveWriter {
    pub fn create(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("Gagal membuat folder tujuan: {}", e))?;
            }
        }
        let file = File::create(path).map_err(|e| format!("Gagal membuat file backup .zip: {}", e))?;
        Ok(Self {
            file,
            entries: Vec::new(),
            total_uncomp_bytes: 0,
        })
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8], deflate: bool) -> Result<(), String> {
        let mut cursor = std::io::Cursor::new(data);
        self.add_reader(name, &mut cursor, deflate)
    }

    pub fn add_file(&mut self, name: &str, src_path: &Path) -> Result<(), String> {
        let meta = fs::symlink_metadata(src_path)
            .map_err(|e| format!("Gagal membaca metadata {}: {}", src_path.display(), e))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Ok(());
        }
        let deflate = should_deflate(src_path);
        let mut f = File::open(src_path)
            .map_err(|e| format!("Gagal membuka {}: {}", src_path.display(), e))?;
        self.add_reader(name, &mut f, deflate)
    }

    fn add_reader<R: Read>(
        &mut self,
        raw_name: &str,
        reader: &mut R,
        deflate: bool,
    ) -> Result<(), String> {
        if self.entries.len() >= MAX_BACKUP_FILES {
            return Err("Jumlah file backup melebihi batas aman 4096 file.".into());
        }
        let name = validate_zip_entry_name(raw_name)?;
        let name_bytes = name.as_bytes();
        if name_bytes.len() > u16::MAX as usize {
            return Err("Nama entry .zip terlalu panjang.".into());
        }

        let local_offset = self
            .file
            .stream_position()
            .map_err(|e| format!("Gagal membaca posisi .zip: {}", e))?;
        if local_offset >= u64::from(u32::MAX) {
            return Err("Ukuran arsip backup melebihi batas ZIP standar.".into());
        }

        let method: u16 = if deflate { 8 } else { 0 };
        let flags: u16 = 0x0800; // UTF-8 filename flag (no data descriptor)
        let mut lfh = [0u8; 30];
        lfh[0..4].copy_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        lfh[4..6].copy_from_slice(&20u16.to_le_bytes());
        lfh[6..8].copy_from_slice(&flags.to_le_bytes());
        lfh[8..10].copy_from_slice(&method.to_le_bytes());
        // CRC, comp_size, uncomp_size patched after streaming.
        lfh[26..28].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        self.file
            .write_all(&lfh)
            .and_then(|_| self.file.write_all(name_bytes))
            .map_err(|e| format!("Gagal menulis header .zip: {}", e))?;

        let data_start = self
            .file
            .stream_position()
            .map_err(|e| format!("Gagal membaca posisi data .zip: {}", e))?;

        let mut crc = Crc::new();
        let mut buf = [0u8; STREAM_BUF_BYTES];
        let mut uncomp_bytes = 0u64;

        if deflate {
            let mut enc = DeflateEncoder::new(&mut self.file, Compression::default());
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| format!("Gagal membaca file sumber backup: {}", e))?;
                if n == 0 {
                    break;
                }
                let chunk = &buf[..n];
                crc.update(chunk);
                uncomp_bytes = uncomp_bytes.saturating_add(n as u64);
                if self.total_uncomp_bytes.saturating_add(uncomp_bytes) > MAX_BACKUP_BYTES {
                    return Err("Total ukuran backup melebihi batas aman 600 MB.".into());
                }
                enc.write_all(chunk)
                    .map_err(|e| format!("Gagal mengompresi data backup: {}", e))?;
            }
            enc.finish()
                .map_err(|e| format!("Gagal menyelesaikan kompresi backup: {}", e))?;
        } else {
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| format!("Gagal membaca file sumber backup: {}", e))?;
                if n == 0 {
                    break;
                }
                let chunk = &buf[..n];
                crc.update(chunk);
                uncomp_bytes = uncomp_bytes.saturating_add(n as u64);
                if self.total_uncomp_bytes.saturating_add(uncomp_bytes) > MAX_BACKUP_BYTES {
                    return Err("Total ukuran backup melebihi batas aman 600 MB.".into());
                }
                self.file
                    .write_all(chunk)
                    .map_err(|e| format!("Gagal menulis data backup: {}", e))?;
            }
        }

        let data_end = self
            .file
            .stream_position()
            .map_err(|e| format!("Gagal membaca akhir data .zip: {}", e))?;
        let comp_bytes = data_end.saturating_sub(data_start);
        if comp_bytes >= u64::from(u32::MAX) || uncomp_bytes >= u64::from(u32::MAX) {
            return Err("File tunggal melebihi batas ukuran ZIP standar.".into());
        }

        let crc32 = crc.sum();
        let comp_u32 = comp_bytes as u32;
        let uncomp_u32 = uncomp_bytes as u32;

        // Patch CRC32 + sizes into Local File Header.
        self.file
            .seek(SeekFrom::Start(local_offset + 14))
            .map_err(|e| format!("Gagal memperbarui header .zip: {}", e))?;
        let mut patch = [0u8; 12];
        patch[0..4].copy_from_slice(&crc32.to_le_bytes());
        patch[4..8].copy_from_slice(&comp_u32.to_le_bytes());
        patch[8..12].copy_from_slice(&uncomp_u32.to_le_bytes());
        self.file
            .write_all(&patch)
            .map_err(|e| format!("Gagal menulis patch header .zip: {}", e))?;
        self.file
            .seek(SeekFrom::Start(data_end))
            .map_err(|e| format!("Gagal kembali ke akhir .zip: {}", e))?;

        self.total_uncomp_bytes = self.total_uncomp_bytes.saturating_add(uncomp_bytes);
        self.entries.push(CentralDirEntry {
            name,
            method,
            crc32,
            comp_size: comp_u32,
            uncomp_size: uncomp_u32,
            local_header_offset: local_offset as u32,
        });
        Ok(())
    }

    pub fn finish(mut self) -> Result<(usize, u64), String> {
        let cd_offset = self
            .file
            .stream_position()
            .map_err(|e| format!("Gagal membaca posisi Central Directory: {}", e))?;
        if cd_offset >= u64::from(u32::MAX) || self.entries.len() > u16::MAX as usize {
            return Err("Arsip backup melebihi batas ZIP standar.".into());
        }

        let mut cd_size = 0u64;
        for e in &self.entries {
            let name_bytes = e.name.as_bytes();
            let mut hdr = [0u8; 46];
            hdr[0..4].copy_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            hdr[4..6].copy_from_slice(&20u16.to_le_bytes()); // version made by (DOS/FAT)
            hdr[6..8].copy_from_slice(&20u16.to_le_bytes()); // version needed
            hdr[8..10].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
            hdr[10..12].copy_from_slice(&e.method.to_le_bytes());
            hdr[16..20].copy_from_slice(&e.crc32.to_le_bytes());
            hdr[20..24].copy_from_slice(&e.comp_size.to_le_bytes());
            hdr[24..28].copy_from_slice(&e.uncomp_size.to_le_bytes());
            hdr[28..30].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            hdr[42..46].copy_from_slice(&e.local_header_offset.to_le_bytes());
            self.file
                .write_all(&hdr)
                .and_then(|_| self.file.write_all(name_bytes))
                .map_err(|err| format!("Gagal menulis Central Directory: {}", err))?;
            cd_size = cd_size.saturating_add(46 + name_bytes.len() as u64);
        }
        if cd_size >= u64::from(u32::MAX) {
            return Err("Central Directory .zip terlalu besar.".into());
        }

        let count = self.entries.len() as u16;
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        eocd[8..10].copy_from_slice(&count.to_le_bytes());
        eocd[10..12].copy_from_slice(&count.to_le_bytes());
        eocd[12..16].copy_from_slice(&(cd_size as u32).to_le_bytes());
        eocd[16..20].copy_from_slice(&(cd_offset as u32).to_le_bytes());
        self.file
            .write_all(&eocd)
            .and_then(|_| self.file.flush())
            .map_err(|e| format!("Gagal menulis EOCD .zip: {}", e))?;

        let final_len = self
            .file
            .stream_position()
            .unwrap_or(self.total_uncomp_bytes);
        Ok((self.entries.len(), final_len))
    }
}

fn should_deflate(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    !matches!(
        ext.as_str(),
        "mp4" | "webm" | "mkv" | "mov" | "avi" | "m4v" | "jpg" | "jpeg" | "png" | "webp" | "gif"
            | "avif" | "heic" | "zip" | "pkg" | "gz" | "7z" | "mp3" | "ogg" | "aac"
    )
}

fn validate_zip_entry_name(raw: &str) -> Result<String, String> {
    let norm = raw.replace('\\', "/");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.contains(':')
        || norm.contains('\0')
        || norm.ends_with('/')
    {
        return Err(format!("Nama entry backup tidak valid: {}", raw));
    }
    let mut parts = Vec::new();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(p) => {
                let s = p
                    .to_str()
                    .ok_or_else(|| "Nama file tidak valid UTF-8.".to_string())?;
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Path entry backup berbahaya: {}", raw));
            }
        }
    }
    if parts.is_empty() {
        return Err("Nama entry backup kosong.".into());
    }
    Ok(parts.join("/"))
}

fn strip_prefix_ci(path: &str, base: &Path) -> Option<String> {
    let norm_path = path.replace('/', "\\");
    let norm_base = base
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    if norm_base.is_empty() {
        return None;
    }
    let p_low = norm_path.to_ascii_lowercase();
    let b_low = norm_base.to_ascii_lowercase();
    if p_low == b_low {
        return Some(String::new());
    }
    let prefix = format!("{}\\", b_low);
    if p_low.starts_with(&prefix) {
        Some(norm_path[norm_base.len() + 1..].replace('\\', "/"))
    } else {
        None
    }
}

fn safe_join_rel(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let norm = rel.replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') || norm.contains(':') || norm.contains('\0') {
        return Err("Path relatif backup tidak valid.".into());
    }
    let mut out = base.to_path_buf();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Path backup mengandung traversal (..).".into());
            }
        }
    }
    Ok(out)
}

fn add_dir_recursive_to_zip(
    writer: &mut ZipArchiveWriter,
    src_dir: &Path,
    zip_prefix: &str,
) -> Result<(), String> {
    if !src_dir.is_dir() {
        return Ok(());
    }
    let mut stack = vec![(src_dir.to_path_buf(), zip_prefix.to_string())];
    while let Some((cur_dir, cur_prefix)) = stack.pop() {
        let entries = fs::read_dir(&cur_dir)
            .map_err(|e| format!("Gagal membaca folder {}: {}", cur_dir.display(), e))?;
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            let Ok(meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let entry_name = if cur_prefix.is_empty() {
                name.to_string()
            } else {
                format!("{}/{}", cur_prefix, name)
            };
            if meta.is_dir() {
                stack.push((child, entry_name));
            } else if meta.is_file() {
                writer.add_file(&entry_name, &child)?;
            }
        }
    }
    Ok(())
}

fn copy_staged_dir_safely(src_dir: &Path, dst_dir: &Path) -> Result<(), String> {
    if !src_dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst_dir).map_err(|e| format!("Gagal membuat folder {}: {}", dst_dir.display(), e))?;
    let canon_dst = fs::canonicalize(dst_dir).map_err(|e| e.to_string())?;
    let mut stack = vec![(src_dir.to_path_buf(), canon_dst.clone())];
    while let Some((s, d)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&s) else {
            continue;
        };
        for entry in entries.flatten() {
            let sp = entry.path();
            let Ok(meta) = fs::symlink_metadata(&sp) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let dp = d.join(entry.file_name());
            if meta.is_dir() {
                fs::create_dir_all(&dp).map_err(|e| e.to_string())?;
                let canon_sub = fs::canonicalize(&dp).map_err(|e| e.to_string())?;
                if !canon_sub.starts_with(&canon_dst) {
                    return Err("Path restore keluar dari folder target.".into());
                }
                stack.push((sp, canon_sub));
            } else if meta.is_file() {
                fs::copy(&sp, &dp)
                    .map_err(|e| format!("Gagal menyalin file restore {}: {}", dp.display(), e))?;
            }
        }
    }
    Ok(())
}

/// Exports settings, thumbnails, and managed library wallpapers into a portable `.zip` archive.
pub fn export_backup_zip(cfg: &AppConfig, dest_zip: &Path) -> Result<BackupSummary, String> {
    let app_dir = app_data_dir();
    let lib_dir = library_storage_dir();
    export_backup_with_dirs(cfg, &app_dir, &lib_dir, dest_zip)
}

fn export_backup_with_dirs(
    cfg: &AppConfig,
    app_dir: &Path,
    lib_dir: &Path,
    dest_zip: &Path,
) -> Result<BackupSummary, String> {
    let mut portable_cfg = cfg.clone();
    let mut managed_dirs_to_pack: Vec<(String, PathBuf)> = Vec::new();
    let mut managed_count = 0usize;

    for item in &mut portable_cfg.items {
        if let Some(ref mdir) = item.managed_dir {
            let mpath = PathBuf::from(mdir);
            if let Some(rel_dir) = strip_prefix_ci(mdir, lib_dir) {
                if !rel_dir.is_empty() {
                    managed_count += 1;
                    if let Some(rel_src) = strip_prefix_ci(&item.source_path, lib_dir) {
                        item.source_path = format!("{}{}", PORTABLE_LIB_PREFIX, rel_src);
                    }
                    item.managed_dir = Some(format!("{}{}", PORTABLE_LIB_PREFIX, rel_dir));
                    if mpath.is_dir() {
                        managed_dirs_to_pack.push((format!("library/{}", rel_dir), mpath));
                    }
                }
            }
        }
    }

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let manifest = BackupManifest {
        format: BACKUP_FORMAT.to_string(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        created_unix: now_unix,
        item_count: portable_cfg.items.len(),
        managed_item_count: managed_count,
    };

    let tmp_zip = dest_zip.with_extension("zip.tmp");
    let build_res: Result<(usize, u64), String> = (|| {
        let mut writer = ZipArchiveWriter::create(&tmp_zip)?;
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| format!("Gagal serialisasi manifest backup: {}", e))?;
        writer.add_bytes("manifest.json", &manifest_bytes, true)?;

        let cfg_bytes = serde_json::to_vec_pretty(&portable_cfg)
            .map_err(|e| format!("Gagal serialisasi config.json: {}", e))?;
        writer.add_bytes("config.json", &cfg_bytes, true)?;

        let thumbs_dir = app_dir.join("thumbs");
        if thumbs_dir.is_dir() {
            add_dir_recursive_to_zip(&mut writer, &thumbs_dir, "thumbs")?;
        }

        for (prefix, dir_path) in &managed_dirs_to_pack {
            add_dir_recursive_to_zip(&mut writer, dir_path, prefix)?;
        }

        writer.finish()
    })();

    let (file_count, total_bytes) = match build_res {
        Ok(res) => res,
        Err(e) => {
            let _ = fs::remove_file(&tmp_zip);
            return Err(e);
        }
    };

    fs::rename(&tmp_zip, dest_zip)
        .or_else(|_| {
            let r = fs::copy(&tmp_zip, dest_zip).map(|_| ());
            let _ = fs::remove_file(&tmp_zip);
            r
        })
        .map_err(|e| format!("Gagal menyimpan file backup akhir: {}", e))?;

    Ok(BackupSummary {
        file_count,
        total_bytes,
        item_count: portable_cfg.items.len(),
        path: dest_zip.to_string_lossy().into_owned(),
    })
}

/// Restores settings, thumbnails, and managed library wallpapers from a `.zip` backup after
/// validating it through `ipc::extract_zip_safely`.
pub fn restore_backup_zip(
    src_zip: &Path,
    project_root: &Path,
) -> Result<(AppConfig, BackupSummary), String> {
    let app_dir = app_data_dir();
    let lib_dir = library_storage_dir();
    restore_backup_with_dirs(src_zip, project_root, &app_dir, &lib_dir)
}

fn restore_backup_with_dirs(
    src_zip: &Path,
    project_root: &Path,
    app_dir: &Path,
    lib_dir: &Path,
) -> Result<(AppConfig, BackupSummary), String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = std::env::temp_dir().join(format!(
        "auvela-restore-{}-{}",
        std::process::id(),
        stamp
    ));
    let _guard = TempDirGuard(staging.clone());

    crate::ipc::extract_zip_safely(src_zip, &staging)?;

    let manifest_raw = fs::read_to_string(staging.join("manifest.json"))
        .map_err(|_| "File .zip bukan backup Auvela Wallpaper (manifest.json tidak ditemukan).".to_string())?;
    let manifest: BackupManifest = serde_json::from_str(&manifest_raw)
        .map_err(|_| "manifest.json di dalam backup tidak valid.".to_string())?;
    if manifest.format != BACKUP_FORMAT {
        return Err(format!("Format backup tidak didukung: {}", manifest.format));
    }

    let cfg_raw = fs::read_to_string(staging.join("config.json"))
        .map_err(|_| "config.json tidak ditemukan di dalam backup.".to_string())?;
    let mut cfg: AppConfig = serde_json::from_str(&cfg_raw)
        .map_err(|e| format!("config.json di dalam backup rusak: {}", e))?;

    // Validate all item IDs and rewrite portable library paths before touching destination disk.
    let defaults = default_config(project_root);
    let default_paths: HashMap<String, String> = defaults
        .items
        .into_iter()
        .map(|it| (it.id, it.source_path))
        .collect();

    for item in &mut cfg.items {
        if item.id.is_empty()
            || item.id.contains("..")
            || item.id.contains('/')
            || item.id.contains('\\')
            || item.id.contains(':')
        {
            return Err(format!("ID wallpaper tidak valid di dalam backup: {}", item.id));
        }
        if let Some(rel) = item.source_path.strip_prefix(PORTABLE_LIB_PREFIX) {
            let resolved = safe_join_rel(lib_dir, rel)?;
            item.source_path = resolved.to_string_lossy().into_owned();
        }
        if let Some(mdir) = item.managed_dir.clone() {
            if let Some(rel) = mdir.strip_prefix(PORTABLE_LIB_PREFIX) {
                let resolved = safe_join_rel(lib_dir, rel)?;
                item.managed_dir = Some(resolved.to_string_lossy().into_owned());
            }
        }
        if item.builtin {
            if let Some(fresh) = default_paths.get(&item.id) {
                item.source_path = fresh.clone();
            }
        }
    }

    let valid_ids: std::collections::HashSet<&str> =
        cfg.items.iter().map(|i| i.id.as_str()).collect();
    cfg.assignments
        .retain(|_, item_id| valid_ids.contains(item_id.as_str()));

    // Copy thumbnails and library items into active directories.
    let staged_thumbs = staging.join("thumbs");
    if staged_thumbs.is_dir() {
        copy_staged_dir_safely(&staged_thumbs, &app_dir.join("thumbs"))?;
    }
    let staged_lib = staging.join("library");
    if staged_lib.is_dir() {
        copy_staged_dir_safely(&staged_lib, lib_dir)?;
    }

    let zip_len = fs::metadata(src_zip).map(|m| m.len()).unwrap_or(0);
    let summary = BackupSummary {
        file_count: manifest.managed_item_count,
        total_bytes: zip_len,
        item_count: cfg.items.len(),
        path: src_zip.to_string_lossy().into_owned(),
    };
    Ok((cfg, summary))
}

fn resolve_item_thumb_file(item: &WallpaperItem, project_root: &Path, app_dir: &Path) -> Option<PathBuf> {
    if let Some(rel) = item.thumb.strip_prefix("/thumbs/") {
        if !rel.contains("..") && !rel.contains('/') && !rel.contains('\\') && !rel.contains(':') {
            let p = app_dir.join("thumbs").join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(rel) = item.thumb.strip_prefix("/assets/") {
        if !rel.contains("..") && !rel.contains('\\') && !rel.contains(':') {
            let p = project_root.join("design").join("assets").join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn is_valid_image_magic(bytes: &[u8]) -> bool {
    (bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF])
        || (bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// Exports a single wallpaper + its presets + thumbnail as a shareable `.auvela` community pack.
pub fn export_auvela_pack(
    item: &WallpaperItem,
    project_root: &Path,
    dest_path: &Path,
) -> Result<BackupSummary, String> {
    let app_dir = app_data_dir();
    export_auvela_pack_with_dirs(item, project_root, &app_dir, dest_path)
}

fn export_auvela_pack_with_dirs(
    item: &WallpaperItem,
    project_root: &Path,
    app_dir: &Path,
    dest_path: &Path,
) -> Result<BackupSummary, String> {
    let lower_src = item.source_path.to_ascii_lowercase();
    if lower_src.starts_with("http://") || lower_src.starts_with("https://") {
        return Err("Wallpaper URL online tidak bisa diekspor ke paket .auvela.".into());
    }
    let src_path = PathBuf::from(&item.source_path);
    if !src_path.is_file() {
        return Err("File sumber wallpaper tidak ditemukan di disk.".into());
    }

    let tmp_path = dest_path.with_extension("auvela.tmp");
    let build_res: Result<(usize, u64), String> = (|| {
        let mut writer = ZipArchiveWriter::create(&tmp_path)?;

        let entry_file = if item.kind == WallpaperKind::Web {
            if let Some(ref mdir) = item.managed_dir {
                let mp = PathBuf::from(mdir);
                if mp.is_dir() {
                    if let Some(rel) = strip_prefix_ci(&item.source_path, &mp) {
                        add_dir_recursive_to_zip(&mut writer, &mp, "content")?;
                        rel
                    } else {
                        let fname = src_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("index.html")
                            .to_string();
                        writer.add_file(&format!("content/{}", fname), &src_path)?;
                        fname
                    }
                } else {
                    let fname = src_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("index.html")
                        .to_string();
                    writer.add_file(&format!("content/{}", fname), &src_path)?;
                    fname
                }
            } else {
                let fname = src_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("index.html")
                    .to_string();
                writer.add_file(&format!("content/{}", fname), &src_path)?;
                fname
            }
        } else {
            let fname = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| "Nama file sumber tidak valid.".to_string())?
                .to_string();
            writer.add_file(&format!("content/{}", fname), &src_path)?;
            fname
        };

        if let Some(thumb_src) = resolve_item_thumb_file(item, project_root, app_dir) {
            writer.add_file("thumb.jpg", &thumb_src)?;
        }

        let manifest = AuvelaPackManifest {
            format: PACK_FORMAT.to_string(),
            title: item.title.clone(),
            desc: item.desc.clone(),
            kind: item.kind.clone(),
            entry_file,
            fit: item.fit.clone(),
            speed: item.speed.clamp(0.25, 2.0),
            volume: item.volume.min(100),
            shader_hue: item.shader_hue.clamp(-180.0, 180.0),
            shader_brightness: item.shader_brightness.clamp(0.3, 1.7),
            shader_intensity: item.shader_intensity.clamp(0.0, 2.0),
            video_brightness: item.video_brightness.clamp(-100, 100),
            video_contrast: item.video_contrast.clamp(-100, 100),
            video_saturation: item.video_saturation.clamp(-100, 100),
            ambient_a: item.ambient_a.clone(),
            ambient_b: item.ambient_b.clone(),
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| format!("Gagal serialisasi auvela-pack.json: {}", e))?;
        writer.add_bytes("auvela-pack.json", &manifest_bytes, true)?;
        writer.finish()
    })();

    let (file_count, total_bytes) = match build_res {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    };

    fs::rename(&tmp_path, dest_path)
        .or_else(|_| {
            let r = fs::copy(&tmp_path, dest_path).map(|_| ());
            let _ = fs::remove_file(&tmp_path);
            r
        })
        .map_err(|e| format!("Gagal menyimpan paket .auvela: {}", e))?;

    Ok(BackupSummary {
        file_count,
        total_bytes,
        item_count: 1,
        path: dest_path.to_string_lossy().into_owned(),
    })
}

/// Imports a `.auvela` community pack into `vault_dir` using `ipc::extract_zip_safely` and
/// returns the hydrated `WallpaperItem` preserving author presets.
pub fn import_auvela_pack(
    pack_path: &Path,
    id: &str,
    vault_dir: &Path,
    next_order: u64,
) -> Result<WallpaperItem, String> {
    let app_dir = app_data_dir();
    import_auvela_pack_with_dirs(pack_path, id, vault_dir, &app_dir, next_order)
}

fn import_auvela_pack_with_dirs(
    pack_path: &Path,
    id: &str,
    vault_dir: &Path,
    app_dir: &Path,
    next_order: u64,
) -> Result<WallpaperItem, String> {
    crate::ipc::extract_zip_safely(pack_path, vault_dir)?;

    let res: Result<WallpaperItem, String> = (|| {
        let manifest_raw = fs::read_to_string(vault_dir.join("auvela-pack.json")).map_err(|_| {
            "File .auvela tidak valid (auvela-pack.json tidak ditemukan).".to_string()
        })?;
        let manifest: AuvelaPackManifest = serde_json::from_str(&manifest_raw)
            .map_err(|e| format!("Manifest .auvela rusak: {}", e))?;
        if manifest.format != PACK_FORMAT {
            return Err(format!("Format paket .auvela tidak didukung: {}", manifest.format));
        }

        let content_root = vault_dir.join("content");
        let canon_content = fs::canonicalize(&content_root)
            .map_err(|_| "Folder content/ tidak ditemukan di dalam paket .auvela.".to_string())?;
        let candidate = safe_join_rel(&content_root, &manifest.entry_file)?;
        let canon_entry = fs::canonicalize(&candidate)
            .map_err(|_| "File entry wallpaper tidak ditemukan di dalam paket .auvela.".to_string())?;
        if !canon_entry.starts_with(&canon_content) || !canon_entry.is_file() {
            return Err("Path entry di dalam paket .auvela tidak aman.".into());
        }

        let ext = canon_entry
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let allowed_ext = matches!(
            ext.as_str(),
            "mp4" | "webm" | "mkv" | "mov" | "avi" | "m4v" | "wmv" | "flv" | "ts" | "m2ts"
                | "ogv" | "gif" | "apng" | "html" | "htm" | "wgsl" | "jpg" | "jpeg" | "png"
                | "webp" | "bmp" | "tif" | "tiff" | "avif" | "heic"
        );
        if !allowed_ext {
            return Err(format!("Ekstensi entry .{} tidak diizinkan di dalam paket .auvela.", ext));
        }

        let mut thumb = match manifest.kind {
            WallpaperKind::Video => "/assets/kyoto-rain.jpg".to_string(),
            WallpaperKind::Web => "/assets/orbital-eclipse.jpg".to_string(),
            WallpaperKind::Shader => "/assets/copper-dunes.jpg".to_string(),
            WallpaperKind::Image => "/assets/basalt-coast.jpg".to_string(),
        };

        let packed_thumb = vault_dir.join("thumb.jpg");
        if let Ok(meta) = fs::symlink_metadata(&packed_thumb) {
            if !meta.file_type().is_symlink()
                && meta.is_file()
                && meta.len() <= MAX_PACK_THUMB_BYTES
            {
                if let Ok(bytes) = fs::read(&packed_thumb) {
                    if is_valid_image_magic(&bytes) {
                        let thumbs_dir = app_dir.join("thumbs");
                        let _ = fs::create_dir_all(&thumbs_dir);
                        let dst_thumb = thumbs_dir.join(format!("{}.jpg", id));
                        if fs::write(&dst_thumb, &bytes).is_ok() {
                            thumb = format!("/thumbs/{}.jpg", id);
                        }
                    }
                }
            }
        }

        let title = manifest.title.trim();
        let title = if title.is_empty() {
            "Auvela Pack".to_string()
        } else {
            title.chars().take(80).collect()
        };
        let desc: String = manifest.desc.trim().chars().take(240).collect();
        let res_label = match manifest.kind {
            WallpaperKind::Video => "Pack Video",
            WallpaperKind::Web => "Pack HTML",
            WallpaperKind::Shader => "Pack WGSL",
            WallpaperKind::Image => "Pack Image",
        };
        let ambient_a = if manifest.ambient_a.is_empty() {
            "rgba(216, 108, 62, 0.24)".to_string()
        } else {
            manifest.ambient_a
        };
        let ambient_b = if manifest.ambient_b.is_empty() {
            "rgba(56, 72, 96, 0.24)".to_string()
        } else {
            manifest.ambient_b
        };

        Ok(WallpaperItem {
            id: id.to_string(),
            title,
            desc,
            kind: manifest.kind,
            source_path: candidate.to_string_lossy().into_owned(),
            thumb,
            res: res_label.into(),
            res_rank: 3,
            fps: 60,
            ratio: "16:9".into(),
            added_order: next_order,
            fav: false,
            fit: manifest.fit,
            speed: if manifest.speed.is_finite() {
                manifest.speed.clamp(0.25, 2.0)
            } else {
                1.0
            },
            volume: manifest.volume.min(100),
            ambient_a,
            ambient_b,
            managed_dir: Some(vault_dir.to_string_lossy().into_owned()),
            builtin: false,
            shader_hue: if manifest.shader_hue.is_finite() {
                manifest.shader_hue.clamp(-180.0, 180.0)
            } else {
                0.0
            },
            shader_brightness: if manifest.shader_brightness.is_finite() {
                manifest.shader_brightness.clamp(0.3, 1.7)
            } else {
                1.0
            },
            shader_intensity: if manifest.shader_intensity.is_finite() {
                manifest.shader_intensity.clamp(0.0, 2.0)
            } else {
                1.0
            },
            video_brightness: manifest.video_brightness.clamp(-100, 100),
            video_contrast: manifest.video_contrast.clamp(-100, 100),
            video_saturation: manifest.video_saturation.clamp(-100, 100),
        })
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(vault_dir);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{FitMode, WallpaperItem, WallpaperKind};

    #[test]
    fn backup_export_and_restore_roundtrip_rewrites_paths_across_machines() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("auvela_backup_test_{}", stamp));
        let _guard = TempDirGuard(root.clone());

        let src_app = root.join("pc_a_appdata");
        let src_lib = root.join("pc_a_library");
        let dst_app = root.join("pc_b_appdata");
        let dst_lib = root.join("pc_b_library");
        fs::create_dir_all(src_app.join("thumbs")).expect("thumbs");
        fs::create_dir_all(src_lib.join("local-99")).expect("lib");
        fs::write(src_app.join("thumbs").join("local-99.jpg"), b"\xFF\xD8\xFFthumb").expect("w1");
        fs::write(src_lib.join("local-99").join("loop.mp4"), b"fake-mp4-video-stream").expect("w2");

        let mut cfg = default_config(&root);
        cfg.settings.language = "id".into();
        cfg.settings.pause_per_monitor = true;
        cfg.items.insert(
            0,
            WallpaperItem {
                id: "local-99".into(),
                title: "My Loop".into(),
                desc: "Test".into(),
                kind: WallpaperKind::Video,
                source_path: src_lib
                    .join("local-99")
                    .join("loop.mp4")
                    .to_string_lossy()
                    .into_owned(),
                thumb: "/thumbs/local-99.jpg".into(),
                res: "1080p".into(),
                res_rank: 3,
                fps: 60,
                ratio: "16:9".into(),
                added_order: 99,
                fav: true,
                fit: FitMode::Cover,
                speed: 1.0,
                volume: 0,
                ambient_a: "rgba(0,0,0,0)".into(),
                ambient_b: "rgba(0,0,0,0)".into(),
                managed_dir: Some(src_lib.join("local-99").to_string_lossy().into_owned()),
                builtin: false,
                shader_hue: 0.0,
                shader_brightness: 1.0,
                shader_intensity: 1.0,
                video_brightness: 0,
                video_contrast: 0,
                video_saturation: 0,
            },
        );
        cfg.assignments.insert("mon-1".into(), "local-99".into());

        let backup_zip = root.join("auvela-backup.zip");
        let exported = export_backup_with_dirs(&cfg, &src_app, &src_lib, &backup_zip)
            .expect("export backup");
        assert!(backup_zip.is_file());
        assert!(exported.file_count >= 4);

        let (restored_cfg, _summary) =
            restore_backup_with_dirs(&backup_zip, &root, &dst_app, &dst_lib)
                .expect("restore backup");
        assert_eq!(restored_cfg.settings.language, "id");
        assert!(restored_cfg.settings.pause_per_monitor);
        assert_eq!(
            restored_cfg.assignments.get("mon-1").map(String::as_str),
            Some("local-99")
        );

        let restored_item = restored_cfg
            .items
            .iter()
            .find(|i| i.id == "local-99")
            .expect("restored item");
        assert_eq!(
            Path::new(&restored_item.source_path),
            dst_lib.join("local-99").join("loop.mp4")
        );
        assert_eq!(
            restored_item.managed_dir.as_deref().map(Path::new),
            Some(dst_lib.join("local-99").as_path())
        );
        assert_eq!(
            fs::read(dst_lib.join("local-99").join("loop.mp4")).expect("read video"),
            b"fake-mp4-video-stream"
        );
        assert_eq!(
            fs::read(dst_app.join("thumbs").join("local-99.jpg")).expect("read thumb"),
            b"\xFF\xD8\xFFthumb"
        );
    }

    #[test]
    fn restore_rejects_non_backup_zip_without_manifest() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("auvela_bad_backup_{}", stamp));
        let _guard = TempDirGuard(root.clone());
        fs::create_dir_all(&root).expect("mkdir");

        let zip_path = root.join("random.zip");
        let mut writer = ZipArchiveWriter::create(&zip_path).expect("create");
        writer.add_bytes("hello.txt", b"not a backup", true).expect("add");
        writer.finish().expect("finish");

        let err = restore_backup_with_dirs(&zip_path, &root, &root.join("a"), &root.join("l"))
            .expect_err("must reject missing manifest");
        assert!(err.contains("manifest.json"));
    }

    #[test]
    fn auvela_pack_export_and_import_preserves_media_thumb_and_presets() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("auvela_pack_test_{}", stamp));
        let _guard = TempDirGuard(root.clone());

        let app_a = root.join("app_a");
        let app_b = root.join("app_b");
        fs::create_dir_all(app_a.join("thumbs")).expect("thumbs");
        let shader_src = root.join("neon-ember.wgsl");
        fs::write(&shader_src, b"// test wgsl shader").expect("wgsl");
        fs::write(app_a.join("thumbs").join("sh-1.jpg"), b"\xFF\xD8\xFFfake-jpg").expect("thumb");

        let item = WallpaperItem {
            id: "sh-1".into(),
            title: "Neon Ember Pack".into(),
            desc: "Custom community shader".into(),
            kind: WallpaperKind::Shader,
            source_path: shader_src.to_string_lossy().into_owned(),
            thumb: "/thumbs/sh-1.jpg".into(),
            res: "Native GPU".into(),
            res_rank: 4,
            fps: 60,
            ratio: "16:9".into(),
            added_order: 1,
            fav: false,
            fit: FitMode::Contain,
            speed: 1.5,
            volume: 0,
            ambient_a: "rgba(10, 20, 30, 0.4)".into(),
            ambient_b: "rgba(40, 50, 60, 0.4)".into(),
            managed_dir: None,
            builtin: false,
            shader_hue: 120.0,
            shader_brightness: 1.25,
            shader_intensity: 1.6,
            video_brightness: -20,
            video_contrast: 10,
            video_saturation: -15,
        };

        let pack_file = root.join("neon-ember.auvela");
        export_auvela_pack_with_dirs(&item, &root, &app_a, &pack_file).expect("export pack");
        assert!(pack_file.is_file());

        let vault_b = root.join("vault_b");
        let imported = import_auvela_pack_with_dirs(&pack_file, "local-77", &vault_b, &app_b, 42)
            .expect("import pack");
        assert_eq!(imported.title, "Neon Ember Pack");
        assert_eq!(imported.kind, WallpaperKind::Shader);
        assert_eq!(imported.fit, FitMode::Contain);
        assert!((imported.speed - 1.5).abs() < 0.01);
        assert!((imported.shader_hue - 120.0).abs() < 0.01);
        assert!((imported.shader_brightness - 1.25).abs() < 0.01);
        assert!((imported.shader_intensity - 1.6).abs() < 0.01);
        assert_eq!(imported.video_brightness, -20);
        assert_eq!(imported.video_contrast, 10);
        assert_eq!(imported.video_saturation, -15);
        assert_eq!(imported.thumb, "/thumbs/local-77.jpg");
        assert!(Path::new(&imported.source_path).is_file());
        assert!(app_b.join("thumbs").join("local-77.jpg").is_file());
    }
}

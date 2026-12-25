use crate::config::{
    app_data_dir, default_config, library_storage_dir, AppConfig,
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
const PORTABLE_LIB_PREFIX: &str = "__AUVELA_LIB__/";
const MAX_BACKUP_BYTES: u64 = 600 * 1024 * 1024;
const MAX_BACKUP_FILES: usize = 4096;
const STREAM_BUF_BYTES: usize = 65_536;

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
}

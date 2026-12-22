use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAX_PKG_ENTRIES: usize = 4096;
const MAX_PKG_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

struct PkgEntry {
    rel_path: String,
    offset: u64,
    size: u64,
}

fn read_u32_le(f: &mut File) -> Result<u32, String> {
    let mut b = [0u8; 4];
    f.read_exact(&mut b).map_err(|e| format!("Invalid .pkg header: {}", e))?;
    Ok(u32::from_le_bytes(b))
}

fn read_len_string(f: &mut File, max_len: usize) -> Result<String, String> {
    let len = read_u32_le(f)? as usize;
    if len == 0 || len > max_len {
        return Err("Invalid string length in .pkg archive.".into());
    }
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).map_err(|e| format!("Unexpected EOF in .pkg: {}", e))?;
    String::from_utf8(buf).map_err(|_| "Invalid UTF-8 entry name in .pkg.".into())
}

/// Unpacks a Wallpaper Engine PKGV archive into `dest_dir` and returns the best runnable entry file.
pub fn unpack_pkg_to_dir(pkg_path: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let mut file = File::open(pkg_path).map_err(|e| format!("Failed opening .pkg: {}", e))?;
    let magic = read_len_string(&mut file, 32)?;
    if !magic.starts_with("PKGV") {
        return Err(format!("Unsupported .pkg header '{}'. Expected PKGV archive.", magic));
    }

    let entry_count = read_u32_le(&mut file)? as usize;
    if entry_count == 0 || entry_count > MAX_PKG_ENTRIES {
        return Err(format!("Invalid .pkg entry count: {}", entry_count));
    }

    let mut entries = Vec::with_capacity(entry_count);
    for _ in 0..entry_count {
        let rel = read_len_string(&mut file, 512)?;
        let offset = u64::from(read_u32_le(&mut file)?);
        let size = u64::from(read_u32_le(&mut file)?);
        entries.push(PkgEntry {
            rel_path: rel,
            offset,
            size,
        });
    }

    let data_base = file.stream_position().map_err(|e| e.to_string())?;
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    let mut total_written = 0u64;
    let mut best_html: Option<PathBuf> = None;
    let mut best_video: Option<(u64, PathBuf)> = None;
    let mut best_image: Option<(u64, PathBuf)> = None;

    for e in entries {
        let norm = e.rel_path.replace('\\', "/");
        if norm.is_empty()
            || norm.starts_with('/')
            || norm.contains("..")
            || norm.contains(':')
        {
            continue;
        }
        total_written = total_written.saturating_add(e.size);
        if total_written > MAX_PKG_TOTAL_BYTES {
            return Err("Unpacked .pkg exceeds 512 MB safety limit.".into());
        }

        let out_path = dest_dir.join(&norm);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }

        file.seek(SeekFrom::Start(data_base.saturating_add(e.offset)))
            .map_err(|err| err.to_string())?;
        let mut buf = vec![0u8; e.size as usize];
        file.read_exact(&mut buf)
            .map_err(|err| format!("Corrupt .pkg payload ({}): {}", norm, err))?;
        fs::write(&out_path, &buf).map_err(|err| err.to_string())?;

        let ext = out_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        match ext.as_str() {
            "html" | "htm" => {
                let is_index = out_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case("index.html"))
                    .unwrap_or(false);
                if best_html.is_none() || is_index {
                    best_html = Some(out_path);
                }
            }
            "mp4" | "webm" | "mkv" | "mov" | "gif" => {
                if best_video.as_ref().map(|b| e.size > b.0).unwrap_or(true) {
                    best_video = Some((e.size, out_path));
                }
            }
            "jpg" | "jpeg" | "png" | "webp" => {
                if best_image.as_ref().map(|b| e.size > b.0).unwrap_or(true) {
                    best_image = Some((e.size, out_path));
                }
            }
            _ => {}
        }
    }

    if let Some(html) = best_html {
        return Ok(html);
    }
    if let Some((_, vid)) = best_video {
        return Ok(vid);
    }
    if let Some((_, img)) = best_image {
        return Ok(img);
    }

    Err("Unpacked .pkg contains only compiled scene assets (.tex) with no runnable HTML, video, or standard image.".into())
}

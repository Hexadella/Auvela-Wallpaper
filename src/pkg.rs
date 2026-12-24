use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

const MAX_PKG_ENTRIES: usize = 4096;
const MAX_PKG_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const STREAM_BUF_BYTES: usize = 64 * 1024;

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
    let file_len = file
        .metadata()
        .map_err(|e| format!("Failed reading .pkg metadata: {}", e))?
        .len();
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

    // Validate all entry paths, bounds against physical file size, and total unpacked size before writing.
    let mut validated: Vec<(PathBuf, u64, u64)> = Vec::with_capacity(entries.len());
    let mut total_planned = 0u64;
    for e in &entries {
        let norm = e.rel_path.replace('\\', "/");
        if norm.is_empty()
            || norm.starts_with('/')
            || norm.contains(':')
            || norm.contains('\0')
        {
            return Err("Unsafe or invalid entry path in .pkg archive.".into());
        }
        let mut clean_rel = PathBuf::new();
        for comp in Path::new(&norm).components() {
            match comp {
                Component::Normal(part) => clean_rel.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err("Path traversal entry detected in .pkg archive.".into());
                }
            }
        }
        if clean_rel.as_os_str().is_empty() {
            return Err("Empty entry path in .pkg archive.".into());
        }
        total_planned = total_planned.saturating_add(e.size);
        if total_planned > MAX_PKG_TOTAL_BYTES {
            return Err("Unpacked .pkg exceeds 512 MB safety limit.".into());
        }
        let start = data_base
            .checked_add(e.offset)
            .ok_or_else(|| "Corrupt .pkg entry offset overflow.".to_string())?;
        let end = start
            .checked_add(e.size)
            .ok_or_else(|| "Corrupt .pkg entry size overflow.".to_string())?;
        if end > file_len {
            return Err("Corrupt .pkg entry exceeds physical archive size.".into());
        }
        validated.push((clean_rel, start, e.size));
    }

    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    let mut copy_buf = vec![0u8; STREAM_BUF_BYTES];
    let mut best_html: Option<PathBuf> = None;
    let mut best_video: Option<(u64, PathBuf)> = None;
    let mut best_image: Option<(u64, PathBuf)> = None;

    for (clean_rel, start, size) in validated {
        let out_path = dest_dir.join(&clean_rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }

        file.seek(SeekFrom::Start(start))
            .map_err(|err| err.to_string())?;
        let mut out_file = File::create(&out_path).map_err(|err| err.to_string())?;
        let mut remaining = size;
        while remaining > 0 {
            let chunk = (remaining as usize).min(copy_buf.len());
            file.read_exact(&mut copy_buf[..chunk])
                .map_err(|err| format!("Corrupt .pkg payload ({}): {}", clean_rel.display(), err))?;
            out_file
                .write_all(&copy_buf[..chunk])
                .map_err(|err| err.to_string())?;
            remaining -= chunk as u64;
        }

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
                if best_video.as_ref().map(|b| size > b.0).unwrap_or(true) {
                    best_video = Some((size, out_path));
                }
            }
            "jpg" | "jpeg" | "png" | "webp" => {
                if best_image.as_ref().map(|b| size > b.0).unwrap_or(true) {
                    best_image = Some((size, out_path));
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn write_len_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn build_pkg(entries: &[(&str, u32, u32)], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_len_str(&mut out, "PKGV0018");
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(name, off, sz) in entries {
            write_len_str(&mut out, name);
            out.extend_from_slice(&off.to_le_bytes());
            out.extend_from_slice(&sz.to_le_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rwpp-test-pkg-{}-{}",
            tag,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn unpack_valid_pkg_streams_entries_cleanly() {
        let dir = temp_dir("ok");
        let html = b"<!doctype html><h1>pkg-ok</h1>";
        let css = b"body { background: #000; }";
        let mut payload = Vec::new();
        payload.extend_from_slice(html);
        payload.extend_from_slice(css);
        let bytes = build_pkg(
            &[
                ("index.html", 0, html.len() as u32),
                ("css/app.css", html.len() as u32, css.len() as u32),
            ],
            &payload,
        );
        let pkg_file = dir.join("scene.pkg");
        let out_dir = dir.join("out");
        fs::write(&pkg_file, bytes).unwrap();

        let entry = unpack_pkg_to_dir(&pkg_file, &out_dir).expect("valid pkg unpacks");
        assert_eq!(entry, out_dir.join("index.html"));
        assert_eq!(fs::read(&entry).unwrap(), html);
        assert_eq!(fs::read(out_dir.join("css").join("app.css")).unwrap(), css);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpack_rejects_oom_preallocation_claim_exceeding_file_size() {
        let dir = temp_dir("oom");
        let bytes = build_pkg(&[("index.html", 0, 512 * 1024 * 1024)], b"tiny");
        assert!(bytes.len() < 128);
        let pkg_file = dir.join("oom.pkg");
        let out_dir = dir.join("out");
        fs::write(&pkg_file, bytes).unwrap();

        let err = unpack_pkg_to_dir(&pkg_file, &out_dir).unwrap_err();
        assert!(err.contains("exceeds physical archive size"));
        assert!(!out_dir.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpack_rejects_traversal_and_absolute_entries_with_error() {
        let dir = temp_dir("trav");
        let html = b"<h1>ok</h1>";
        for bad_name in ["../evil.html", "/abs.html", r"C:\evil.html", "sub/../../evil.html"] {
            let bytes = build_pkg(
                &[
                    ("index.html", 0, html.len() as u32),
                    (bad_name, 0, html.len() as u32),
                ],
                html,
            );
            let pkg_file = dir.join("bad.pkg");
            let out_dir = dir.join("out");
            fs::write(&pkg_file, bytes).unwrap();
            assert!(
                unpack_pkg_to_dir(&pkg_file, &out_dir).is_err(),
                "expected error for entry '{}'",
                bad_name
            );
            assert!(!out_dir.exists());
        }

        let _ = fs::remove_dir_all(&dir);
    }
}

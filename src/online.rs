use serde::Serialize;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

const MAX_ONLINE_DOWNLOAD_BYTES: usize = 80 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct OnlineWallpaper {
    pub id: String,
    pub title: String,
    pub resolution: String,
    pub thumb: String,
    pub download_url: String,
    pub file_size: u64,
    pub category: String,
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn url_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn parse_https_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "Only https:// URLs are allowed for online downloads.".to_string())?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(443)),
        None => (host_port.to_string(), 443u16),
    };
    if host.is_empty() {
        return Err("Empty host in URL.".into());
    }
    Ok((host, port, path.to_string()))
}

fn https_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let (host, port, path) = parse_https_url(url)?;
    let ua_w = to_wide("Rust-WPP/1.0");
    let host_w = to_wide(&host);
    let verb_w = to_wide("GET");
    let path_w = to_wide(&path);

    unsafe {
        let session = WinHttpHandle(WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err("WinHttpOpen failed.".into());
        }

        let conn = WinHttpHandle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0));
        if conn.0.is_null() {
            return Err("WinHttpConnect failed.".into());
        }

        let req = WinHttpHandle(WinHttpOpenRequest(
            conn.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err("WinHttpOpenRequest failed.".into());
        }

        WinHttpSendRequest(req.0, None, None, 0, 0, 0)
            .map_err(|e| format!("Network request failed: {}", e))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| format!("Network response failed: {}", e))?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        );
        if status >= 400 {
            return Err(format!("Remote server returned HTTP {}", status));
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() || avail == 0 {
                break;
            }
            if out.len().saturating_add(avail as usize) > max_bytes {
                return Err("Downloaded file exceeds safety size limit.".into());
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, avail, &mut read)
                .is_err()
            {
                return Err("Failed reading HTTP response stream.".into());
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        Ok(out)
    }
}

/// Searches Wallhaven's public SFW API (no API key required) for widescreen desktop wallpapers.
pub fn search_wallhaven(query: &str, page: u32) -> Result<Vec<OnlineWallpaper>, String> {
    let p = page.clamp(1, 20);
    let q_enc = url_encode_query(query.trim());
    let url = if q_enc.is_empty() {
        format!(
            "https://wallhaven.cc/api/v1/search?purity=100&sorting=toplist&topRange=1M&ratios=16x9,16x10,21x9&page={}",
            p
        )
    } else {
        format!(
            "https://wallhaven.cc/api/v1/search?q={}&purity=100&sorting=relevance&ratios=16x9,16x10,21x9&page={}",
            q_enc, p
        )
    };

    let bytes = https_get_bytes(&url, 2 * 1024 * 1024)?;
    let val: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid gallery JSON: {}", e))?;

    let mut list = Vec::new();
    if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let download_url = item
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let thumb = item
                .get("thumbs")
                .and_then(|t| t.get("large").or_else(|| t.get("original")))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() || download_url.is_empty() {
                continue;
            }
            let resolution = item
                .get("resolution")
                .and_then(|v| v.as_str())
                .unwrap_or("HD")
                .to_string();
            let file_size = item.get("file_size").and_then(|v| v.as_u64()).unwrap_or(0);
            let category = item
                .get("category")
                .and_then(|v| v.as_str())
                .unwrap_or("general")
                .to_string();

            list.push(OnlineWallpaper {
                title: format!("Wallhaven {}", id),
                id,
                resolution,
                thumb,
                download_url,
                file_size,
                category,
            });
        }
    }

    Ok(list)
}

pub fn download_online_file(url: &str, dest_path: &Path) -> Result<u64, String> {
    let bytes = https_get_bytes(url, MAX_ONLINE_DOWNLOAD_BYTES)?;
    if bytes.len() < 256 {
        return Err("Downloaded file is empty or invalid.".into());
    }
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(dest_path, &bytes).map_err(|e| format!("Failed saving downloaded file: {}", e))?;
    Ok(bytes.len() as u64)
}

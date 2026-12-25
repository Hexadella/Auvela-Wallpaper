use serde::Serialize;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const MAX_ONLINE_DOWNLOAD_BYTES: usize = 80 * 1024 * 1024;
const MAX_UPDATE_JSON_BYTES: usize = 256 * 1024;
const ALLOWED_ONLINE_HOSTS: &[&str] = &[
    "wallhaven.cc",
    "w.wallhaven.cc",
    "th.wallhaven.cc",
    "commons.wikimedia.org",
    "upload.wikimedia.org",
];
const UPDATE_API_HOSTS: &[&str] = &["api.github.com"];
const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/Hexadella/Auvela-Wallpaper/releases/latest";
pub const GITHUB_RELEASES_PREFIX: &str =
    "https://github.com/Hexadella/Auvela-Wallpaper/releases/";
const GITHUB_RELEASES_FALLBACK_URL: &str =
    "https://github.com/Hexadella/Auvela-Wallpaper/releases/latest";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_url: String,
    pub release_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnlineWallpaper {
    pub id: String,
    pub title: String,
    pub resolution: String,
    pub thumb: String,
    pub download_url: String,
    pub file_size: u64,
    pub category: String,
    pub media_kind: String,
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Handle is non-null, owned exclusively by `WinHttpHandle`, and closed once.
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
    parse_https_url_with_allowlist(url, ALLOWED_ONLINE_HOSTS)
}

fn parse_https_url_with_allowlist(
    url: &str,
    allowed_hosts: &[&str],
) -> Result<(String, u16, String), String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL contains invalid control or whitespace characters.".into());
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "Only https:// URLs are allowed for online downloads.".to_string())?;
    let (host_port, path) = match rest.find(['/', '?', '#']) {
        Some(idx) if rest.as_bytes()[idx] == b'/' => (&rest[..idx], &rest[idx..]),
        Some(idx) if rest.as_bytes()[idx] == b'?' => (&rest[..idx], &rest[idx..]),
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host_port.is_empty()
        || host_port.contains('@')
        || host_port.contains('\\')
        || host_port.contains('#')
    {
        return Err("Invalid host authority in URL.".into());
    }
    let (host_raw, port) = match host_port.split_once(':') {
        Some((h, p)) => {
            let parsed = p
                .parse::<u16>()
                .map_err(|_| "Invalid port in URL.".to_string())?;
            if parsed != 443 {
                return Err("Only HTTPS port 443 is allowed for online downloads.".into());
            }
            (h, parsed)
        }
        None => (host_port, 443u16),
    };
    let host = host_raw.to_ascii_lowercase();
    if !allowed_hosts.iter().any(|allowed| host == *allowed) {
        return Err(format!("Host '{}' is not in the allowed list.", host));
    }
    let normalized_path = if path.starts_with('/') {
        path.split('#').next().unwrap_or("/").to_string()
    } else if path.starts_with('?') {
        format!("/{}", path.split('#').next().unwrap_or(""))
    } else {
        "/".to_string()
    };
    Ok((host, port, normalized_path))
}

fn matches_expected_magic(ext: &str, bytes: &[u8]) -> bool {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF],
        "png" => {
            bytes.len() >= 8
                && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        }
        "webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "gif" => bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a"),
        "mp4" => bytes.len() >= 12 && &bytes[4..8] == b"ftyp",
        "webm" => bytes.len() >= 4 && bytes[..4] == [0x1A, 0x45, 0xDF, 0xA3],
        _ => false,
    }
}

fn https_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    https_get_bytes_allowlisted(url, max_bytes, ALLOWED_ONLINE_HOSTS)
}

fn https_get_bytes_allowlisted(
    url: &str,
    max_bytes: usize,
    allowed_hosts: &[&str],
) -> Result<Vec<u8>, String> {
    let (host, port, path) = parse_https_url_with_allowlist(url, allowed_hosts)?;
    let ua_w = to_wide("AuvelaWallpaper/1.2 (https://github.com/Hexadella/Auvela-Wallpaper)");
    let host_w = to_wide(&host);
    let verb_w = to_wide("GET");
    let path_w = to_wide(&path);

    // SAFETY: WinHTTP handles are checked non-null, wrapped in RAII `WinHttpHandle` for
    // deterministic cleanup, and all wide-string buffers outlive the FFI calls.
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

        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        WinHttpSetOption(
            Some(req.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy),
        )
        .map_err(|e| format!("Failed configuring redirect policy: {}", e))?;

        WinHttpSendRequest(req.0, None, None, 0, 0, 0)
            .map_err(|e| format!("Network request failed: {}", e))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| format!("Network response failed: {}", e))?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("Failed reading HTTP status header: {}", e))?;
        if status != 200 {
            return Err(format!("Remote server returned unexpected HTTP {}", status));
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
            if id.is_empty() || download_url.is_empty() || parse_https_url(&download_url).is_err() {
                continue;
            }
            let thumb = if !thumb.is_empty() && parse_https_url(&thumb).is_ok() {
                thumb
            } else {
                String::new()
            };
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
                media_kind: "image".into(),
            });
        }
    }

    Ok(list)
}

fn clean_commons_title(raw: &str) -> String {
    let stripped = raw.strip_prefix("File:").unwrap_or(raw);
    let no_ext = stripped
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(stripped);
    let cleaned = no_ext.replace('_', " ");
    let trimmed = cleaned.trim();
    if trimmed.len() > 64 {
        trimmed.chars().take(64).collect()
    } else if trimmed.is_empty() {
        "Live Video".into()
    } else {
        trimmed.to_string()
    }
}

fn parse_wikimedia_video_json(bytes: &[u8]) -> Result<Vec<OnlineWallpaper>, String> {
    let val: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid video gallery JSON: {}", e))?;
    let mut list = Vec::new();

    let Some(pages) = val
        .get("query")
        .and_then(|q| q.get("pages"))
        .and_then(|p| p.as_array())
    else {
        return Ok(list);
    };

    for page in pages {
        let page_id = page.get("pageid").and_then(|v| v.as_u64()).unwrap_or(0);
        let raw_title = page.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let Some(info) = page
            .get("imageinfo")
            .and_then(|ii| ii.as_array())
            .and_then(|arr| arr.first())
        else {
            continue;
        };

        let download_url = info.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let thumb_url = info.get("thumburl").and_then(|v| v.as_str()).unwrap_or("");
        let mime = info.get("mime").and_then(|v| v.as_str()).unwrap_or("");
        let width = info.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
        let height = info.get("height").and_then(|v| v.as_u64()).unwrap_or(0);
        let file_size = info.get("size").and_then(|v| v.as_u64()).unwrap_or(0);

        let url_lower = download_url.to_ascii_lowercase();
        let supported_video = mime.eq_ignore_ascii_case("video/webm")
            || mime.eq_ignore_ascii_case("video/mp4")
            || url_lower.ends_with(".webm")
            || url_lower.ends_with(".mp4");
        if !supported_video {
            continue;
        }
        if width < 1280 || height == 0 || width <= height {
            continue;
        }
        if file_size == 0 || file_size > MAX_ONLINE_DOWNLOAD_BYTES as u64 {
            continue;
        }
        if parse_https_url(download_url).is_err() {
            continue;
        }
        if thumb_url.is_empty() || parse_https_url(thumb_url).is_err() {
            continue;
        }

        list.push(OnlineWallpaper {
            id: format!("wm-{}", page_id),
            title: clean_commons_title(raw_title),
            resolution: format!("{}x{}", width, height),
            thumb: thumb_url.to_string(),
            download_url: download_url.to_string(),
            file_size,
            category: "commons".into(),
            media_kind: "video".into(),
        });
    }

    Ok(list)
}

/// Searches Wikimedia Commons public API (no API key required) for widescreen HD animated videos (.webm/.mp4).
pub fn search_online_videos(query: &str, page: u32) -> Result<Vec<OnlineWallpaper>, String> {
    let p = page.clamp(1, 20);
    let offset = (p - 1) * 24;
    let term = if query.trim().is_empty() {
        "timelapse nature"
    } else {
        query.trim()
    };
    let gsrsearch = url_encode_query(&format!("{} filetype:video", term));
    let url = format!(
        "https://commons.wikimedia.org/w/api.php?action=query&format=json&formatversion=2&generator=search&gsrnamespace=6&gsrlimit=24&gsroffset={}&gsrsearch={}&prop=imageinfo&iiprop=url|size|mime&iiurlwidth=480",
        offset, gsrsearch
    );
    let bytes = https_get_bytes(&url, 2 * 1024 * 1024)?;
    parse_wikimedia_video_json(&bytes)
}

pub fn download_online_file(url: &str, dest_path: &Path) -> Result<u64, String> {
    let ext = dest_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let bytes = https_get_bytes(url, MAX_ONLINE_DOWNLOAD_BYTES)?;
    if bytes.len() < 256 {
        return Err("Downloaded file is empty or invalid.".into());
    }
    if !matches_expected_magic(&ext, &bytes) {
        return Err(format!(
            "Downloaded content does not match expected .{} media signature.",
            ext
        ));
    }
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(dest_path, &bytes).map_err(|e| format!("Failed saving downloaded file: {}", e))?;
    Ok(bytes.len() as u64)
}

pub fn is_valid_release_url(url: &str) -> bool {
    if !url.starts_with(GITHUB_RELEASES_PREFIX) || url.len() > 256 {
        return false;
    }
    !url.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '<' | '>' | '#')
    })
}

pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn parse_github_release_json(current: &str, body: &[u8]) -> Result<UpdateCheckResult, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("Invalid GitHub release JSON: {}", e))?;
    let tag_name = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub release response is missing tag_name.".to_string())?;
    let latest_version = tag_name.trim_start_matches(['v', 'V']).to_string();
    let release_name = json
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(tag_name)
        .to_string();
    let raw_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let release_url = if is_valid_release_url(raw_url) {
        raw_url.to_string()
    } else {
        GITHUB_RELEASES_FALLBACK_URL.to_string()
    };

    Ok(UpdateCheckResult {
        current_version: current.trim_start_matches(['v', 'V']).to_string(),
        has_update: is_newer_version(current, &latest_version),
        latest_version,
        release_url,
        release_name,
    })
}

/// Manual, zero-telemetry update check against GitHub Releases (only called on user click).
pub fn check_github_release(current_version: &str) -> Result<UpdateCheckResult, String> {
    let body = https_get_bytes_allowlisted(
        GITHUB_RELEASES_API_URL,
        MAX_UPDATE_JSON_BYTES,
        UPDATE_API_HOSTS,
    )?;
    parse_github_release_json(current_version, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_https_url_enforces_wallhaven_allowlist_and_port_443() {
        let (h1, p1, path1) =
            parse_https_url("https://wallhaven.cc/api/v1/search?q=space").expect("api host");
        assert_eq!(h1, "wallhaven.cc");
        assert_eq!(p1, 443);
        assert_eq!(path1, "/api/v1/search?q=space");

        let (h2, p2, path2) =
            parse_https_url("https://w.wallhaven.cc/full/ab/wallhaven-ab1234.jpg")
                .expect("media host");
        assert_eq!(h2, "w.wallhaven.cc");
        assert_eq!(p2, 443);
        assert_eq!(path2, "/full/ab/wallhaven-ab1234.jpg");

        let (h3, p3, _) =
            parse_https_url("https://TH.WALLHAVEN.CC:443/lg/ab/ab1234.jpg").expect("thumb host");
        assert_eq!(h3, "th.wallhaven.cc");
        assert_eq!(p3, 443);

        let (h4, p4, _) =
            parse_https_url("https://commons.wikimedia.org/w/api.php?action=query")
                .expect("wikimedia api host");
        assert_eq!(h4, "commons.wikimedia.org");
        assert_eq!(p4, 443);

        let (h5, p5, _) =
            parse_https_url("https://upload.wikimedia.org/wikipedia/commons/a/ab/Aurora.webm")
                .expect("wikimedia media host");
        assert_eq!(h5, "upload.wikimedia.org");
        assert_eq!(p5, 443);
        assert!(parse_https_url("https://upload.wikimedia.org.evil.example/a.webm").is_err());

        // Non-HTTPS, non-443 ports, loopback/private IPs, spoofed hosts, userinfo rejected
        assert!(parse_https_url("http://w.wallhaven.cc/full/ab/x.jpg").is_err());
        assert!(parse_https_url("https://w.wallhaven.cc:8443/full/ab/x.jpg").is_err());
        assert!(parse_https_url("https://w.wallhaven.cc:abc/full/ab/x.jpg").is_err());
        assert!(parse_https_url("https://127.0.0.1/secret.jpg").is_err());
        assert!(parse_https_url("https://localhost/secret.jpg").is_err());
        assert!(parse_https_url("https://169.254.169.254/latest/meta-data.jpg").is_err());
        assert!(parse_https_url("https://evil.example/a.jpg").is_err());
        assert!(parse_https_url("https://wallhaven.cc.evil.example/a.jpg").is_err());
        assert!(parse_https_url("https://wallhaven.cc@evil.example/a.jpg").is_err());
        assert!(parse_https_url("https://w.wallhaven.cc/a.jpg\r\nX-Injected: 1").is_err());
    }

    #[test]
    fn matches_expected_magic_validates_media_signatures() {
        assert!(matches_expected_magic("jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 0x00]));
        assert!(matches_expected_magic("jpeg", &[0xFF, 0xD8, 0xFF, 0xE1]));
        assert!(matches_expected_magic(
            "png",
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00]
        ));
        assert!(matches_expected_magic("webp", b"RIFF\x10\x00\x00\x00WEBP"));
        assert!(matches_expected_magic("gif", b"GIF89a\x01\x00"));
        assert!(matches_expected_magic("mp4", b"\x00\x00\x00\x18ftypmp42"));
        assert!(matches_expected_magic("webm", &[0x1A, 0x45, 0xDF, 0xA3, 0x01]));

        // Spoofed payloads (HTML, Windows PE executable, JSON) rejected
        assert!(!matches_expected_magic("jpg", b"<html><script>alert(1)</script></html>"));
        assert!(!matches_expected_magic("png", b"MZ\x90\x00\x03\x00\x00\x00\x04\x00"));
        assert!(!matches_expected_magic("webp", b"RIFF\x10\x00\x00\x00WAVE"));
        assert!(!matches_expected_magic("mp4", b"{\"secret\":\"token\"}"));
        assert!(!matches_expected_magic("exe", b"MZ\x90\x00\x03\x00"));
    }

    #[test]
    fn parse_wikimedia_video_json_filters_hd_landscape_and_allowlisted_urls() {
        let sample = r#"{
            "query": {
                "pages": [
                    {
                        "pageid": 101,
                        "title": "File:Aurora_Borealis_Timelapse.webm",
                        "imageinfo": [{
                            "url": "https://upload.wikimedia.org/wikipedia/commons/a/ab/Aurora.webm",
                            "thumburl": "https://upload.wikimedia.org/wikipedia/commons/thumb/a/ab/Aurora.webm/480px--Aurora.webm.jpg",
                            "mime": "video/webm",
                            "width": 1920,
                            "height": 1080,
                            "size": 12500000
                        }]
                    },
                    {
                        "pageid": 102,
                        "title": "File:Portrait_Phone.webm",
                        "imageinfo": [{
                            "url": "https://upload.wikimedia.org/wikipedia/commons/b/bc/Portrait.webm",
                            "thumburl": "https://upload.wikimedia.org/wikipedia/commons/thumb/b/bc/Portrait.webm/480px.jpg",
                            "mime": "video/webm",
                            "width": 1080,
                            "height": 1920,
                            "size": 4000000
                        }]
                    },
                    {
                        "pageid": 103,
                        "title": "File:Too_Big.webm",
                        "imageinfo": [{
                            "url": "https://upload.wikimedia.org/wikipedia/commons/c/cd/Big.webm",
                            "thumburl": "https://upload.wikimedia.org/wikipedia/commons/thumb/c/cd/Big.webm/480px.jpg",
                            "mime": "video/webm",
                            "width": 3840,
                            "height": 2160,
                            "size": 120000000
                        }]
                    },
                    {
                        "pageid": 104,
                        "title": "File:Evil_Host.webm",
                        "imageinfo": [{
                            "url": "https://evil.example/payload.webm",
                            "thumburl": "https://upload.wikimedia.org/wikipedia/commons/thumb/d/de/X.jpg",
                            "mime": "video/webm",
                            "width": 1920,
                            "height": 1080,
                            "size": 5000000
                        }]
                    },
                    {
                        "pageid": 105,
                        "title": "File:Legacy_Ogg.ogv",
                        "imageinfo": [{
                            "url": "https://upload.wikimedia.org/wikipedia/commons/e/ef/Old.ogv",
                            "thumburl": "https://upload.wikimedia.org/wikipedia/commons/thumb/e/ef/Old.jpg",
                            "mime": "application/ogg",
                            "width": 1920,
                            "height": 1080,
                            "size": 5000000
                        }]
                    }
                ]
            }
        }"#;

        let items = parse_wikimedia_video_json(sample.as_bytes()).expect("parse sample");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "wm-101");
        assert_eq!(items[0].title, "Aurora Borealis Timelapse");
        assert_eq!(items[0].resolution, "1920x1080");
        assert_eq!(items[0].media_kind, "video");
    }

    #[test]
    fn semver_compare_and_release_json_validation_are_strict() {
        assert!(is_newer_version("1.1.0", "v1.2.0"));
        assert!(!is_newer_version("1.2.0", "v1.2.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));
        assert!(!is_newer_version("1.2.0", "invalid"));

        // Wallpaper download allowlist must NOT accept api.github.com.
        assert!(parse_https_url(GITHUB_RELEASES_API_URL).is_err());

        // Malicious html_url must be sanitized back to official releases URL.
        let sample = br#"{
            "tag_name": "v1.2.0",
            "name": "Auvela Wallpaper v1.2.0",
            "html_url": "https://evil.example/fake.exe"
        }"#;
        let res = parse_github_release_json("1.1.0", sample).expect("parse release");
        assert!(res.has_update);
        assert_eq!(res.latest_version, "1.2.0");
        assert_eq!(res.release_url, GITHUB_RELEASES_FALLBACK_URL);

        // Official release URL is preserved.
        assert!(is_valid_release_url(
            "https://github.com/Hexadella/Auvela-Wallpaper/releases/tag/v1.2.0"
        ));
        assert!(!is_valid_release_url(
            "https://github.com/Hexadella/Auvela-Wallpaper/releases/tag/v1.2.0\" --evil"
        ));
    }
}

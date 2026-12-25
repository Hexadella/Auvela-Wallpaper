use crate::config::{project_root_dir, FitMode};
use libloading::{Library, Symbol};
use std::ffi::{c_char, c_double, c_int, c_ulong, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;
use windows::Win32::Foundation::HWND;

const MPV_FORMAT_INT64: c_int = 4;
const MPV_EVENT_NONE: c_int = 0;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

type FnApiVersion = unsafe extern "C" fn() -> c_ulong;
type FnCreate = unsafe extern "C" fn() -> *mut c_void;
type FnInitialize = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnSetOption = unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int;
type FnSetOptionString = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type FnSetPropertyString =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type FnCommand = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type FnWaitEvent = unsafe extern "C" fn(*mut c_void, c_double) -> *const MpvEvent;
type FnErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnTerminateDestroy = unsafe extern "C" fn(*mut c_void);

struct MpvApi {
    _lib: Library,
    create: FnCreate,
    initialize: FnInitialize,
    set_option: FnSetOption,
    set_option_string: FnSetOptionString,
    set_property_string: FnSetPropertyString,
    command: FnCommand,
    wait_event: FnWaitEvent,
    error_string: FnErrorString,
    terminate_destroy: FnTerminateDestroy,
}

// SAFETY: `MpvApi` holds read-only C function pointers from a process-lifetime DLL handle.
unsafe impl Send for MpvApi {}
// SAFETY: All `libmpv` client API entry points are safe to invoke concurrently across handles.
unsafe impl Sync for MpvApi {}

static MPV_API: OnceLock<Option<MpvApi>> = OnceLock::new();

pub fn find_libmpv_path() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("libmpv-2.dll");
            if p.exists() {
                return Some(p);
            }
        }
    }
    let libs_path = project_root_dir().join("libs").join("libmpv-2.dll");
    if libs_path.exists() {
        return Some(libs_path);
    }
    None
}

fn load_api() -> Option<&'static MpvApi> {
    MPV_API
        .get_or_init(|| {
            // Strictly load libmpv-2.dll only from an absolute app-owned path (no CWD/PATH DLL search).
            let path = find_libmpv_path()?;
            if !path.is_absolute() || !path.is_file() {
                return None;
            }
            // SAFETY: `path` is a verified absolute file path under the application directory;
            // the loaded DLL handle is leaked intentionally for `'static` function pointer lifetime.
            unsafe {
                let lib = Library::new(path).ok()?;

                let api_ver: Symbol<FnApiVersion> = lib.get(b"mpv_client_api_version\0").ok()?;
                if (u64::from(api_ver()) >> 16) != 2 {
                    return None;
                }

                let create: Symbol<FnCreate> = lib.get(b"mpv_create\0").ok()?;
                let initialize: Symbol<FnInitialize> = lib.get(b"mpv_initialize\0").ok()?;
                let set_option: Symbol<FnSetOption> = lib.get(b"mpv_set_option\0").ok()?;
                let set_option_string: Symbol<FnSetOptionString> =
                    lib.get(b"mpv_set_option_string\0").ok()?;
                let set_property_string: Symbol<FnSetPropertyString> =
                    lib.get(b"mpv_set_property_string\0").ok()?;
                let command: Symbol<FnCommand> = lib.get(b"mpv_command\0").ok()?;
                let wait_event: Symbol<FnWaitEvent> = lib.get(b"mpv_wait_event\0").ok()?;
                let error_string: Symbol<FnErrorString> = lib.get(b"mpv_error_string\0").ok()?;
                let terminate_destroy: Symbol<FnTerminateDestroy> =
                    lib.get(b"mpv_terminate_destroy\0").ok()?;

                Some(MpvApi {
                    create: *create,
                    initialize: *initialize,
                    set_option: *set_option,
                    set_option_string: *set_option_string,
                    set_property_string: *set_property_string,
                    command: *command,
                    wait_event: *wait_event,
                    error_string: *error_string,
                    terminate_destroy: *terminate_destroy,
                    _lib: lib,
                })
            }
        })
        .as_ref()
}

pub fn is_available() -> bool {
    load_api().is_some()
}

pub struct MpvPlayer {
    api: &'static MpvApi,
    handle: *mut c_void,
}

// SAFETY: Each `MpvPlayer` owns a unique `mpv_handle` used exclusively by one worker thread.
unsafe impl Send for MpvPlayer {}

const BACKEND_PROFILES: &[(&str, &[(&str, &str)])] = &[
    (
        "gpu-next-zero-copy",
        &[
            ("vo", "gpu-next"),
            ("gpu-api", "d3d11"),
            ("hwdec", "d3d11va"),
            ("d3d11va-zero-copy", "yes"),
            ("d3d11-flip", "yes"),
            ("hwdec-codecs", "all"),
        ],
    ),
    (
        "gpu-next-copy",
        &[
            ("vo", "gpu-next"),
            ("gpu-api", "d3d11"),
            ("hwdec", "d3d11va"),
            ("d3d11va-zero-copy", "no"),
            ("d3d11-flip", "yes"),
            ("hwdec-codecs", "all"),
        ],
    ),
    (
        "gpu-d3d11",
        &[
            ("vo", "gpu"),
            ("gpu-api", "d3d11"),
            ("hwdec", "d3d11va"),
            ("d3d11-flip", "yes"),
            ("hwdec-codecs", "all"),
        ],
    ),
    ("software", &[("vo", "gpu"), ("hwdec", "no")]),
];

impl MpvPlayer {
    pub fn start(
        hwnd: HWND,
        file_path: &str,
        fit: &FitMode,
        speed: f32,
        volume: u32,
        paused: bool,
        preferred_adapter: Option<&str>,
    ) -> Result<Self, String> {
        if !Path::new(file_path).exists() {
            return Err(format!("File video tidak ditemukan: {}", file_path));
        }
        let api = load_api().ok_or_else(|| "libmpv-2.dll tidak ditemukan".to_string())?;
        let mut last_err = String::from("mpv init failed");

        let adapter_attempts: &[Option<&str>] = if preferred_adapter.is_some() {
            &[preferred_adapter, None]
        } else {
            &[None]
        };

        for &adapter_opt in adapter_attempts {
            for (profile_name, backend_opts) in BACKEND_PROFILES {
                match Self::try_start_profile(
                    api,
                    hwnd,
                    file_path,
                    fit,
                    speed,
                    volume,
                    paused,
                    adapter_opt,
                    backend_opts,
                ) {
                    Ok(player) => return Ok(player),
                    Err(e) => {
                        last_err = format!("{}: {}", profile_name, e);
                    }
                }
            }
        }

        Err(last_err)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_start_profile(
        api: &'static MpvApi,
        hwnd: HWND,
        file_path: &str,
        fit: &FitMode,
        speed: f32,
        volume: u32,
        paused: bool,
        preferred_adapter: Option<&str>,
        backend_opts: &[(&str, &str)],
    ) -> Result<Self, String> {
        let k_wid = CString::new("wid").map_err(|e| e.to_string())?;
        // SAFETY: `api` holds validated `libmpv-2.dll` v2 symbols; handle is checked non-null and
        // destroyed on every error path or in `Drop`.
        unsafe {
            let handle = (api.create)();
            if handle.is_null() {
                return Err("mpv_create returned null".into());
            }

            let mut wid: i64 = hwnd.0 as isize as i64;
            (api.set_option)(
                handle,
                k_wid.as_ptr(),
                MPV_FORMAT_INT64,
                &mut wid as *mut i64 as *mut c_void,
            );

            // Low-RAM, zero-bloat wallpaper options tuned for Win10/Win11 24H2 D3D11VA playback.
            let common_opts = [
                ("config", "no"),
                ("load-scripts", "no"),
                ("ytdl", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("input-cursor", "no"),
                ("cursor-autohide", "no"),
                ("keep-open", "yes"),
                ("image-display-duration", "inf"),
                ("idle", "yes"),
                ("interpolation", "no"),
                ("cache", "no"),
                ("demuxer-max-bytes", "1MiB"),
                ("demuxer-max-back-bytes", "256KiB"),
                ("demuxer-readahead-secs", "0.25"),
                ("vd-lavc-threads", "1"),
                ("vd-lavc-dr", "no"),
                ("audio-buffer", "0.02"),
                ("swapchain-depth", "2"),
                ("fbo-format", "rgba8"),
                ("hr-seek", "no"),
                ("sub", "no"),
                ("audio-display", "no"),
                ("deband", "no"),
                ("scale", "bilinear"),
                ("cscale", "bilinear"),
                ("dscale", "bilinear"),
                ("dither-depth", "no"),
                ("loop-file", "inf"),
                ("terminal", "no"),
                // Prevent continuous SSD writes from shader caches, ICC caches, watch-later, or logs.
                ("gpu-shader-cache", "no"),
                ("icc-cache", "no"),
                ("cache-on-disk", "no"),
                ("save-position-on-quit", "no"),
                ("write-filename-in-watch-later-config", "no"),
                ("msg-level", "all=no"),
            ];
            for (k, v) in common_opts {
                if let (Ok(ck), Ok(cv)) = (CString::new(k), CString::new(v)) {
                    let _ = (api.set_option_string)(handle, ck.as_ptr(), cv.as_ptr());
                }
            }

            for &(k, v) in backend_opts {
                let (Ok(ck), Ok(cv)) = (CString::new(k), CString::new(v)) else {
                    (api.terminate_destroy)(handle);
                    return Err("invalid mpv option string".into());
                };
                let rc = (api.set_option_string)(handle, ck.as_ptr(), cv.as_ptr());
                if rc < 0 {
                    let msg = mpv_err_str(api, rc);
                    (api.terminate_destroy)(handle);
                    return Err(format!("option {}={} failed: {}", k, v, msg));
                }
            }

            if volume == 0 {
                if let (Ok(ck), Ok(cv)) = (CString::new("aid"), CString::new("no")) {
                    let _ = (api.set_option_string)(handle, ck.as_ptr(), cv.as_ptr());
                }
            }

            if let Some(adapter) = preferred_adapter {
                if let (Ok(ck), Ok(cv)) = (CString::new("d3d11-adapter"), CString::new(adapter)) {
                    let _ = (api.set_option_string)(handle, ck.as_ptr(), cv.as_ptr());
                }
            }

            let rc = (api.initialize)(handle);
            if rc < 0 {
                let msg = mpv_err_str(api, rc);
                (api.terminate_destroy)(handle);
                return Err(format!("mpv_initialize failed: {}", msg));
            }

            let player = Self { api, handle };
            player.apply_fit(fit);
            player.set_speed(speed);
            player.set_volume(volume);
            player.set_paused(paused);
            player.load_file(file_path)?;
            Ok(player)
        }
    }

    pub fn load_file(&self, path: &str) -> Result<(), String> {
        let c_cmd = CString::new("loadfile").map_err(|e| e.to_string())?;
        let c_path = CString::new(path).map_err(|e| e.to_string())?;
        let c_mode = CString::new("replace").map_err(|e| e.to_string())?;
        let args = [c_cmd.as_ptr(), c_path.as_ptr(), c_mode.as_ptr(), ptr::null()];
        // SAFETY: `self.handle` is a live initialized mpv_handle and `args` is NUL-terminated.
        let rc = unsafe { (self.api.command)(self.handle, args.as_ptr()) };
        if rc < 0 {
            return Err(format!("loadfile failed: {}", mpv_err_str(self.api, rc)));
        }
        Ok(())
    }

    pub fn drain_events(&self) {
        // SAFETY: `self.handle` is a live initialized mpv_handle; `ev` is checked non-null before deref.
        unsafe {
            loop {
                let ev = (self.api.wait_event)(self.handle, 0.0);
                if ev.is_null() || (*ev).event_id == MPV_EVENT_NONE {
                    break;
                }
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.set_prop("pause", if paused { "yes" } else { "no" });
    }

    pub fn set_speed(&self, speed: f32) {
        let s = format!("{:.2}", speed.clamp(0.25, 2.0));
        self.set_prop("speed", &s);
    }

    pub fn set_volume(&self, volume: u32) {
        let v = volume.min(100);
        let (aid, mute) = audio_track_mode(v);
        if v == 0 {
            self.set_prop("mute", mute);
            self.set_prop("volume", "0");
            self.set_prop("aid", aid);
        } else {
            self.set_prop("aid", aid);
            self.set_prop("volume", &v.to_string());
            self.set_prop("mute", mute);
        }
    }

    pub fn apply_fit(&self, fit: &FitMode) {
        match fit {
            FitMode::Cover => {
                self.set_prop("keepaspect", "yes");
                self.set_prop("panscan", "1.0");
            }
            FitMode::Contain => {
                self.set_prop("keepaspect", "yes");
                self.set_prop("panscan", "0.0");
            }
            FitMode::Stretch => {
                self.set_prop("keepaspect", "no");
                self.set_prop("panscan", "0.0");
            }
        }
    }

    pub fn set_video_eq(&self, brightness: i32, contrast: i32, saturation: i32) {
        let (b, c, s) = clamp_video_eq(brightness, contrast, saturation);
        self.set_prop("brightness", &b.to_string());
        self.set_prop("contrast", &c.to_string());
        self.set_prop("saturation", &s.to_string());
    }

    fn set_prop(&self, key: &str, val: &str) {
        if let (Ok(ck), Ok(cv)) = (CString::new(key), CString::new(val)) {
            // SAFETY: `self.handle` is live and `ck`/`cv` are valid NUL-terminated C strings.
            unsafe {
                (self.api.set_property_string)(self.handle, ck.as_ptr(), cv.as_ptr());
            }
        }
    }
}

fn audio_track_mode(volume: u32) -> (&'static str, &'static str) {
    if volume == 0 {
        ("no", "yes")
    } else {
        ("auto", "no")
    }
}

fn clamp_video_eq(brightness: i32, contrast: i32, saturation: i32) -> (i32, i32, i32) {
    (
        brightness.clamp(-100, 100),
        contrast.clamp(-100, 100),
        saturation.clamp(-100, 100),
    )
}

fn mpv_err_str(api: &MpvApi, code: c_int) -> String {
    // SAFETY: `mpv_error_string` returns either null or a static NUL-terminated UTF-8 string.
    unsafe {
        let p = (api.error_string)(code);
        if p.is_null() {
            format!("code {}", code)
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is owned exclusively by `MpvPlayer` and destroyed once.
            unsafe {
                (self.api.terminate_destroy)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{audio_track_mode, clamp_video_eq, find_libmpv_path};

    #[test]
    fn find_libmpv_path_only_returns_absolute_app_owned_path() {
        if let Some(p) = find_libmpv_path() {
            assert!(p.is_absolute());
            assert_eq!(
                p.file_name().and_then(|n| n.to_str()),
                Some("libmpv-2.dll")
            );
        }
    }

    #[test]
    fn audio_track_mode_disables_audio_pipeline_when_muted() {
        assert_eq!(audio_track_mode(0), ("no", "yes"));
        assert_eq!(audio_track_mode(1), ("auto", "no"));
        assert_eq!(audio_track_mode(100), ("auto", "no"));
    }

    #[test]
    fn video_eq_clamps_to_libmpv_range() {
        assert_eq!(clamp_video_eq(0, 0, 0), (0, 0, 0));
        assert_eq!(clamp_video_eq(-250, 180, -35), (-100, 100, -35));
    }
}

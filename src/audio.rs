use windows::core::Interface;
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

/// Returns true if another application (excluding Auvela Wallpaper and its workers) is actively playing audio.
pub fn is_other_app_playing_audio(ignore_pids: &[u32]) -> bool {
    // SAFETY: Initializes MTA COM on this thread, queries read-only WASAPI audio session
    // interfaces, and balances CoUninitialize when CoInitializeEx succeeded.
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let active = check_active_sessions(ignore_pids).unwrap_or(false);
        if com_ok {
            CoUninitialize();
        }
        active
    }
}

unsafe fn check_active_sessions(ignore_pids: &[u32]) -> windows::core::Result<bool> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let mgr: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
    let sessions = mgr.GetSessionEnumerator()?;
    let count = sessions.GetCount()?;
    let self_pid = std::process::id();

    for i in 0..count {
        let Ok(ctrl) = sessions.GetSession(i) else {
            continue;
        };
        if ctrl.GetState().ok() != Some(AudioSessionStateActive) {
            continue;
        }
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        let pid = ctrl2.GetProcessId().unwrap_or(0);
        if pid == 0 || pid == self_pid || ignore_pids.contains(&pid) {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

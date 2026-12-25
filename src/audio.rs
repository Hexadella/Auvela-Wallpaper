use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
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

/// Pure framerate-independent envelope smoother turning raw WASAPI peak readings into
/// `[level, bass_env, beat_pulse, stereo_pan]` for audio-reactive WGSL shaders.
#[derive(Debug, Default, Clone)]
pub struct AudioEnvelopeState {
    level: f32,
    bass: f32,
    slow_avg: f32,
    beat: f32,
    pan: f32,
}

impl AudioEnvelopeState {
    pub fn update(&mut self, raw_peak: f32, left: f32, right: f32, dt: f32) -> [f32; 4] {
        let dt = dt.clamp(0.001, 0.1);
        let peak = raw_peak.clamp(0.0, 1.0);
        // Gentle perceptual boost so normal listening volumes produce clear motion without clipping.
        let shaped = peak.powf(0.75);

        let alpha_level = if shaped > self.level {
            1.0 - (-dt * 28.0).exp()
        } else {
            1.0 - (-dt * 7.5).exp()
        };
        self.level += (shaped - self.level) * alpha_level;

        let alpha_bass = if shaped > self.bass {
            1.0 - (-dt * 11.0).exp()
        } else {
            1.0 - (-dt * 3.8).exp()
        };
        self.bass += (shaped - self.bass) * alpha_bass;

        // Track slow baseline to isolate percussive/beat transients.
        let transient = ((shaped - self.slow_avg).max(0.0) * 3.4).clamp(0.0, 1.0);
        let alpha_slow = 1.0 - (-dt * 4.5).exp();
        self.slow_avg += (shaped - self.slow_avg) * alpha_slow;

        if transient > self.beat {
            let alpha_attack = 1.0 - (-dt * 36.0).exp();
            self.beat += (transient - self.beat) * alpha_attack;
        } else {
            let alpha_decay = 1.0 - (-dt * 9.0).exp();
            self.beat += (0.0 - self.beat) * alpha_decay;
        }

        let l = left.clamp(0.0, 1.0);
        let r = right.clamp(0.0, 1.0);
        let sum = l + r;
        let raw_pan = if sum > 0.005 {
            ((r - l) / sum).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let alpha_pan = 1.0 - (-dt * 10.0).exp();
        self.pan += (raw_pan - self.pan) * alpha_pan;

        [
            self.level.clamp(0.0, 1.0),
            self.bass.clamp(0.0, 1.0),
            self.beat.clamp(0.0, 1.0),
            self.pan.clamp(-1.0, 1.0),
        ]
    }
}

/// Lightweight WASAPI endpoint meter (`IAudioMeterInformation`) for audio-reactive shaders.
/// Reads system output peak values directly from Windows Audio Engine without loopback capture or FFT.
pub struct SystemAudioMeter {
    com_owned: bool,
    meter: Option<IAudioMeterInformation>,
    last_connect_attempt: Instant,
    envelope: AudioEnvelopeState,
}

impl SystemAudioMeter {
    pub fn new() -> Self {
        // SAFETY: Initializes MTA COM on the shader worker thread; matched by CoUninitialize in Drop.
        let com_owned = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        let meter = Self::try_connect();
        Self {
            com_owned,
            meter,
            last_connect_attempt: Instant::now(),
            envelope: AudioEnvelopeState::default(),
        }
    }

    fn try_connect() -> Option<IAudioMeterInformation> {
        // SAFETY: Queries read-only default render audio endpoint and activates IAudioMeterInformation.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .ok()?;
            device.Activate(CLSCTX_ALL, None).ok()
        }
    }

    /// Samples current system audio output peak and returns `[level, bass_env, beat_pulse, stereo_pan]`.
    pub fn sample(&mut self, dt: f32) -> [f32; 4] {
        if self.meter.is_none() && self.last_connect_attempt.elapsed() >= Duration::from_secs(2) {
            self.last_connect_attempt = Instant::now();
            self.meter = Self::try_connect();
        }

        let mut peak = 0.0f32;
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        let mut disconnected = false;

        if let Some(ref meter) = self.meter {
            // SAFETY: Valid COM interface pointer obtained from IMMDevice::Activate; writes into stack buffers.
            unsafe {
                match meter.GetPeakValue() {
                    Ok(v) => {
                        peak = v;
                        left = v;
                        right = v;
                        if let Ok(ch_count) = meter.GetMeteringChannelCount() {
                            if ch_count >= 2 {
                                let mut ch = [0.0f32; 2];
                                if meter.GetChannelsPeakValues(&mut ch).is_ok() {
                                    left = ch[0];
                                    right = ch[1];
                                }
                            }
                        }
                    }
                    Err(_) => {
                        disconnected = true;
                    }
                }
            }
        }

        if disconnected {
            self.meter = None;
            self.last_connect_attempt = Instant::now();
        }

        self.envelope.update(peak, left, right, dt)
    }
}

impl Drop for SystemAudioMeter {
    fn drop(&mut self) {
        // Release COM interface before uninitializing COM on this thread.
        self.meter = None;
        if self.com_owned {
            // SAFETY: Paired with the successful CoInitializeEx call in SystemAudioMeter::new.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_envelope_responds_to_beat_and_decays_to_zero() {
        let mut env = AudioEnvelopeState::default();
        let silent = env.update(0.0, 0.0, 0.0, 0.016);
        assert_eq!(silent, [0.0, 0.0, 0.0, 0.0]);

        // Sudden loud right-leaning hit should raise level, beat transient, and positive pan.
        let hit = env.update(0.85, 0.2, 0.9, 0.016);
        assert!(hit[0] > 0.25, "level should rise quickly: {:?}", hit);
        assert!(hit[2] > 0.3, "beat pulse should trigger on sudden hit: {:?}", hit);
        assert!(hit[3] > 0.05, "stereo pan should lean right: {:?}", hit);

        // Sustained silence should smoothly decay back near zero.
        let mut tail = hit;
        for _ in 0..90 {
            tail = env.update(0.0, 0.0, 0.0, 0.016);
        }
        assert!(tail[0] < 0.02, "level should decay: {:?}", tail);
        assert!(tail[1] < 0.05, "bass should decay: {:?}", tail);
        assert!(tail[2] < 0.02, "beat should decay: {:?}", tail);
        assert!(tail[3].abs() < 0.02, "pan should recenter: {:?}", tail);
    }
}

use crate::config::FitMode;
use crate::desktop::{
    lower_thread_priority, pump_thread_messages, signal_named_event, trim_process_memory,
    wait_with_message_pump, EmbeddedHost,
};
use bytemuck::{Pod, Zeroable};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use std::fs;
use std::num::NonZeroIsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;
use windows::Win32::Foundation::HWND;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShaderUniforms {
    resolution: [f32; 2],
    time: f32,
    speed: f32,
    /// `[level, bass_env, beat_pulse, stereo_pan]` from WASAPI endpoint meter (all zeros for non-reactive shaders).
    audio: [f32; 4],
    /// `[hue_deg (-180..180), brightness (0.3..1.7), intensity (0.0..2.0), 0.0]`.
    custom: [f32; 4],
}

/// Detects whether a WGSL shader declares or reads the `audio` uniform field so non-reactive
/// shaders pay zero COM/WASAPI overhead.
pub fn shader_uses_audio(source: &str) -> bool {
    source.contains("u.audio") || (source.contains("struct Uniforms") && source.contains("audio:"))
}

#[derive(Clone)]
pub struct RenderControl {
    pub paused: bool,
    pub speed: f32,
    pub fps_limit: u32,
    pub fit: FitMode,
    pub web_keyboard_input: bool,
    pub shader_hue: f32,
    pub shader_brightness: f32,
    pub shader_intensity: f32,
}

fn dx12_instance() -> wgpu::Instance {
    wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..Default::default()
    })
}

fn create_surface_for_hwnd(
    instance: &wgpu::Instance,
    hwnd: HWND,
) -> Result<wgpu::Surface<'static>, String> {
    let raw_val = NonZeroIsize::new(hwnd.0 as isize).ok_or("Invalid HWND")?;
    let raw_window_handle = RawWindowHandle::Win32(Win32WindowHandle::new(raw_val));
    let raw_display_handle = RawDisplayHandle::Windows(WindowsDisplayHandle::new());
    // SAFETY: `hwnd` is a valid non-null Win32 window handle owned by `EmbeddedHost`, which
    // outlives the wgpu `Surface` created inside the same isolated worker loop.
    unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle,
                raw_window_handle,
            })
            .map_err(|e| format!("create_surface_unsafe failed: {}", e))
    }
}

fn init_wgpu_device(
    hwnd: HWND,
    width: u32,
    height: u32,
    igpu_first: bool,
) -> Result<
    (
        wgpu::Surface<'static>,
        wgpu::Device,
        wgpu::Queue,
        wgpu::SurfaceConfiguration,
    ),
    String,
> {
    let instance = dx12_instance();
    let surface = create_surface_for_hwnd(&instance, hwnd)?;
    let pref = if igpu_first {
        wgpu::PowerPreference::LowPower
    } else {
        wgpu::PowerPreference::HighPerformance
    };

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: pref,
        compatible_surface: Some(&surface),
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "No compatible DX12 adapter found".to_string())?;

    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("auvela-wallpaper-device"),
            required_features: wgpu::Features::empty(),
            // Preserve adapter max texture resolution (up to 16384px) so 2K/4K/8K images never hit the 2048px downlevel cap.
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            // Cap DX12 suballocator blocks to 2-4 MiB instead of 64-256 MiB default slabs.
            memory_hints: wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size: (2 * 1024 * 1024)..(4 * 1024 * 1024),
            },
        },
        None,
    ))
    .map_err(|e| format!("request_device failed: {}", e))?;

    let caps = surface.get_capabilities(&adapter);
    let fallback_fmt = caps
        .formats
        .first()
        .copied()
        .ok_or_else(|| "Surface reported zero texture formats".to_string())?;
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| f.is_srgb())
        .unwrap_or(fallback_fmt);
    let alpha_mode = caps
        .alpha_modes
        .first()
        .copied()
        .ok_or_else(|| "Surface reported zero alpha modes".to_string())?;

    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: width.max(1),
        height: height.max(1),
        present_mode: wgpu::PresentMode::Fifo,
        alpha_mode,
        view_formats: vec![],
        desired_maximum_frame_latency: 1,
    };
    surface.configure(&device, &config);
    Ok((surface, device, queue, config))
}

#[allow(clippy::too_many_arguments)]
pub fn run_shader_loop(
    host: &EmbeddedHost,
    width: u32,
    height: u32,
    wgsl_path: String,
    igpu_first: bool,
    stop: Arc<AtomicBool>,
    control: Arc<Mutex<RenderControl>>,
    ready_event: Option<String>,
) -> Result<(), String> {
    let source = fs::read_to_string(&wgsl_path)
        .map_err(|e| format!("Failed reading shader {}: {}", wgsl_path, e))?;

    let wants_audio = shader_uses_audio(&source);
    let mut audio_meter = if wants_audio {
        Some(crate::audio::SystemAudioMeter::new())
    } else {
        None
    };

    pump_thread_messages();
    let (surface, device, queue, config) = init_wgpu_device(host.hwnd, width, height, igpu_first)?;
    host.ensure_behind_icons();

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("wallpaper-wgsl"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });

    let init_u = ShaderUniforms {
        resolution: [config.width as f32, config.height as f32],
        time: 0.0,
        speed: 1.0,
        audio: [0.0; 4],
        custom: [0.0, 1.0, 1.0, 0.0],
    };
    let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("uniforms"),
        contents: bytemuck::bytes_of(&init_u),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });

    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("u-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("u-bg"),
        layout: &bind_group_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform_buf.as_entire_binding(),
        }],
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("wp-pl"),
        bind_group_layouts: &[&bind_group_layout],
        push_constant_ranges: &[],
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("wp-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: config.format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });

    let mut elapsed = 0.0f32;
    let mut last_tick = Instant::now();
    let mut last_z_check = Instant::now();
    let mut rendered_once = false;
    let mut was_paused = false;

    while !stop.load(Ordering::Relaxed) {
        // Pump Win32 messages every frame so Explorer never blocks on our embedded HWND.
        pump_thread_messages();

        if last_z_check.elapsed() >= Duration::from_millis(500) {
            host.ensure_behind_icons();
            last_z_check = Instant::now();
        }

        let ctrl = control.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if ctrl.paused && rendered_once {
            if !was_paused {
                was_paused = true;
                trim_process_memory();
            }
            last_tick = Instant::now();
            wait_with_message_pump(80);
            continue;
        }
        was_paused = false;

        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f32().min(0.1);
        last_tick = now;
        if !ctrl.paused {
            elapsed += dt * ctrl.speed;
        }

        let audio = if ctrl.paused {
            [0.0; 4]
        } else {
            audio_meter.as_mut().map(|m| m.sample(dt)).unwrap_or([0.0; 4])
        };

        let u = ShaderUniforms {
            resolution: [config.width as f32, config.height as f32],
            time: elapsed,
            speed: ctrl.speed,
            audio,
            custom: [
                ctrl.shader_hue.clamp(-180.0, 180.0),
                ctrl.shader_brightness.clamp(0.3, 1.7),
                ctrl.shader_intensity.clamp(0.0, 2.0),
                0.0,
            ],
        };
        queue.write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&u));

        match surface.get_current_texture() {
            Ok(frame) => {
                let suboptimal = frame.suboptimal;
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("shader-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &bind_group, &[]);
                    pass.draw(0..3, 0..1);
                }
                queue.submit(std::iter::once(encoder.finish()));
                frame.present();
                if suboptimal {
                    surface.configure(&device, &config);
                }
                if !rendered_once {
                    rendered_once = true;
                    host.show();
                    if let Some(ref ev) = ready_event {
                        signal_named_event(ev);
                    }
                    lower_thread_priority();
                    // Reclaim naga shader compiler and DX12 init heap pages once pipeline is live.
                    trim_process_memory();
                }
            }
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                surface.configure(&device, &config);
            }
            Err(_) => {
                wait_with_message_pump(16);
            }
        }

        // Wait until next frame while waking immediately on any Win32 cursor/Explorer message.
        let fps = ctrl.fps_limit.clamp(15, 144);
        let frame_budget = Duration::from_secs_f64(1.0 / fps as f64);
        while !stop.load(Ordering::Relaxed) {
            let spent = now.elapsed();
            if spent >= frame_budget {
                break;
            }
            let rem_ms = (frame_budget - spent).as_millis().clamp(1, 33) as u32;
            wait_with_message_pump(rem_ms);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_audio_detection_is_selective_and_uniform_is_48_bytes() {
        assert_eq!(std::mem::size_of::<ShaderUniforms>(), 48);
        assert!(!shader_uses_audio(
            "struct Uniforms { resolution: vec2<f32>, time: f32, speed: f32 };"
        ));
        assert!(shader_uses_audio(
            "struct Uniforms { resolution: vec2<f32>, time: f32, speed: f32, audio: vec4<f32> };"
        ));
        assert!(shader_uses_audio("let pulse = u.audio.x;"));

        // Verify actual bundled shaders keep audio polling strictly gated to ember-pulse.wgsl.
        let ember = fs::read_to_string("shaders/ember-pulse.wgsl").expect("read ember-pulse");
        let dunes = fs::read_to_string("shaders/copper-dunes.wgsl").expect("read copper-dunes");
        let mist = fs::read_to_string("shaders/alpine-mist.wgsl").expect("read alpine-mist");
        let waves = fs::read_to_string("shaders/glass-waves.wgsl").expect("read glass-waves");
        assert!(shader_uses_audio(&ember));
        assert!(!shader_uses_audio(&dunes));
        assert!(!shader_uses_audio(&mist));
        assert!(!shader_uses_audio(&waves));
    }
}

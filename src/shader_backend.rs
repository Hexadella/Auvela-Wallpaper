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
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ImageUniforms {
    scale: [f32; 2],
    _pad: [f32; 2],
}

#[derive(Clone)]
pub struct RenderControl {
    pub paused: bool,
    pub speed: f32,
    pub fps_limit: u32,
    pub fit: FitMode,
    pub web_keyboard_input: bool,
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

        let u = ShaderUniforms {
            resolution: [config.width as f32, config.height as f32],
            time: elapsed,
            speed: ctrl.speed,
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

const IMAGE_WGSL: &str = r#"
struct ImgUniforms {
    scale: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var img_tex: texture_2d<f32>;
@group(0) @binding(1) var img_samp: sampler;
@group(0) @binding(2) var<uniform> u: ImgUniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var verts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(3.0, 1.0)
    );
    var out: VsOut;
    let p = verts[idx];
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let centered = (in.uv - vec2<f32>(0.5, 0.5)) * u.scale + vec2<f32>(0.5, 0.5);
    if (centered.x < 0.0 || centered.x > 1.0 || centered.y < 0.0 || centered.y > 1.0) {
        return vec4<f32>(0.04, 0.045, 0.055, 1.0);
    }
    return textureSample(img_tex, img_samp, centered);
}
"#;

fn compute_fit_scale(fit: &FitMode, img_w: f32, img_h: f32, win_w: f32, win_h: f32) -> [f32; 2] {
    let img_r = img_w / img_h.max(1.0);
    let win_r = win_w / win_h.max(1.0);
    match fit {
        FitMode::Stretch => [1.0, 1.0],
        FitMode::Cover => {
            if win_r > img_r {
                [1.0, img_r / win_r]
            } else {
                [win_r / img_r, 1.0]
            }
        }
        FitMode::Contain => {
            if win_r > img_r {
                [win_r / img_r, 1.0]
            } else {
                [1.0, img_r / win_r]
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_image_loop(
    host: &EmbeddedHost,
    width: u32,
    height: u32,
    img_path: String,
    igpu_first: bool,
    stop: Arc<AtomicBool>,
    control: Arc<Mutex<RenderControl>>,
    ready_event: Option<String>,
) -> Result<(), String> {
    let dyn_img = image::open(&img_path)
        .map_err(|e| format!("Failed opening image {}: {}", img_path, e))?;

    pump_thread_messages();
    let (surface, device, queue, config) = init_wgpu_device(host.hwnd, width, height, igpu_first)?;
    host.ensure_behind_icons();

    let max_dim = device.limits().max_texture_dimension_2d.max(2048);
    let dyn_img = if dyn_img.width() > max_dim || dyn_img.height() > max_dim {
        dyn_img.resize(max_dim, max_dim, image::imageops::FilterType::Lanczos3)
    } else {
        dyn_img
    };
    let rgba = dyn_img.to_rgba8();
    let (img_w, img_h) = rgba.dimensions();

    let size = wgpu::Extent3d {
        width: img_w,
        height: img_h,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("wp-image"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * img_w),
            rows_per_image: Some(img_h),
        },
        size,
    );
    drop(rgba);
    drop(dyn_img);

    let tex_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    let init_fit = control.lock().unwrap_or_else(|e| e.into_inner()).fit.clone();
    let init_u = ImageUniforms {
        scale: compute_fit_scale(
            &init_fit,
            img_w as f32,
            img_h as f32,
            config.width as f32,
            config.height as f32,
        ),
        _pad: [0.0, 0.0],
    };
    let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("img-u"),
        contents: bytemuck::bytes_of(&init_u),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("image-wgsl"),
        source: wgpu::ShaderSource::Wgsl(IMAGE_WGSL.into()),
    });

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("img-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("img-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&tex_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: uniform_buf.as_entire_binding(),
            },
        ],
    });

    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("img-pl"),
        bind_group_layouts: &[&bgl],
        push_constant_ranges: &[],
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("img-pipe"),
        layout: Some(&pl),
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

    let mut last_fit: Option<FitMode> = None;
    let mut last_z_check = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        // Always pump Win32 messages so Explorer never deadlocks on our static image HWND.
        pump_thread_messages();

        if last_z_check.elapsed() >= Duration::from_millis(500) {
            host.ensure_behind_icons();
            last_z_check = Instant::now();
        }

        let cur_fit = control.lock().unwrap_or_else(|e| e.into_inner()).fit.clone();
        if last_fit.as_ref() != Some(&cur_fit) {
            let u = ImageUniforms {
                scale: compute_fit_scale(
                    &cur_fit,
                    img_w as f32,
                    img_h as f32,
                    config.width as f32,
                    config.height as f32,
                ),
                _pad: [0.0, 0.0],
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
                            label: Some("img-pass"),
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
                        pass.set_bind_group(0, &bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    queue.submit(std::iter::once(encoder.finish()));
                    frame.present();
                    if suboptimal {
                        surface.configure(&device, &config);
                    }
                    if last_fit.is_none() {
                        host.show();
                        if let Some(ref ev) = ready_event {
                            signal_named_event(ev);
                        }
                        lower_thread_priority();
                        trim_process_memory();
                    }
                    last_fit = Some(cur_fit);
                }
                Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                    surface.configure(&device, &config);
                }
                Err(_) => {}
            }
        }
        wait_with_message_pump(120);
    }

    Ok(())
}

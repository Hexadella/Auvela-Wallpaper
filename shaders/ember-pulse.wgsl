struct Uniforms {
    resolution: vec2<f32>,
    time: f32,
    speed: f32,
    audio: vec4<f32>,  // x=level, y=bass_env, z=beat_pulse, w=stereo_pan
    custom: vec4<f32>, // x=hue_deg, y=brightness, z=intensity, w=reserved
};

fn rotate_hue(col: vec3<f32>, deg: f32) -> vec3<f32> {
    let rad = deg * 0.017453292;
    let c = cos(rad);
    let s = sin(rad);
    let k = vec3<f32>(0.57735027);
    return max(col * c + cross(k, col) * s + k * dot(k, col) * (1.0 - c), vec3<f32>(0.0));
}

@group(0) @binding(0)
var<uniform> u: Uniforms;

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
    let uv = in.uv;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let t = u.time * 0.65;

    let intensity = clamp(u.custom.z, 0.0, 2.0);
    let level = clamp(u.audio.x * intensity, 0.0, 1.35);
    let bass = clamp(u.audio.y * intensity, 0.0, 1.35);
    let beat = clamp(u.audio.z * intensity, 0.0, 1.35);
    let pan = clamp(u.audio.w, -1.0, 1.0);

    // Centered aspect-corrected coordinates with subtle stereo drift.
    let center = vec2<f32>(0.5 + pan * 0.035, 0.50);
    let p = (uv - center) * vec2<f32>(aspect, 1.0);
    let r = length(p);
    let angle = atan2(p.y, p.x);

    // Deep obsidian slate canvas (linear space for sRGB swapchain) with subtle ember glow breathing with bass.
    let bg_edge = vec3<f32>(0.006, 0.007, 0.011);
    let bg_mid = vec3<f32>(0.028, 0.014, 0.012);
    var col = mix(bg_mid, bg_edge, smoothstep(0.05, 0.85, r));

    let core_glow = exp(-r * (3.1 - bass * 0.9)) * (0.14 + bass * 0.28 + beat * 0.22);
    col += vec3<f32>(0.86, 0.32, 0.12) * core_glow;

    // Three concentric acoustic rings expanding crisply with beat transients.
    for (var i = 0; i < 3; i++) {
        let fi = f32(i);
        let wobble = sin(angle * (3.0 + fi * 2.0) + t * (0.9 - fi * 0.25) + fi * 1.4)
            * (0.008 + level * 0.026);
        let radius = 0.14 + fi * 0.095 + bass * (0.045 + fi * 0.022) + beat * 0.04 + wobble;
        let dist = abs(r - radius);
        let line = exp(-dist * (115.0 - fi * 18.0));
        let halo = exp(-dist * (24.0 - fi * 4.0)) * (0.09 + level * 0.16);
        let ring_tint = mix(
            vec3<f32>(0.98, 0.64, 0.32),
            vec3<f32>(0.82, 0.26, 0.10),
            fi * 0.45
        );
        col += ring_tint * (line * (0.36 + level * 0.56 + beat * 0.36) + halo);
    }

    // Layered horizontal audio horizon ribbons across the center.
    let x = (uv.x - 0.5) * 2.0;
    let envelope = exp(-x * x * 1.35);
    for (var j = 0; j < 4; j++) {
        let fj = f32(j);
        let freq = 2.6 + fj * 1.45;
        let amp = (0.018 + level * 0.075 + beat * 0.035) * envelope * (1.0 - fj * 0.15);
        let phase = t * (1.1 + fj * 0.35) + fj * 1.85;
        let y_wave = 0.50
            + (fj - 1.5) * 0.024
            + sin(x * freq + phase) * amp
            + cos(x * (freq * 1.8) - phase * 0.7) * (amp * 0.42);
        let d = abs(uv.y - y_wave);
        let ribbon = exp(-d * 165.0) * (0.34 + level * 0.58);
        let glow = exp(-d * 30.0) * (0.04 + bass * 0.11);
        let tint = mix(
            vec3<f32>(0.99, 0.72, 0.42),
            vec3<f32>(0.74, 0.22, 0.10),
            fj / 3.0
        );
        col += tint * (ribbon + glow);
    }

    // Gentle filmic shoulder + user hue & brightness controls.
    col = col / (vec3<f32>(1.0) + col * 0.22);
    col = rotate_hue(col, u.custom.x) * clamp(u.custom.y, 0.3, 1.7);
    return vec4<f32>(col, 1.0);
}

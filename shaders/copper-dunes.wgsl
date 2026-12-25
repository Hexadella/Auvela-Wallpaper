struct Uniforms {
    resolution: vec2<f32>,
    time: f32,
    speed: f32,
    _pad: vec4<f32>,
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
    let t = u.time * 0.35;

    // Warm terracotta dusk sky fading to obsidian slate.
    let sky_top = vec3<f32>(0.08, 0.09, 0.12);
    let sky_mid = vec3<f32>(0.36, 0.20, 0.15);
    let sky_low = vec3<f32>(0.76, 0.42, 0.25);
    var col = mix(sky_top, sky_mid, smoothstep(0.0, 0.52, uv.y));
    col = mix(col, sky_low, smoothstep(0.45, 0.85, uv.y));

    // Soft low sun disc behind the farthest dune ridge.
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let intensity = clamp(u.custom.z, 0.0, 2.0);
    let sun_p = (uv - vec2<f32>(0.74, 0.34)) * vec2<f32>(aspect, 1.0);
    let sun_d = length(sun_p);
    col += vec3<f32>(0.96, 0.72, 0.48) * smoothstep(0.18, 0.055, sun_d) * (0.45 * intensity);
    col += vec3<f32>(0.98, 0.82, 0.60) * smoothstep(0.068, 0.062, sun_d) * (0.85 * min(intensity, 1.35));

    // Four overlapping sculptural desert dune ridges.
    for (var i = 0; i < 4; i++) {
        let fi = f32(i);
        let base_y = 0.48 + fi * 0.135;
        let freq = 2.4 + fi * 0.75;
        let drift = t * (0.22 + fi * 0.14);
        let amp_scale = 0.55 + intensity * 0.45;
        let h = base_y
            + sin(uv.x * freq + drift + fi * 1.7) * (0.055 - fi * 0.006) * amp_scale
            + cos(uv.x * (freq * 0.55) - drift * 0.6 + fi) * 0.025 * amp_scale;
        let mask = smoothstep(h - 0.004, h + 0.004, uv.y);

        let lit = vec3<f32>(0.68, 0.32, 0.18) * (1.0 - fi * 0.20);
        let shadow = vec3<f32>(0.09, 0.08, 0.10) * (1.0 - fi * 0.15);
        let ridge_grad = smoothstep(h, h + 0.16, uv.y);
        let slope = cos(uv.x * freq + drift + fi * 1.7) * 0.5 + 0.5;
        let dune_col = mix(mix(shadow, lit, slope * 0.85), shadow, ridge_grad * 0.72);
        col = mix(col, dune_col, mask);
    }

    col = rotate_hue(col, u.custom.x) * clamp(u.custom.y, 0.3, 1.7);
    return vec4<f32>(col, 1.0);
}

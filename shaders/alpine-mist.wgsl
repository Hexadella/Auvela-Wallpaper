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

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash(i);
    let b = hash(i + vec2<f32>(1.0, 0.0));
    let c = hash(i + vec2<f32>(0.0, 1.0));
    let d = hash(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u.time * 0.18;

    let sky_top = vec3<f32>(0.11, 0.15, 0.19);
    let sky_low = vec3<f32>(0.42, 0.50, 0.55);
    var col = mix(sky_top, sky_low, smoothstep(0.0, 0.72, uv.y));

    let intensity = clamp(u.custom.z, 0.0, 2.0);
    for (var i = 0; i < 5; i++) {
        let fi = f32(i);
        let y0 = 0.34 + fi * 0.125;
        let x = uv.x * (3.2 + fi * 1.1) + fi * 2.3;
        let ridge = y0
            - abs(sin(x * 0.8) * 0.09)
            - noise(vec2<f32>(x * 2.2, fi * 3.0)) * 0.055;
        let mask = smoothstep(ridge - 0.003, ridge + 0.003, uv.y);

        let depth = fi / 4.0;
        let pine = mix(vec3<f32>(0.24, 0.31, 0.35), vec3<f32>(0.05, 0.08, 0.09), depth);
        let fog_band = noise(vec2<f32>(uv.x * 4.0 + t * (0.6 + fi * 0.25), uv.y * 5.0 + fi));
        let fog = smoothstep(ridge + 0.12, ridge - 0.02, uv.y) * fog_band * (0.45 * intensity);
        let layer_col = mix(pine, vec3<f32>(0.58, 0.66, 0.70), clamp(fog * (1.0 - depth * 0.55), 0.0, 1.0));
        col = mix(col, layer_col, mask);
    }

    col = rotate_hue(col, u.custom.x) * clamp(u.custom.y, 0.3, 1.7);
    return vec4<f32>(col, 1.0);
}

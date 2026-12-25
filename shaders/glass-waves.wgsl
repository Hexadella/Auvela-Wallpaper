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
    let t = u.time * 0.45;

    var col = mix(vec3<f32>(0.055, 0.06, 0.075), vec3<f32>(0.11, 0.12, 0.145), uv.y);

    // Sculptural smoked obsidian and brushed copper glass sheets.
    let intensity = clamp(u.custom.z, 0.0, 2.0);
    for (var i = 0; i < 6; i++) {
        let fi = f32(i);
        let phase = t * (0.32 + fi * 0.06) + fi * 1.15;
        let curve = 0.15 + fi * 0.135
            + sin(uv.y * 3.1 + phase) * 0.085
            + cos(uv.y * 1.4 - phase * 0.5) * 0.04;
        let dist = uv.x - curve;

        // Sharp rim highlight on the glass edge plus soft frosted falloff.
        let rim = exp(-abs(dist) * 58.0);
        let body = smoothstep(-0.01, 0.18, dist) * (1.0 - smoothstep(0.18, 0.42, dist));
        let tint = select(
            vec3<f32>(0.55, 0.58, 0.65),
            vec3<f32>(0.88, 0.44, 0.24),
            (i % 2) == 0
        );
        col += tint * body * (0.16 * intensity);
        col += mix(tint, vec3<f32>(0.98, 0.86, 0.76), 0.45) * rim * (0.42 * intensity);
    }

    col = rotate_hue(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), u.custom.x) * clamp(u.custom.y, 0.3, 1.7);
    return vec4<f32>(col, 1.0);
}

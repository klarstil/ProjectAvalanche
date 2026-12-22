struct PresentParams {
    paper_white: f32,
    headroom: f32,
    fade_alpha: f32,
    fade_grey: f32,
};

struct FullOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var scene_tex: texture_2d<f32>;
@group(0) @binding(1) var scene_sampler: sampler;
@group(0) @binding(2) var ui_tex: texture_2d<f32>;
@group(0) @binding(3) var<uniform> p: PresentParams;

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FullOut {
    let uv = vec2(f32(i >> 1u), f32(i & 1u)) * 2.0;
    var out: FullOut;
    out.position = vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

@fragment
fn fs_present(in: FullOut) -> @location(0) vec4<f32> {
    let scene = textureSampleLevel(scene_tex, scene_sampler, in.uv, 0.0).rgb;
    let ui = textureSampleLevel(ui_tex, scene_sampler, in.uv, 0.0);
    let a = clamp(ui.a, 0.0, 1.0);
    let rgb = ui.rgb * max(p.paper_white, 0.0) + scene * (1.0 - a);
    let fade = clamp(p.fade_alpha, 0.0, 1.0);
    if (fade <= 0.0) {
        return vec4<f32>(rgb, 1.0);
    }
    let code = to_gamma(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    let faded = mix(code, vec3<f32>(clamp(p.fade_grey, 0.0, 1.0)), fade);
    return vec4<f32>(to_linear(faded), 1.0);
}

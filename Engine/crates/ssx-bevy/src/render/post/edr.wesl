struct EdrParams {
    headroom: f32,
    paper_white: f32,
    knee_start: f32,
    enabled: f32,
}

fn safe_srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let x = max(c, vec3<f32>(0.0));
    return select(pow((x + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4)), x / vec3<f32>(12.92), x <= vec3<f32>(0.04045));
}

fn linear_srgb_to_p3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.82246197 * c.x + 0.03319410 * c.y + 0.01708263 * c.z,
        0.17753803 * c.x + 0.96680590 * c.y + 0.07239744 * c.z,
        0.00000000 * c.x + 0.00000000 * c.y + 0.91051993 * c.z,
    );
}

fn edr_tonemap_channel(x: f32, knee: f32, top: f32) -> f32 {
    if (x <= 1.0) {
        return 1.0;
    }
    let span = max(top - 1.0, 1.0e-4);
    let k = max(1.0 - knee, 0.05);
    let e = x - 1.0;
    return 1.0 + span * (e / (e + k * span));
}

fn edr_shoulder(radiance: vec3<f32>, white: f32, knee: f32, headroom: f32) -> f32 {
    let luma = dot(radiance, vec3<f32>(0.2126, 0.7152, 0.0722));
    let norm = luma / max(white, 1.0e-4);
    return edr_tonemap_channel(norm, knee, headroom);
}

fn tonemap_ssx_edr(code: vec3<f32>, radiance: vec3<f32>, white: f32, edr: EdrParams) -> vec3<f32> {
    let base = linear_srgb_to_p3(safe_srgb_to_linear(clamp(code, vec3<f32>(0.0), vec3<f32>(1.0)))) * edr.paper_white;
    if (edr.enabled < 0.5) {
        return base;
    }
    let gain = edr_shoulder(radiance, white, edr.knee_start, edr.headroom);
    let luma = max(dot(base, vec3<f32>(0.2126, 0.7152, 0.0722)), 1.0e-5);
    let ratio = base / luma;
    let span = max(edr.headroom - 1.0, 1.0e-4);
    let desat = 0.28 * saturate((gain - 1.0) / span);
    let mixed = mix(ratio, vec3<f32>(1.0), desat);
    let out = mixed * (luma * gain);
    return clamp(out, vec3<f32>(0.0), vec3<f32>(edr.headroom * edr.paper_white));
}

fn encode_ssx_ui_edr(s: vec4<f32>) -> vec4<f32> {
    let a = clamp(s.a, 0.0, 1.0);
    if (a <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let straight = safe_srgb_to_linear(clamp(s.rgb / max(a, 1.0e-4), vec3<f32>(0.0), vec3<f32>(1.0)));
    let lin = linear_srgb_to_p3(straight);
    return vec4<f32>(lin * a, a);
}

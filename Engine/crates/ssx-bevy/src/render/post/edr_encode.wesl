import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::render::post::edr::{EdrParams, linear_srgb_to_p3};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<uniform> edr: EdrParams;

@fragment
fn edr_encode_pass(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let c = clamp(textureLoad(src, vec2<i32>(floor(in.position.xy)), 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(linear_srgb_to_p3(c) * edr.paper_white, 1.0);
}

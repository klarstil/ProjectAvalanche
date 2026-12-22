//! Project Avalanche patch T54 hook: a render-world system that encodes a one-shot
//! `MTLBlitCommandEncoder.optimizeContentsForGPUAccess:` for each newly prepared `GpuImage`.
//!
//! Off by default (`SSX_OPTIMIZE_GPU_TEXTURES=1` enables it): the Metal backend implicitly optimizes
//! `.private` textures, so this is an experimental/measurement switch. It runs off the render graph's
//! encoder (its own command encoder submitted to the queue after `prepare_assets::<GpuImage>`).

use bevy::prelude::*;
use bevy::render::RenderApp;

fn enabled() -> bool {
    std::env::var("SSX_OPTIMIZE_GPU_TEXTURES")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

pub struct MetalOptimizePlugin;

impl Plugin for MetalOptimizePlugin {
    fn build(&self, app: &mut App) {
        if !enabled() {
            return;
        }
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        metal::register(render);
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
mod metal {
    use std::collections::HashSet;

    use bevy::asset::AssetId;
    use bevy::image::Image;
    use bevy::prelude::*;
    use bevy::render::render_asset::{prepare_assets, RenderAssets};
    use bevy::render::renderer::{RenderDevice, RenderQueue};
    use bevy::render::texture::GpuImage;
    use bevy::render::{Render, RenderSystems};

    pub fn register(render: &mut bevy::app::SubApp) {
        render.add_systems(
            Render,
            optimize_new_textures.in_set(RenderSystems::PrepareAssets).after(prepare_assets::<GpuImage>),
        );
    }

    fn optimize_new_textures(
        device: Res<RenderDevice>,
        queue: Res<RenderQueue>,
        gpu_images: Res<RenderAssets<GpuImage>>,
        mut seen: Local<HashSet<AssetId<Image>>>,
    ) {
        let fresh: Vec<AssetId<Image>> =
            gpu_images.iter().filter(|(id, _)| seen.insert(*id)).map(|(id, _)| id).collect();
        if fresh.is_empty() {
            return;
        }
        let mut encoder =
            device.wgpu_device().create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let mut any = false;
        for id in fresh {
            let Some(image) = gpu_images.get(id) else { continue };
            // SAFETY: `as_hal`/`as_hal_mut` are valid on the active Metal backend; the texture is a
            // live `GpuImage` and `raw_handle` borrows it for the encoder's lifetime.
            unsafe {
                let Some(hal_tex) = image.texture.as_hal::<wgpu::hal::api::Metal>() else { continue };
                let raw = hal_tex.raw_handle();
                encoder.as_hal_mut::<wgpu::hal::api::Metal, _, _>(|enc| {
                    if let Some(enc) = enc {
                        enc.optimize_contents_for_gpu_access(raw);
                        any = true;
                    }
                });
            }
        }
        if any {
            queue.submit([encoder.finish()]);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "tvos")))]
mod metal {
    pub fn register(_render: &mut bevy::app::SubApp) {}
}

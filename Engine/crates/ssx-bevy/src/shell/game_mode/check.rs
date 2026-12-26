use std::path::{Path, PathBuf};

use anyhow::Context;
use bevy::prelude::{Commands, On, Res, ResMut, Resource, Vec2, error, info};
use bevy::render::MainWorld;
use bevy::render::render_resource::{PipelineCache, TextureFormat};
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};

use crate::ui;

pub fn ui_cover(frame: &ui::UiFrame) -> Option<usize> {
    let vp = frame.viewport.as_vec2();
    if vp.x <= 0.0 || vp.y <= 0.0 {
        return None;
    }
    let mut masks = 0i32;
    let mut in_mask = false;
    for (i, op) in frame.ops.iter().enumerate() {
        let (draw, first_index, index_count, base_vertex) = match *op {
            ui::UiOp::MaskBegin | ui::UiOp::MaskPopBegin => {
                in_mask = true;
                continue;
            }
            ui::UiOp::MaskEnd => {
                (in_mask, masks) = (false, masks + 1);
                continue;
            }
            ui::UiOp::MaskPopEnd => {
                (in_mask, masks) = (false, masks - 1);
                continue;
            }
            ui::UiOp::Draw {
                draw,
                first_index,
                index_count,
                base_vertex,
                texture: ui::UiTexture::None,
                blend: ui::UiBlend::Normal,
            } => (draw, first_index, index_count, base_vertex),
            ui::UiOp::Draw { .. } => continue,
        };
        let Some(d) = frame.draws.get(draw as usize) else { continue };
        let alpha = (d[27] * d[11] + d[15]).clamp(0.0, 1.0);
        if in_mask || masks > 0 || d[22] != 0.0 || alpha < 0.99 {
            continue;
        }
        let point = |k: u32| -> Option<Vec2> {
            let index = *frame.indices.get(k as usize)? as i64 + i64::from(base_vertex);
            let [x, y] = *frame.vertices.get(usize::try_from(index).ok()?)?;
            Some(Vec2::new(d[0] * x + d[2] * y + d[4], d[1] * x + d[3] * y + d[5]))
        };
        let (mut lo, mut hi, mut area) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN), 0.0);
        for t in (first_index..first_index + index_count).step_by(3) {
            let (Some(a), Some(b), Some(c)) = (point(t), point(t + 1), point(t + 2)) else { continue };
            area += (b - a).perp_dot(c - a).abs() * 0.5;
            lo = lo.min(a).min(b).min(c);
            hi = hi.max(a).max(b).max(c);
        }
        let covers = lo.x <= vp.x * 0.02 && lo.y <= vp.y * 0.02 && hi.x >= vp.x * 0.98 && hi.y >= vp.y * 0.98;
        if covers && area >= 0.9 * vp.x * vp.y {
            return Some(i);
        }
    }
    None
}

#[derive(Resource, Default)]
pub struct UiPipelinesReady(pub bool);

pub fn report_pipelines(mut main_world: ResMut<MainWorld>, pipelines: Res<PipelineCache>) {
    if let Some(mut ready) = main_world.get_resource_mut::<UiPipelinesReady>() {
        ready.0 = pipelines.waiting_pipelines().next().is_none();
    }
}

pub fn ride_shot_path(dir: &Path, ride: u32, t: f32) -> PathBuf {
    let ms = (f64::from(t) * 1000.0).round();
    let name = if ms % 1000.0 == 0.0 {
        format!("game2_ride{ride}_{}.png", ms as u64 / 1000)
    } else {
        format!("game2_ride{ride}_{}ms.png", ms as u64)
    };
    dir.join(name)
}

pub fn screenshot(commands: &mut Commands, path: PathBuf, check_world: bool) {
    info!("screenshot {}", path.display());
    commands.spawn(Screenshot::primary_window()).observe(
        move |c: On<ScreenshotCaptured>, mut check: ResMut<WorldCheck>, edr: Option<Res<crate::render::edr::EdrConfig>>| {
            let status = capture_image(&c.image, edr.as_deref().copied().unwrap_or_default())
                .and_then(|image| image.try_into_dynamic().context("converting the captured frame"))
                .and_then(|img| {
                    let rgb = img.to_rgb8();
                    if check_world {
                        check.check(rgb.width(), rgb.height(), rgb.as_raw(), &path);
                    }
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
                    }
                    rgb.save(&path).with_context(|| format!("writing {}", path.display()))
                });
            if let Err(e) = status {
                error!("saving the screenshot failed: {e:#}");
            }
        },
    );
}

/// Converts the captured window image to sRGB 8-bit. The HDR/EDR surface is linear Display P3 scaled by
/// `paper_white`; encoding it like an 8-bit sRGB capture keeps screenshots and the world check in displayed code space
/// instead of writing the linear values raw (which made every capture look almost black).
fn capture_image(image: &bevy::image::Image, edr: crate::render::edr::EdrConfig) -> anyhow::Result<bevy::image::Image> {
    use bevy::asset::RenderAssetUsages;
    use bevy::render::render_resource::{Extent3d, TextureDimension};
    let (w, h) = (image.width(), image.height());
    let size = Extent3d { width: w, height: h, depth_or_array_layers: 1 };
    if image.texture_descriptor.format == TextureFormat::Rgba16Float {
        let data = image.data.as_ref().context("the captured frame has no pixel data")?;
        let white = edr.params(crate::render::edr::headroom()).paper_white.max(1.0e-4);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for px in data.chunks_exact(8) {
            let p = |i: usize| half::f16::from_le_bytes([px[i], px[i + 1]]).to_f32() / white;
            let (r, g, b) = (p(0), p(2), p(4));
            // Inverse of `edr.wesl`'s linear sRGB → linear Display P3 matrix, then the sRGB transfer function.
            let sr = 1.22494015 * r - 0.04205682 * g - 0.01963756 * b;
            let sg = -0.22494015 * r + 1.04205682 * g - 0.07863604 * b;
            let sb = 1.09827360 * b;
            let enc = |v: f32| {
                let x = v.clamp(0.0, 1.0);
                let c = if x <= 0.0031308 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
                (c * 255.0 + 0.5) as u8
            };
            rgba.extend_from_slice(&[enc(sr), enc(sg), enc(sb), 255]);
        }
        return Ok(bevy::image::Image::new(
            size,
            TextureDimension::D2,
            rgba,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        ));
    }
    let rgba = image.clone().try_into_dynamic().context("converting the captured frame")?.to_rgba8().into_raw();
    Ok(bevy::image::Image::new(
        size,
        TextureDimension::D2,
        rgba,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    ))
}

#[derive(Resource, Default)]
pub struct WorldCheck {
    pub shots: u32,
    pub covered: Vec<String>,
}

impl WorldCheck {
    pub const COVERED: f32 = 0.9;

    pub fn measure(width: u32, height: u32, rgb: &[u8]) -> (f32, [u8; 3]) {
        let (w, h) = (width as usize, height as usize);
        let px = |x: usize, y: usize| -> [u8; 3] {
            let i = (y * w + x) * 3;
            rgb.get(i..i + 3).map_or([0; 3], |p| [p[0], p[1], p[2]])
        };
        let (x0, y0) = (w * 3 / 8, h * 3 / 8);
        let (x1, y1) = ((w * 5 / 8).max(x0 + 1).min(w), (h * 5 / 8).max(y0 + 1).min(h));
        let (mut black, mut n) = (0usize, 0usize);
        for y in y0..y1 {
            for x in x0..x1 {
                n += 1;
                black += usize::from(px(x, y).iter().all(|&c| c <= 2));
            }
        }
        (black as f32 / n.max(1) as f32, px(w / 2, h / 2))
    }

    pub fn covered_by_ui(&mut self, path: &Path, op: usize) {
        error!(
            "world check: {}: the UI covers the level's world (an opaque full-screen fill, UI op {op})",
            path.display()
        );
        self.covered.push(format!("{} (the UI)", path.display()));
    }

    fn check(&mut self, width: u32, height: u32, rgb: &[u8], path: &Path) {
        let (share, centre) = Self::measure(width, height, rgb);
        self.shots += 1;
        if share >= Self::COVERED {
            error!(
                "world check: {}: {:.1} % of the centre region is black (centre pixel {centre:?}): the level's world is \
                 covered or not drawn",
                path.display(),
                share * 100.0
            );
            self.covered.push(path.display().to_string());
        } else {
            info!(
                "world check: {}: {:.1} % of the centre region black, centre pixel {centre:?}",
                path.display(),
                share * 100.0
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bevy::prelude::{UVec2, default};

    use super::*;

    fn frame(rect: [f32; 4], a: f32, masked: bool) -> ui::UiFrame {
        let mut d = [0.0f32; ui::DRAW_FLOATS];
        d[0] = 1.0;
        d[3] = 1.0;
        d[8..12].copy_from_slice(&[1.0; 4]);
        d[27] = a;
        let [x0, y0, x1, y1] = rect;
        let draw = ui::UiOp::Draw {
            draw: 0,
            first_index: 0,
            index_count: 6,
            base_vertex: 0,
            texture: ui::UiTexture::None,
            blend: ui::UiBlend::Normal,
        };
        let ops = if masked {
            vec![ui::UiOp::MaskBegin, ui::UiOp::MaskEnd, draw, ui::UiOp::MaskPopBegin, ui::UiOp::MaskPopEnd]
        } else {
            vec![draw]
        };
        ui::UiFrame {
            viewport: UVec2::new(1280, 720),
            vertices: Arc::new(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]),
            indices: Arc::new(vec![0, 1, 2, 0, 2, 3]),
            draws: Arc::new(vec![d]),
            ops: Arc::new(ops),
            ..default()
        }
    }

    #[test]
    fn ui_cover_finds_an_opaque_full_screen_fill_only() {
        let full = [0.0, 0.0, 1280.0, 720.0];
        assert_eq!(ui_cover(&frame(full, 1.0, false)), Some(0));
        assert_eq!(ui_cover(&frame(full, 0.5, false)), None);
        assert_eq!(ui_cover(&frame(full, 1.0, true)), None);
        assert_eq!(ui_cover(&frame([0.0, 0.0, 640.0, 720.0], 1.0, false)), None);
    }

    #[test]
    fn a_ride_shot_at_a_fraction_of_a_second_keeps_its_milliseconds() {
        let d = Path::new("out");
        assert_eq!(ride_shot_path(d, 1, 2.0), d.join("game2_ride1_2.png"));
        assert_eq!(ride_shot_path(d, 1, 2.999_999_8), d.join("game2_ride1_3.png"));
        assert_eq!(ride_shot_path(d, 2, 2.6166), d.join("game2_ride2_2617ms.png"));
        assert_eq!(ride_shot_path(d, 1, 0.5), d.join("game2_ride1_500ms.png"));
    }

    #[test]
    fn world_check_measures_the_centre_region() {
        let (w, h) = (64u32, 36u32);
        let black = vec![0u8; (w * h * 3) as usize];
        assert_eq!(WorldCheck::measure(w, h, &black), (1.0, [0, 0, 0]));
        let night = [4u8, 9, 14].repeat((w * h) as usize);
        assert_eq!(WorldCheck::measure(w, h, &night), (0.0, [4, 9, 14]));
    }

    #[test]
    fn a_float_capture_is_encoded_to_srgb() {
        use bevy::asset::RenderAssetUsages;
        use bevy::image::Image;
        use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
        let p3 = [0.43636935_f32, 0.608370685, 0.455259965];
        let mut data = Vec::new();
        for c in [p3[0], p3[1], p3[2], 1.0] {
            data.extend_from_slice(&half::f16::from_f32(c).to_le_bytes());
        }
        let image = Image::new(
            Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            TextureDimension::D2,
            data,
            TextureFormat::Rgba16Float,
            RenderAssetUsages::default(),
        );
        let edr = crate::render::edr::EdrConfig { enabled: false, paper_white: 1.0, knee_start: 0.8 };
        let encoded = capture_image(&image, edr).unwrap();
        assert_eq!(encoded.texture_descriptor.format, TextureFormat::Rgba8UnormSrgb);
        let rgb = encoded.try_into_dynamic().unwrap().to_rgb8();
        let p = rgb.get_pixel(0, 0).0;
        assert!(
            p[..3].iter().all(|v| v.abs_diff(188) <= 1),
            "sRGB mid-grey from linear P3: {p:?}"
        );
    }
}

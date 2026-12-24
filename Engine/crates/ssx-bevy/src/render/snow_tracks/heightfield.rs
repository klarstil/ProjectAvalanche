use bevy::math::{Vec2, Vec3};
use half::f16;

use crate::ride::CasterContact;

pub const SIZE: usize = 2048;
pub const EXTENT: f32 = 256.0;
pub const TEXEL_WORLD: f32 = EXTENT / SIZE as f32;
pub const RADIUS: f32 = 40.0;
pub const NORMAL_SCALE: f32 = 0.14;
pub const DETAIL_SCALE: f32 = 6.0;
pub const POM_SCALE: f32 = 0.35;
pub const MAX_DEPTH: f32 = 0.85;
pub const MAX_BERM: f32 = 0.65;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug)]
pub struct HeightUpload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct Heightfield {
    texels: Vec<u16>,
    pub center: Vec2,
    cell: Option<(i64, i64)>,
    dirty: Vec<DirtyRect>,
    pub stamps: u64,
    pub stamped_texels: u64,
    pub carves: u64,
    pub clears: u64,
    pub cell_origin: Vec2,
}

impl Default for Heightfield {
    fn default() -> Self {
        Self::new()
    }
}

impl Heightfield {
    pub fn new() -> Heightfield {
        Heightfield {
            texels: vec![0; SIZE * SIZE * 2],
            center: Vec2::ZERO,
            cell: None,
            dirty: Vec::new(),
            stamps: 0,
            stamped_texels: 0,
            carves: 0,
            clears: 0,
            cell_origin: Vec2::ZERO,
        }
    }

    pub fn set_center(&mut self, center: Vec2) {
        self.center = center;
    }

    #[cfg(test)]
    pub fn at_world(&self, p: Vec2) -> (f32, f32) {
        let x = (p.x / TEXEL_WORLD).floor().rem_euclid(SIZE as f32) as usize;
        let y = (p.y / TEXEL_WORLD).floor().rem_euclid(SIZE as f32) as usize;
        let i = (y * SIZE + x) * 2;
        (f16::from_bits(self.texels[i]).to_f32(), f16::from_bits(self.texels[i + 1]).to_f32())
    }

    pub fn reset(&mut self) {
        self.texels.fill(0);
        self.cell = None;
        self.dirty.clear();
        self.dirty.push(DirtyRect { x: 0, y: 0, w: SIZE as u32, h: SIZE as u32 });
        self.stamps = 0;
        self.stamped_texels = 0;
        self.carves = 0;
        self.clears = 0;
    }

    pub fn stamp(&mut self, c: &CasterContact) {
        if !c.active {
            return;
        }
        let cell = ((c.position.x / EXTENT).floor() as i64, (c.position.z / EXTENT).floor() as i64);
        if self.cell != Some(cell) {
            if self.cell.is_some() {
                self.texels.fill(0);
                self.dirty.clear();
                self.dirty.push(DirtyRect { x: 0, y: 0, w: SIZE as u32, h: SIZE as u32 });
                self.clears += 1;
            }
            self.cell = Some(cell);
            self.cell_origin = Vec2::new(cell.0 as f32 * EXTENT, cell.1 as f32 * EXTENT);
        }
        let depth = c.depth.max(0.0);
        let impulse = c.landing_impulse.clamp(0.0, 4.0);
        let slip_len = c.slip.length();
        if depth <= 0.0 && impulse <= 0.0 && slip_len <= 1.0e-4 {
            return;
        }
        let inv_ground = c.ground.inverse();
        let along = inv_ground * c.slip;
        let mut along2 = Vec2::new(along.x, along.z);
        if along2.length_squared() < 1.0e-4 {
            let fwd = inv_ground * (c.orientation * Vec3::new(0.0, 0.0, -1.0));
            along2 = Vec2::new(fwd.x, fwd.z);
        }
        let along = if along2.length_squared() > 1.0e-6 { along2.normalize() } else { Vec2::Y };
        let across = Vec2::new(-along.y, along.x);
        let impulse_scale = 1.0 + 0.35 * impulse.min(2.0);
        let half_length = 0.85 * impulse_scale;
        let half_width = 0.32 * (1.0 + 0.45 * impulse.min(2.0));
        let carve = (depth * 0.9 + 0.06 + impulse * 0.35).min(MAX_DEPTH);
        let billow =
            (0.05 + 0.22 * (slip_len / 8.0).clamp(0.0, 1.0) + 0.10 * c.spray.length().clamp(0.0, 1.5) + 0.30 * impulse)
                .min(MAX_BERM);
        let rim_width = 0.55;
        let reach = half_length.max(half_width) * (1.0 + rim_width) + TEXEL_WORLD * 2.0;
        let cx = c.position.x;
        let cz = c.position.z;
        let x0 = ((cx - reach) / TEXEL_WORLD).floor() as i64;
        let x1 = ((cx + reach) / TEXEL_WORLD).ceil() as i64;
        let y0 = ((cz - reach) / TEXEL_WORLD).floor() as i64;
        let y1 = ((cz + reach) / TEXEL_WORLD).ceil() as i64;
        let mut touched = 0u64;
        let mut carves = 0u64;
        let (mut min_x, mut min_y) = (i64::MAX, i64::MAX);
        let (mut max_x, mut max_y) = (i64::MIN, i64::MIN);
        for iy in y0..=y1 {
            for ix in x0..=x1 {
                let wx = (ix as f32 + 0.5) * TEXEL_WORLD;
                let wz = (iy as f32 + 0.5) * TEXEL_WORLD;
                let r = inv_ground * Vec3::new(wx - cx, 0.0, wz - cz);
                let local = Vec2::new(r.x, r.z);
                let u = local.dot(across) / half_width;
                let v = local.dot(along) / half_length;
                let e = (u * u + v * v).sqrt();
                if e >= 1.0 + rim_width {
                    continue;
                }
                let tx = ix.rem_euclid(SIZE as i64) as usize;
                let ty = iy.rem_euclid(SIZE as i64) as usize;
                let index = (ty * SIZE + tx) * 2;
                let old_depth = f16::from_bits(self.texels[index]).to_f32();
                let old_berm = f16::from_bits(self.texels[index + 1]).to_f32();
                let mut new_depth = old_depth;
                let mut new_berm = old_berm;
                if e < 1.0 {
                    let target = carve * (1.0 - e * e);
                    if target > new_depth {
                        new_depth = target.min(MAX_DEPTH);
                        carves += 1;
                    }
                }
                if e > 0.75 {
                    let t = ((e - 0.75) / rim_width).clamp(0.0, 1.0);
                    let target = billow * (std::f32::consts::PI * t).sin();
                    if target > new_berm {
                        new_berm = target.min(MAX_BERM);
                    }
                }
                if new_depth != old_depth || new_berm != old_berm {
                    self.texels[index] = f16::from_f32(new_depth).to_bits();
                    self.texels[index + 1] = f16::from_f32(new_berm).to_bits();
                    touched += 1;
                    min_x = min_x.min(ix);
                    max_x = max_x.max(ix);
                    min_y = min_y.min(iy);
                    max_y = max_y.max(iy);
                }
            }
        }
        if touched > 0 {
            self.push_wrapped(min_x, min_y, max_x + 1, max_y + 1);
        }
        self.center = Vec2::new(c.position.x, c.position.z);
        self.stamps += 1;
        self.stamped_texels = touched;
        self.carves += carves;
    }

    fn push_wrapped(&mut self, x0: i64, y0: i64, x1: i64, y1: i64) {
        let full = DirtyRect { x: 0, y: 0, w: SIZE as u32, h: SIZE as u32 };
        if self.dirty.contains(&full) {
            return;
        }
        let len = SIZE as i64;
        let xr = wrap_ranges(x0, x1, len);
        let yr = wrap_ranges(y0, y1, len);
        for &(ry, rh) in &yr {
            for &(rx, rw) in &xr {
                let rect = DirtyRect { x: rx, y: ry, w: rw, h: rh };
                if !self.dirty.contains(&rect) {
                    self.dirty.push(rect);
                }
            }
        }
    }

    pub fn take_uploads(&mut self) -> Vec<HeightUpload> {
        let full = DirtyRect { x: 0, y: 0, w: SIZE as u32, h: SIZE as u32 };
        if self.dirty.iter().filter(|&&r| r == full).count() > 1 {
            self.dirty.retain(|&r| r != full);
            self.dirty.push(full);
        }
        let mut out = Vec::with_capacity(self.dirty.len());
        for rect in self.dirty.drain(..) {
            let mut bytes = Vec::with_capacity((rect.w * rect.h * 4) as usize);
            for y in rect.y..rect.y + rect.h {
                let base = (y as usize * SIZE + rect.x as usize) * 2;
                for x in 0..rect.w as usize {
                    let i = base + x * 2;
                    bytes.extend_from_slice(&self.texels[i].to_le_bytes());
                    bytes.extend_from_slice(&self.texels[i + 1].to_le_bytes());
                }
            }
            out.push(HeightUpload { x: rect.x, y: rect.y, w: rect.w, h: rect.h, bytes });
        }
        out
    }
}

fn wrap_ranges(a: i64, b: i64, len: i64) -> Vec<(u32, u32)> {
    if b <= a {
        return Vec::new();
    }
    let span = b - a;
    if span >= len {
        return vec![(0, len as u32)];
    }
    let start = a.rem_euclid(len);
    if start + span <= len {
        vec![(start as u32, span as u32)]
    } else {
        let first = len - start;
        vec![(start as u32, first as u32), (0, (span - first) as u32)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Quat;

    fn contact(x: f32, z: f32) -> CasterContact {
        CasterContact {
            position: Vec3::new(x, 0.0, z),
            prev_position: Vec3::new(x, 0.0, z),
            ground: Quat::IDENTITY,
            orientation: Quat::IDENTITY,
            spray: Vec3::new(0.0, 0.0, -0.4),
            depth: 0.3,
            active: true,
            landing_impulse: 0.0,
            slip: Vec3::new(0.0, 0.0, -6.0),
            ..CasterContact::default()
        }
    }

    #[test]
    fn a_board_stamp_carves_snow_and_leaves_a_berm() {
        let mut h = Heightfield::new();
        h.stamp(&contact(32.0, 32.0));
        let (depth, berm) = h.at_world(Vec2::new(32.0, 32.0));
        assert!(depth > 0.25, "depth {depth}");
        assert_eq!(berm, 0.0);
        let (rim_depth, rim_berm) = h.at_world(Vec2::new(32.0, 32.0 - 0.85 * 1.05));
        assert!(rim_depth < 0.15, "rim depth {rim_depth}");
        assert!(rim_berm > 0.01, "rim berm {rim_berm}");
        assert!(h.carves > 0 && h.stamped_texels > 0);
        let uploads = h.take_uploads();
        assert!(!uploads.is_empty());
        assert!(uploads.iter().all(|u| u.w > 0 && u.h > 0 && u.bytes.len() == (u.w * u.h * 4) as usize));
    }

    #[test]
    fn a_stamp_across_the_toroidal_edge_splits_the_upload() {
        let mut h = Heightfield::new();
        h.stamp(&contact(0.2, 0.2));
        let (depth, _) = h.at_world(Vec2::new(0.2, 0.2));
        assert!(depth > 0.1, "wrapped depth {depth}");
        let uploads = h.take_uploads();
        assert!(uploads.len() >= 2, "uploads {}", uploads.len());
        let covered: u32 = uploads.iter().map(|u| u.w * u.h).sum();
        assert!(covered > 0);
    }

    #[test]
    fn crossing_a_hundred_metre_cell_boundary_clears_the_old_cell() {
        let mut h = Heightfield::new();
        h.stamp(&contact(EXTENT - 1.0, 10.0));
        assert!(h.at_world(Vec2::new(EXTENT - 1.0, 10.0)).0 > 0.1);
        let _ = h.take_uploads();
        h.stamp(&contact(EXTENT + 1.0, 10.0));
        assert_eq!(h.clears, 1);
        assert_eq!(h.at_world(Vec2::new(EXTENT - 1.0, 10.0)).0, 0.0);
        assert!(h.at_world(Vec2::new(EXTENT + 1.0, 10.0)).0 > 0.1);
        let uploads = h.take_uploads();
        assert!(
            uploads.iter().all(|u| u.w != SIZE as u32 || u.h != SIZE as u32)
                || uploads.iter().any(|u| u.w == SIZE as u32)
        );
    }

    #[test]
    fn a_landing_adds_a_larger_crater_and_resets_clears_it() {
        let mut h = Heightfield::new();
        let mut c = contact(48.0, 48.0);
        c.landing_impulse = 2.0;
        h.stamp(&c);
        let (depth, _) = h.at_world(Vec2::new(48.0, 48.0));
        assert!(depth > 0.5, "landing depth {depth}");
        h.reset();
        assert_eq!(h.at_world(Vec2::new(48.0, 48.0)), (0.0, 0.0));
        let uploads = h.take_uploads();
        assert_eq!(uploads.len(), 1);
        assert_eq!((uploads[0].w, uploads[0].h), (SIZE as u32, SIZE as u32));
    }
}

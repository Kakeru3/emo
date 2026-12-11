//! First-surface rays limited to one coherently received chunk with its light.
//! Unknown blocks, ties at voxel edges and chunk boundaries stop the ray.
use azalea::{
    BlockPos, core::position::ChunkBlockPos,
    protocol::packets::game::c_light_update::ClientboundLightUpdatePacketData, world::Chunk,
};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct Cell {
    pub position: [i32; 3],
    pub material: String,
    pub sample_hits: u32,
}
pub struct Surface<'a> {
    pub chunk: &'a Chunk,
    pub light: &'a ClientboundLightUpdatePacketData,
    pub origin: (i32, i32),
}
fn bit(mask: &[u8], i: usize) -> bool {
    mask.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0)
}
fn block_light(light: &ClientboundLightUpdatePacketData, p: [i32; 3]) -> Option<u8> {
    let section = usize::try_from((p[1] + 64).div_euclid(16) + 1).ok()?;
    let mask = &light.block_y_mask.data;
    if bit(mask, section) && bit(&light.empty_block_y_mask.data, section) {
        return None;
    }
    if !bit(mask, section) {
        return bit(&light.empty_block_y_mask.data, section).then_some(0);
    }
    let row = (0..section).filter(|i| bit(mask, *i)).count();
    let data = light.block_updates.get(row)?;
    if data.len() != 2048 {
        return None;
    }
    let i = (p[1].rem_euclid(16) * 256 + p[2].rem_euclid(16) * 16 + p[0].rem_euclid(16)) as usize;
    Some((data[i / 2] >> ((i % 2) * 4)) & 15)
}
impl Surface<'_> {
    fn block(&self, p: [i32; 3]) -> Option<&'static str> {
        if (p[0].div_euclid(16), p[2].div_euclid(16)) != self.origin || !(-64..320).contains(&p[1])
        {
            return None;
        }
        self.chunk
            .get_block_state(&ChunkBlockPos::from(BlockPos::new(p[0], p[1], p[2])), -64)
            .map(|v| v.to_trait().id())
    }
}
fn trace<T>(
    eye: [f64; 3],
    dir: [f64; 3],
    mut lookup: impl FnMut([i32; 3], [i32; 3]) -> Option<Option<T>>,
) -> Option<T> {
    let mut p = eye.map(|v| v.floor() as i32);
    let mut previous = p;
    let step = dir.map(|v| {
        if v > 0. {
            1
        } else if v < 0. {
            -1
        } else {
            0
        }
    });
    let delta = dir.map(|v| if v == 0. { f64::INFINITY } else { 1. / v.abs() });
    let mut next: [f64; 3] = std::array::from_fn(|k| {
        if step[k] == 0 {
            f64::INFINITY
        } else {
            (f64::from(p[k] + i32::from(step[k] > 0)) - eye[k]) / dir[k]
        }
    });
    loop {
        if let Some(hit) = lookup(p, previous)? {
            return Some(hit);
        }
        let axis = (0..3).min_by(|a, b| next[*a].total_cmp(&next[*b])).unwrap();
        if next[axis] > 32. || (0..3).any(|k| k != axis && (next[axis] - next[k]).abs() < 1e-10) {
            return None;
        }
        previous = p;
        p[axis] += step[axis];
        next[axis] += delta[axis];
    }
}
pub fn view(eye: [f64; 3], yaw: f32, pitch: f32, s: &Surface) -> Vec<Cell> {
    let mut seen = BTreeMap::new();
    for h in (-50..=50).step_by(2) {
        for v in (-35..=35).step_by(2) {
            let az = (f64::from(yaw) + f64::from(h)).to_radians();
            let el = f64::from(pitch) + f64::from(v);
            if !(-90.0..=90.0).contains(&el) {
                continue;
            }
            let el = el.to_radians();
            let dir = [-az.sin() * el.cos(), -el.sin(), az.cos() * el.cos()];
            if let Some((p, id)) = trace(eye, dir, |p, last| {
                let id = s.block(p)?;
                if matches!(id, "air" | "minecraft:air") {
                    return Some(None);
                }
                if p == last {
                    return None;
                }
                // Only full-cube materials with known shape are named. Other
                // occupied cells conservatively occlude everything behind them.
                let name = id.strip_prefix("minecraft:").unwrap_or(id);
                let emits = matches!(name, "glowstone" | "sea_lantern" | "shroomlight");
                if !emits
                    && (!matches!(name, "stone" | "gold_block" | "diamond_block" | "oak_log")
                        || block_light(s.light, last).is_none_or(|l| l < 8))
                {
                    return None;
                }
                Some(Some((p, name)))
            }) {
                let e = seen.entry(p).or_insert(Cell {
                    position: p,
                    material: id.to_owned(),
                    sample_hits: 0,
                });
                e.sample_hits += 1;
            }
        }
    }
    seen.into_values().collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_corner_and_opaque_obstacles_stop_a_ray() {
        let eye = [0.5; 3];
        let dir = [0., 0., 1.];
        assert_eq!(
            trace(eye, dir, |p, _| (p[2] != 2)
                .then_some((p[2] == 3).then_some(3))),
            None
        );
        assert_eq!(
            trace(eye, dir, |p, _| Some((p[2] == 3).then_some(3))),
            Some(3)
        );
        assert_eq!(
            trace(eye, [1., 0., 1.], |p, _| Some((p[0] > 0).then_some(9))),
            None
        );
    }
}

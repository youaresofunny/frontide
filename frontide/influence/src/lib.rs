#![deny(clippy::all)]
#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

use bevy_math::IVec2;
use blake3::Hasher;
use frontide_core::num::{sim_clamp, sim_clamp_unit, SimNum};

/// Strategy used when inserting new values into an [`InfluenceGrid`].
#[derive(Clone, Copy, Debug)]
pub enum CombineOp {
    /// Add the incoming contribution to the existing value, optionally clamping
    /// the result into a fixed-point range.
    Sum {
        clamp_min: Option<SimNum>,
        clamp_max: Option<SimNum>,
    },
    /// Keep the maximum of the current value and the incoming contribution.
    Max,
}

impl CombineOp {
    fn apply(self, current: SimNum, incoming: SimNum) -> SimNum {
        match self {
            CombineOp::Sum {
                clamp_min,
                clamp_max,
            } => {
                let mut next = current.saturating_add(incoming);
                if let Some(min) = clamp_min {
                    next = next.max(min);
                }
                if let Some(max) = clamp_max {
                    next = next.min(max);
                }
                next
            }
            CombineOp::Max => current.max(incoming),
        }
    }
}

/// Radial falloff applied to emitter contributions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falloff {
    Constant,
    Linear,
}

impl Falloff {
    fn sample(self, distance_sq: SimNum, radius: SimNum, strength: SimNum) -> SimNum {
        match self {
            Falloff::Constant => strength,
            Falloff::Linear => {
                if radius <= SimNum::from_num(0) {
                    return SimNum::from_num(0);
                }
                let distance = distance_sq.sqrt();
                if distance >= radius {
                    return SimNum::from_num(0);
                }
                let ratio = SimNum::from_num(1) - distance / radius;
                strength * sim_clamp(ratio, SimNum::from_num(0), SimNum::from_num(1))
            }
        }
    }
}

/// Influence emitter described by an origin tile, radius, base strength and
/// falloff shape.
#[derive(Clone, Copy, Debug)]
pub struct InfluenceEmitter {
    pub origin: IVec2,
    pub radius: u32,
    pub strength: SimNum,
    pub falloff: Falloff,
}

impl InfluenceEmitter {
    /// Return the contribution for a tile offset from the emitter origin.
    fn contribution(&self, dx: i32, dy: i32) -> SimNum {
        let radius = SimNum::from_num(self.radius as i32);
        if radius <= SimNum::from_num(0) {
            return SimNum::from_num(0);
        }
        let offset_x = SimNum::from_num(dx);
        let offset_y = SimNum::from_num(dy);
        let dist_sq = offset_x
            .checked_mul(offset_x)
            .unwrap_or(SimNum::MAX)
            .saturating_add(offset_y.checked_mul(offset_y).unwrap_or(SimNum::MAX));
        let radius_sq = radius.checked_mul(radius).unwrap_or(SimNum::MAX);
        if dist_sq > radius_sq {
            return SimNum::from_num(0);
        }
        self.falloff.sample(dist_sq, radius, self.strength)
    }
}

/// Deterministic grid representing a single influence layer.
#[derive(Clone, Debug)]
pub struct InfluenceGrid {
    width: u32,
    height: u32,
    combine: CombineOp,
    values: Vec<SimNum>,
}

impl InfluenceGrid {
    pub fn new(width: u32, height: u32, combine: CombineOp) -> Self {
        let len = width.saturating_mul(height) as usize;
        Self {
            width,
            height,
            combine,
            values: vec![SimNum::from_num(0); len],
        }
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    fn idx(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some((y * self.width + x) as usize)
    }

    /// Reset all values to zero.
    pub fn clear(&mut self) {
        for value in &mut self.values {
            *value = SimNum::from_num(0);
        }
    }

    /// Fetch the value at a tile.
    pub fn value(&self, x: u32, y: u32) -> SimNum {
        self.idx(x, y)
            .and_then(|idx| self.values.get(idx).copied())
            .unwrap_or(SimNum::from_num(0))
    }

    /// Apply an emitter to the grid, returning the number of tiles touched.
    pub fn apply_emitter(&mut self, emitter: &InfluenceEmitter) -> u32 {
        if emitter.radius == 0 {
            if emitter.origin.x < 0 || emitter.origin.y < 0 {
                return 0;
            }
            let Some(idx) = self.idx(emitter.origin.x as u32, emitter.origin.y as u32) else {
                return 0;
            };
            self.values[idx] = self.combine.apply(self.values[idx], emitter.strength);
            return 1;
        }

        let min_x = emitter
            .origin
            .x
            .saturating_sub(emitter.radius as i32)
            .max(0) as u32;
        let min_y = emitter
            .origin
            .y
            .saturating_sub(emitter.radius as i32)
            .max(0) as u32;
        let max_x = emitter
            .origin
            .x
            .saturating_add(emitter.radius as i32)
            .clamp(0, self.width.saturating_sub(1) as i32) as u32;
        let max_y = emitter
            .origin
            .y
            .saturating_add(emitter.radius as i32)
            .clamp(0, self.height.saturating_sub(1) as i32) as u32;

        if max_x < min_x || max_y < min_y {
            return 0;
        }

        let mut touched = 0u32;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = x as i32 - emitter.origin.x;
                let dy = y as i32 - emitter.origin.y;
                let contribution = emitter.contribution(dx, dy);
                if contribution == SimNum::from_num(0) {
                    continue;
                }
                if let Some(idx) = self.idx(x, y) {
                    let current = self.values[idx];
                    self.values[idx] = self.combine.apply(current, contribution);
                    touched = touched.saturating_add(1);
                }
            }
        }

        touched
    }

    /// Apply a decay operation to every tile.
    pub fn apply_decay(&mut self, op: DecayOp) {
        for value in &mut self.values {
            match op {
                DecayOp::Linear { step } => {
                    let step = step.abs();
                    if *value > SimNum::from_num(0) {
                        *value = (*value - step).max(SimNum::from_num(0));
                    } else if *value < SimNum::from_num(0) {
                        *value = (*value + step).min(SimNum::from_num(0));
                    }
                }
                DecayOp::Exponential { factor } => {
                    let clamped = sim_clamp_unit(factor);
                    let product = value.checked_mul(clamped).unwrap_or_else(|| {
                        if (*value >= SimNum::from_num(0) && clamped >= SimNum::from_num(0))
                            || (*value <= SimNum::from_num(0) && clamped <= SimNum::from_num(0))
                        {
                            SimNum::MAX
                        } else {
                            SimNum::MIN
                        }
                    });
                    *value = product;
                }
            }
        }
    }

    /// Apply diffusion using the supplied kernel. Returns `true` if any values changed.
    pub fn apply_diffusion(&mut self, op: DiffusionOp) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        let rate = sim_clamp_unit(op.rate);
        if rate == SimNum::from_num(0) {
            return false;
        }

        let original = self.values.clone();
        let mut changed = false;
        for y in 0..self.height {
            for x in 0..self.width {
                let idx = self.idx(x, y).unwrap();
                let current = original[idx];
                let (total, count) = op.kernel.sample(x, y, self.width, self.height, &original);
                if count == 0 {
                    continue;
                }
                let average = total / SimNum::from_num(count as i32);
                let delta = (average - current).saturating_mul(rate);
                if delta != SimNum::from_num(0) {
                    changed = true;
                }
                self.values[idx] = current.saturating_add(delta);
            }
        }
        changed
    }

    /// Iterate over the backing values (row-major order).
    pub fn values(&self) -> impl Iterator<Item = SimNum> + '_ {
        self.values.iter().copied()
    }

    pub fn estimated_tiles_for(&self, emitter: &InfluenceEmitter) -> u32 {
        if emitter.radius == 0 {
            return 1;
        }
        let min_x = emitter
            .origin
            .x
            .saturating_sub(emitter.radius as i32)
            .max(0) as u32;
        let min_y = emitter
            .origin
            .y
            .saturating_sub(emitter.radius as i32)
            .max(0) as u32;
        let max_x = emitter
            .origin
            .x
            .saturating_add(emitter.radius as i32)
            .clamp(0, self.width.saturating_sub(1) as i32) as u32;
        let max_y = emitter
            .origin
            .y
            .saturating_add(emitter.radius as i32)
            .clamp(0, self.height.saturating_sub(1) as i32) as u32;
        if max_x < min_x || max_y < min_y {
            return 0;
        }
        (max_x - min_x + 1).saturating_mul(max_y - min_y + 1)
    }
}

/// Deterministic decay operations that push influence values toward zero.
#[derive(Clone, Copy, Debug)]
pub enum DecayOp {
    Linear { step: SimNum },
    Exponential { factor: SimNum },
}

impl DecayOp {
    pub fn linear(step: SimNum) -> Self {
        Self::Linear { step }
    }

    pub fn exponential(rate: f32) -> Self {
        Self::Exponential {
            factor: sim_clamp_unit(SimNum::from_num(rate)),
        }
    }
}

/// Compute a deterministic hash for an influence grid.
pub fn influence_grid_hash(grid: &InfluenceGrid) -> u64 {
    let mut hasher = Hasher::new();
    hasher.update(&grid.width().to_le_bytes());
    hasher.update(&grid.height().to_le_bytes());
    for value in grid.values() {
        hasher.update(&value.to_bits().to_le_bytes());
    }
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[0..8].try_into().unwrap())
}

/// Diffusion kernel definitions.
#[derive(Clone, Copy, Debug)]
pub enum DiffusionKernel {
    Plus,
}

impl DiffusionKernel {
    fn sample(self, x: u32, y: u32, width: u32, height: u32, values: &[SimNum]) -> (SimNum, usize) {
        match self {
            DiffusionKernel::Plus => {
                let mut total = SimNum::from_num(0);
                let mut count = 0usize;
                let idx = (y * width + x) as usize;
                total += values[idx];
                count += 1;

                if x > 0 {
                    total += values[(y * width + (x - 1)) as usize];
                    count += 1;
                }
                if x + 1 < width {
                    total += values[(y * width + (x + 1)) as usize];
                    count += 1;
                }
                if y > 0 {
                    total += values[((y - 1) * width + x) as usize];
                    count += 1;
                }
                if y + 1 < height {
                    total += values[((y + 1) * width + x) as usize];
                    count += 1;
                }
                (total, count)
            }
        }
    }
}

/// Diffusion descriptor with rate in `[0, 1]`.
#[derive(Clone, Copy, Debug)]
pub struct DiffusionOp {
    pub kernel: DiffusionKernel,
    pub rate: SimNum,
}

impl DiffusionOp {
    pub fn plus(rate: SimNum) -> Self {
        Self {
            kernel: DiffusionKernel::Plus,
            rate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emitter(
        center: (i32, i32),
        radius: u32,
        strength: f32,
        falloff: Falloff,
    ) -> InfluenceEmitter {
        InfluenceEmitter {
            origin: IVec2::new(center.0, center.1),
            radius,
            strength: SimNum::from_num(strength),
            falloff,
        }
    }

    #[test]
    fn sum_grid_combines_emitters() {
        let mut grid = InfluenceGrid::new(
            5,
            5,
            CombineOp::Sum {
                clamp_min: None,
                clamp_max: None,
            },
        );
        let _ = grid.apply_emitter(&emitter((2, 2), 1, 1.0, Falloff::Constant));
        let _ = grid.apply_emitter(&emitter((2, 2), 1, 0.5, Falloff::Constant));
        let value = grid.value(2, 2).to_num::<f32>();
        assert!((value - 1.5).abs() < 0.001);
    }

    #[test]
    fn max_grid_prefers_highest_contribution() {
        let mut grid = InfluenceGrid::new(3, 3, CombineOp::Max);
        let _ = grid.apply_emitter(&emitter((1, 1), 1, 1.0, Falloff::Constant));
        let _ = grid.apply_emitter(&emitter((1, 1), 1, 0.25, Falloff::Constant));
        let value = grid.value(1, 1).to_num::<f32>();
        assert!((value - 1.0).abs() < 0.001);
    }

    #[test]
    fn linear_falloff_reaches_zero_at_radius() {
        let mut grid = InfluenceGrid::new(
            5,
            5,
            CombineOp::Sum {
                clamp_min: None,
                clamp_max: None,
            },
        );
        let _ = grid.apply_emitter(&emitter((2, 2), 2, 1.0, Falloff::Linear));
        assert!(grid.value(1, 2).to_num::<f32>() > 0.0);
        assert_eq!(grid.value(1, 2), grid.value(3, 2));
        assert_eq!(grid.value(0, 0), SimNum::from_num(0));
    }

    #[test]
    fn linear_decay_moves_towards_zero() {
        let mut grid = InfluenceGrid::new(
            2,
            1,
            CombineOp::Sum {
                clamp_min: None,
                clamp_max: None,
            },
        );
        let _ = grid.apply_emitter(&emitter((0, 0), 0, 2.0, Falloff::Constant));
        let _ = grid.apply_emitter(&emitter((1, 0), 0, -1.0, Falloff::Constant));

        grid.apply_decay(DecayOp::linear(SimNum::from_num(0.5)));
        assert!((grid.value(0, 0).to_num::<f32>() - 1.5).abs() < 0.01);
        assert!((grid.value(1, 0).to_num::<f32>() + 0.5).abs() < 0.01);
    }

    #[test]
    fn exponential_decay_scales_value() {
        let mut grid = InfluenceGrid::new(
            1,
            1,
            CombineOp::Sum {
                clamp_min: None,
                clamp_max: None,
            },
        );
        let _ = grid.apply_emitter(&emitter((0, 0), 0, 4.0, Falloff::Constant));
        grid.apply_decay(DecayOp::exponential(0.5));
        assert!((grid.value(0, 0).to_num::<f32>() - 2.0).abs() < 0.01);
    }

    #[test]
    fn diffusion_blends_with_neighbours() {
        let mut grid = InfluenceGrid::new(
            3,
            1,
            CombineOp::Sum {
                clamp_min: None,
                clamp_max: None,
            },
        );
        let _ = grid.apply_emitter(&emitter((0, 0), 0, 3.0, Falloff::Constant));
        let changed = grid.apply_diffusion(DiffusionOp::plus(SimNum::from_num(0.5)));
        assert!(changed);
        assert!(grid.value(1, 0).to_num::<f32>() > 0.0);
        assert!(grid.value(0, 0).to_num::<f32>() < 3.0);
    }
}

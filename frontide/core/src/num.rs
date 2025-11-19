use fixed::types::I16F16;
use serde::{Deserialize, Serialize};

/// Core fixed-point scalar used across the deterministic simulation.
///
/// This is a signed Q16.16 number backed by `i32`, giving us deterministic
/// behaviour across all supported targets while covering the spatial scales we
/// expect for baseline maps. All math in the simulation layer should flow
/// through this alias (or helpers built on top of it) to avoid accidental float
/// usage.
pub type SimNum = I16F16;

/// Clamp `value` between the provided inclusive bounds.
#[inline]
pub fn sim_clamp(value: SimNum, min: SimNum, max: SimNum) -> SimNum {
    debug_assert!(min <= max, "invalid clamp bounds");
    value.max(min).min(max)
}

/// Clamp `value` into the `[0, 1]` range in fixed-point space.
#[inline]
pub fn sim_clamp_unit(value: SimNum) -> SimNum {
    sim_clamp(value, SimNum::from_num(0), SimNum::from_num(1))
}

/// Deterministic 2D vector stored in fixed-point units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SimVec2 {
    pub x: SimNum,
    pub y: SimNum,
}

impl SimVec2 {
    pub fn new(x: SimNum, y: SimNum) -> Self {
        Self { x, y }
    }

    pub fn zero() -> Self {
        Self {
            x: SimNum::from_num(0),
            y: SimNum::from_num(0),
        }
    }

    /// Create a vector from integer grid coordinates.
    pub fn from_i32(x: i32, y: i32) -> Self {
        Self {
            x: SimNum::from_num(x),
            y: SimNum::from_num(y),
        }
    }

    /// Convert an external `Vec2`/`Vec3` pair of `f32`s into fixed-point. This
    /// should only be used at the engine boundary.
    pub fn from_f32(x: f32, y: f32) -> Self {
        Self {
            x: SimNum::from_num(x),
            y: SimNum::from_num(y),
        }
    }

    /// Lossy conversion back to `f32` for rendering/presentation only.
    pub fn to_f32(self) -> (f32, f32) {
        (self.x.to_num::<f32>(), self.y.to_num::<f32>())
    }

    pub fn magnitude_squared(self) -> SimNum {
        self.x * self.x + self.y * self.y
    }

    pub fn distance_squared(self, other: Self) -> SimNum {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        let dx_sq = dx.checked_mul(dx).unwrap_or(SimNum::MAX);
        let dy_sq = dy.checked_mul(dy).unwrap_or(SimNum::MAX);
        dx_sq.saturating_add(dy_sq)
    }

    pub fn step_towards(&mut self, target: Self, max_step: SimNum, arrival_radius: SimNum) -> bool {
        let dx = target.x - self.x;
        let dy = target.y - self.y;
        let distance_sq = dx * dx + dy * dy;

        let arrival_min = sim_clamp(arrival_radius, SimNum::from_num(0), SimNum::MAX);
        if arrival_min > SimNum::from_num(0) {
            let arrival_sq = arrival_min * arrival_min;
            if distance_sq <= arrival_sq {
                *self = target;
                return true;
            }
        }

        if distance_sq == SimNum::from_num(0) {
            *self = target;
            return true;
        }

        let clamped_step = max_step.max(SimNum::from_num(0));
        if clamped_step == SimNum::from_num(0) {
            return false;
        }

        let step_sq = clamped_step * clamped_step;
        if distance_sq <= step_sq {
            *self = target;
            return true;
        }

        let distance = distance_sq.sqrt();
        if distance == SimNum::from_num(0) {
            *self = target;
            return true;
        }

        let scale = clamped_step / distance;
        self.x += dx * scale;
        self.y += dy * scale;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_towards_arrives_within_radius() {
        let mut current = SimVec2::from_f32(0.1, 0.0);
        let target = SimVec2::from_f32(0.0, 0.0);
        let arrived = current.step_towards(target, SimNum::from_num(1.0), SimNum::from_num(0.5));
        assert!(arrived);
        assert_eq!(current.x, target.x);
        assert_eq!(current.y, target.y);
    }

    #[test]
    fn step_towards_partial_move() {
        let mut current = SimVec2::from_i32(0, 0);
        let target = SimVec2::from_i32(10, 0);
        let arrived = current.step_towards(target, SimNum::from_num(3.0), SimNum::from_num(0.1));
        assert!(!arrived);
        assert!((current.x.to_num::<f32>() - 3.0).abs() < 0.001);
        assert_eq!(current.y, target.y);
    }
}

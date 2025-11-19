#![deny(clippy::all)]
#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

//! Runtime terrain modifiers and hazard grids for FRONTIDE.

use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use frontide_combat::DamageType;
use frontide_core::{sim_clamp, FixedCoreSet, FixedSimSchedule, SimNum, SimTick, SimVec2};
use frontide_replay::hash_with_u64;
use frontide_spatial::Shape;
use frontide_status::StatusId;
use smallvec::SmallVec;

/// Maximum number of modifiers stored per terrain cell before eviction logic kicks in.
pub const MAX_CELL_MODS: usize = 4;

/// Unique identifier for runtime terrain modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerrainModId(pub u64);

impl TerrainModId {
    #[must_use]
    pub fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Terrain modifier kind supported by the runtime grid.
#[derive(Clone, Debug, PartialEq)]
pub enum TerrainModKind {
    MoveSpeedMul(SimNum),
    PathCostAdd(SimNum),
    DamagePerTick(SimNum, DamageType),
    StatusApply(StatusId),
}

/// Runtime modifier entry tracked per cell.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainMod {
    pub id: TerrainModId,
    pub kind: TerrainModKind,
    pub applied_at: SimTick,
    pub expires_at: Option<SimTick>,
    pub priority: u16,
}

impl TerrainMod {
    #[must_use]
    pub fn is_expired(&self, now: SimTick) -> bool {
        self.expires_at
            .map(|expiry| expiry.0 <= now.0)
            .unwrap_or(false)
    }
}

/// Aggregated terrain effects for a single cell.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainCellEffect {
    move_speed_multiplier: SimNum,
    has_move_speed_multiplier: bool,
    pub path_cost_add: SimNum,
    pub damage: SmallVec<[TerrainDamage; MAX_CELL_MODS]>,
    pub status_ids: SmallVec<[StatusId; MAX_CELL_MODS]>,
}

impl Default for TerrainCellEffect {
    fn default() -> Self {
        Self {
            move_speed_multiplier: SimNum::from_num(1),
            has_move_speed_multiplier: false,
            path_cost_add: SimNum::from_num(0),
            damage: SmallVec::new(),
            status_ids: SmallVec::new(),
        }
    }
}

impl TerrainCellEffect {
    pub fn reset(&mut self) {
        self.move_speed_multiplier = SimNum::from_num(1);
        self.has_move_speed_multiplier = false;
        self.path_cost_add = SimNum::from_num(0);
        self.damage.clear();
        self.status_ids.clear();
    }

    pub fn move_speed_multiplier(&self) -> Option<SimNum> {
        if self.has_move_speed_multiplier {
            Some(self.move_speed_multiplier)
        } else {
            None
        }
    }

    pub fn apply_modifier(&mut self, modifier: &TerrainMod) {
        match &modifier.kind {
            TerrainModKind::MoveSpeedMul(multiplier) => {
                let clamped = clamp_non_negative(*multiplier);
                if !self.has_move_speed_multiplier {
                    self.move_speed_multiplier = clamped;
                    self.has_move_speed_multiplier = true;
                } else {
                    self.move_speed_multiplier = clamp_mul(self.move_speed_multiplier, clamped);
                }
            }
            TerrainModKind::PathCostAdd(delta) => {
                self.path_cost_add = saturating_add(self.path_cost_add, *delta);
            }
            TerrainModKind::DamagePerTick(amount, damage_type) => {
                let entry = TerrainDamage {
                    amount: clamp_non_negative(*amount),
                    damage_type: *damage_type,
                };
                accumulate_damage(&mut self.damage, entry);
            }
            TerrainModKind::StatusApply(status) => {
                if !self.status_ids.contains(status) {
                    self.status_ids.push(status.clone());
                }
            }
        }
    }
}

/// Aggregated damage-per-tick effect for a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainDamage {
    pub amount: SimNum,
    pub damage_type: DamageType,
}

fn damage_type_tag(kind: DamageType) -> u8 {
    match kind {
        DamageType::Kinetic => 0,
        DamageType::Energy => 1,
        DamageType::True => 2,
    }
}

fn accumulate_damage(
    target: &mut SmallVec<[TerrainDamage; MAX_CELL_MODS]>,
    incoming: TerrainDamage,
) {
    if let Some(existing) = target
        .iter_mut()
        .find(|entry| entry.damage_type == incoming.damage_type)
    {
        existing.amount = existing.amount.saturating_add(incoming.amount);
    } else if target.len() < MAX_CELL_MODS {
        target.push(incoming);
    } else {
        // Deterministic eviction: replace the smallest amount entry when at capacity.
        if let Some((idx, _)) = target
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.amount.to_bits())
        {
            target[idx] = incoming;
        }
    }
}

fn clamp_mul(a: SimNum, b: SimNum) -> SimNum {
    let product = a.checked_mul(b);
    product.unwrap_or_else(|| {
        if (a > SimNum::from_num(0)) == (b > SimNum::from_num(0)) {
            SimNum::MAX
        } else {
            SimNum::MIN
        }
    })
}

fn clamp_non_negative(value: SimNum) -> SimNum {
    if value < SimNum::from_num(0) {
        SimNum::from_num(0)
    } else {
        value
    }
}

fn saturating_add(lhs: SimNum, rhs: SimNum) -> SimNum {
    lhs.checked_add(rhs).unwrap_or_else(|| {
        if rhs >= SimNum::from_num(0) {
            SimNum::MAX
        } else {
            SimNum::MIN
        }
    })
}

/// Per-cell modifier list.
#[derive(Clone, Debug, Default)]
pub struct CellMods {
    pub modifiers: SmallVec<[TerrainMod; MAX_CELL_MODS]>,
    pub effect: TerrainCellEffect,
}

impl CellMods {
    pub fn clear(&mut self) {
        self.modifiers.clear();
        self.effect.reset();
    }

    fn insert_sorted(&mut self, modifier: TerrainMod) -> bool {
        let changed = if let Some(existing) = self
            .modifiers
            .iter_mut()
            .find(|entry| entry.id == modifier.id)
        {
            if *existing != modifier {
                *existing = modifier;
                true
            } else {
                false
            }
        } else {
            self.modifiers.push(modifier);
            true
        };

        if changed {
            self.modifiers
                .sort_by_key(|entry| (entry.priority, entry.id.0));
            if self.modifiers.len() > MAX_CELL_MODS {
                self.modifiers.truncate(MAX_CELL_MODS);
            }
            self.recompute_effect();
        }

        changed
    }

    fn remove_by_id(&mut self, id: TerrainModId) -> bool {
        let before = self.modifiers.len();
        self.modifiers.retain(|modifier| modifier.id != id);
        if before != self.modifiers.len() {
            self.recompute_effect();
            true
        } else {
            false
        }
    }

    fn remove_if<F>(&mut self, mut predicate: F) -> bool
    where
        F: FnMut(&TerrainMod) -> bool,
    {
        let before = self.modifiers.len();
        self.modifiers.retain(|modifier| !predicate(modifier));
        if before != self.modifiers.len() {
            self.recompute_effect();
            true
        } else {
            false
        }
    }

    fn prune_expired(&mut self, now: SimTick) -> bool {
        let before = self.modifiers.len();
        self.modifiers.retain(|modifier| !modifier.is_expired(now));
        if before != self.modifiers.len() {
            self.modifiers
                .sort_by_key(|entry| (entry.priority, entry.id.0));
            if self.modifiers.len() > MAX_CELL_MODS {
                self.modifiers.truncate(MAX_CELL_MODS);
            }
            self.recompute_effect();
            true
        } else {
            false
        }
    }

    fn recompute_effect(&mut self) {
        self.effect.reset();
        for modifier in &self.modifiers {
            self.effect.apply_modifier(modifier);
        }
    }
}

/// Runtime terrain grid storing active modifiers.
#[derive(Resource, Clone, Debug)]
pub struct TerrainRuntime {
    width: u32,
    height: u32,
    cell_size: SimNum,
    cells: Vec<CellMods>,
}

impl Default for TerrainRuntime {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            cell_size: SimNum::from_num(1),
            cells: Vec::new(),
        }
    }
}

impl TerrainRuntime {
    #[must_use]
    pub fn new(width: u32, height: u32, cell_size: SimNum) -> Self {
        let len = width.saturating_mul(height) as usize;
        Self {
            width,
            height,
            cell_size: cell_size.max(Self::min_cell_size()),
            cells: vec![CellMods::default(); len],
        }
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn cell_size(&self) -> SimNum {
        self.cell_size
    }

    #[must_use]
    pub fn cell(&self, x: u32, y: u32) -> Option<&CellMods> {
        self.index(x, y).map(|index| &self.cells[index])
    }

    #[must_use]
    pub fn cell_effect(&self, x: u32, y: u32) -> Option<&TerrainCellEffect> {
        self.index(x, y).map(|index| &self.cells[index].effect)
    }

    #[must_use]
    pub fn cell_from_point(&self, point: SimVec2) -> Option<(u32, u32, usize)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let cell_size = self.cell_size();
        if cell_size <= SimNum::from_num(0) {
            return None;
        }
        let cx = to_cell_coord(point.x, cell_size);
        let cy = to_cell_coord(point.y, cell_size);
        if cx < 0 || cy < 0 {
            return None;
        }
        let ux = cx as u32;
        let uy = cy as u32;
        if ux >= self.width || uy >= self.height {
            return None;
        }
        self.index(ux, uy).map(|index| (ux, uy, index))
    }

    pub fn cell_mut(&mut self, x: u32, y: u32) -> Option<&mut CellMods> {
        self.index(x, y).map(|index| &mut self.cells[index])
    }

    #[must_use]
    pub fn effect_at_point(&self, point: SimVec2) -> Option<&TerrainCellEffect> {
        let (_, _, index) = self.cell_from_point(point)?;
        self.cells.get(index).map(|cell| &cell.effect)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        let len = width.saturating_mul(height) as usize;
        self.cells = vec![CellMods::default(); len];
    }

    pub fn set_cell_size(&mut self, cell_size: SimNum) {
        self.cell_size = cell_size.max(Self::min_cell_size());
    }

    /// Adds the provided modifier to every cell contained in the inclusive
    /// rectangle `[min_x, max_x] x [min_y, max_y]`.
    ///
    /// Cells outside the runtime bounds are skipped. Returns the number of
    /// cells mutated.
    pub fn add_modifier_rect(
        &mut self,
        min_x: u32,
        min_y: u32,
        max_x: u32,
        max_y: u32,
        modifier: &TerrainMod,
    ) -> usize {
        if self.width == 0 || self.height == 0 {
            return 0;
        }
        let clamped_max_x = max_x.min(self.width.saturating_sub(1));
        let clamped_max_y = max_y.min(self.height.saturating_sub(1));
        let start_x = min_x.min(self.width.saturating_sub(1));
        let start_y = min_y.min(self.height.saturating_sub(1));
        if start_x > clamped_max_x || start_y > clamped_max_y {
            return 0;
        }

        let mut applied = 0;
        for y in start_y..=clamped_max_y {
            for x in start_x..=clamped_max_x {
                if let Some(cell) = self.cell_mut(x, y) {
                    if cell.insert_sorted(modifier.clone()) {
                        applied += 1;
                    }
                }
            }
        }
        applied
    }

    /// Adds the modifier to all cells overlapped by the provided shape.
    pub fn add_modifier_shape(&mut self, shape: Shape, modifier: &TerrainMod) -> usize {
        if self.width == 0 || self.height == 0 {
            return 0;
        }
        let mut applied = 0;
        for_each_cell_in_shape(self, shape, |cell| {
            if cell.insert_sorted(modifier.clone()) {
                applied += 1;
            }
        });
        applied
    }

    /// Adds the modifier to a single cell, returning `true` when the position
    /// is within bounds.
    pub fn add_modifier_cell(&mut self, x: u32, y: u32, modifier: TerrainMod) -> bool {
        if let Some(cell) = self.cell_mut(x, y) {
            cell.insert_sorted(modifier);
            true
        } else {
            false
        }
    }

    /// Remove all instances of the modifier id, returning the number of cells
    /// touched.
    pub fn remove_modifier(&mut self, id: TerrainModId) -> usize {
        let mut removed = 0;
        for cell in &mut self.cells {
            if cell.remove_by_id(id) {
                removed += 1;
            }
        }
        removed
    }

    /// Removes modifiers that match the predicate inside the shape. Returns the number
    /// of cells mutated.
    pub fn clear_area<F>(&mut self, shape: Shape, mut predicate: F) -> usize
    where
        F: FnMut(&TerrainMod) -> bool,
    {
        if self.width == 0 || self.height == 0 {
            return 0;
        }
        let mut cleared = 0;
        for_each_cell_in_shape(self, shape, |cell| {
            if cell.remove_if(&mut predicate) {
                cleared += 1;
            }
        });
        cleared
    }

    fn index(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some((y * self.width + x) as usize)
    }

    fn min_cell_size() -> SimNum {
        SimNum::from_num(1)
    }
}

fn for_each_cell_in_shape<F>(runtime: &mut TerrainRuntime, shape: Shape, mut visit: F)
where
    F: FnMut(&mut CellMods),
{
    if runtime.width == 0 || runtime.height == 0 {
        return;
    }
    let (bounds_min, bounds_max) = shape_bounds(&shape);
    let cell_size = runtime.cell_size();
    if cell_size <= SimNum::from_num(0) {
        return;
    }
    let epsilon = SimNum::from_bits(1);
    let raw_min_x = to_cell_coord(bounds_min.x, cell_size);
    let raw_min_y = to_cell_coord(bounds_min.y, cell_size);
    let mut raw_max_x = to_cell_coord(bounds_max.x - epsilon, cell_size);
    let mut raw_max_y = to_cell_coord(bounds_max.y - epsilon, cell_size);
    if raw_max_x < raw_min_x {
        raw_max_x = raw_min_x;
    }
    if raw_max_y < raw_min_y {
        raw_max_y = raw_min_y;
    }

    let width_i32 = runtime.width as i32;
    let height_i32 = runtime.height as i32;
    if width_i32 <= 0 || height_i32 <= 0 {
        return;
    }

    let min_x = raw_min_x.max(0).min(width_i32 - 1);
    let min_y = raw_min_y.max(0).min(height_i32 - 1);
    let max_x = raw_max_x.max(0).min(width_i32 - 1);
    let max_y = raw_max_y.max(0).min(height_i32 - 1);

    if min_x > max_x || min_y > max_y {
        return;
    }

    let half = cell_size / SimNum::from_num(2);
    let cell_half = SimVec2::new(half, half);

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let ux = x as u32;
            let uy = y as u32;
            let center = cell_center(cell_size, ux, uy);
            if !shape_intersects_cell(&shape, center, cell_half) {
                continue;
            }
            if let Some(index) = runtime.index(ux, uy) {
                let cell = &mut runtime.cells[index];
                visit(cell);
            }
        }
    }
}

fn shape_bounds(shape: &Shape) -> (SimVec2, SimVec2) {
    match shape {
        Shape::Point { center } => (*center, *center),
        Shape::Circle { center, radius } => {
            let r = *radius;
            (
                SimVec2::new(center.x - r, center.y - r),
                SimVec2::new(center.x + r, center.y + r),
            )
        }
        Shape::Rect {
            center,
            half_extents,
        } => (
            SimVec2::new(center.x - half_extents.x, center.y - half_extents.y),
            SimVec2::new(center.x + half_extents.x, center.y + half_extents.y),
        ),
        Shape::Cone { origin, radius, .. } => (
            SimVec2::new(origin.x - radius, origin.y - radius),
            SimVec2::new(origin.x + radius, origin.y + radius),
        ),
        Shape::Segment { start, end } => (
            SimVec2::new(start.x.min(end.x), start.y.min(end.y)),
            SimVec2::new(start.x.max(end.x), start.y.max(end.y)),
        ),
    }
}

fn to_cell_coord(value: SimNum, cell_size: SimNum) -> i32 {
    if cell_size <= SimNum::from_num(0) {
        return 0;
    }
    (value / cell_size).to_num::<i32>()
}

fn cell_center(cell_size: SimNum, x: u32, y: u32) -> SimVec2 {
    let half = cell_size / SimNum::from_num(2);
    let fx = SimNum::from_num(x) * cell_size + half;
    let fy = SimNum::from_num(y) * cell_size + half;
    SimVec2::new(fx, fy)
}

fn shape_intersects_cell(shape: &Shape, cell_center: SimVec2, cell_half: SimVec2) -> bool {
    match shape {
        Shape::Point { center } => point_inside_aabb(*center, cell_center, cell_half),
        Shape::Circle { center, radius } => {
            circle_aabb_intersection(*center, *radius, cell_center, cell_half)
        }
        Shape::Rect {
            center,
            half_extents,
        } => aabb_intersection(cell_center, cell_half, *center, *half_extents),
        Shape::Cone {
            origin,
            direction,
            radius,
            cos_half_angle,
        } => {
            let bound_radius_sq = cell_half.x * cell_half.x + cell_half.y * cell_half.y;
            let bound_radius = bound_radius_sq.sqrt();
            circle_intersects_cone(
                *origin,
                *direction,
                *radius,
                *cos_half_angle,
                cell_center,
                bound_radius,
            )
        }
        Shape::Segment { start, end } => {
            let segment = Segment {
                start: *start,
                end: *end,
            };
            segment_aabb_intersection(&segment, cell_center, cell_half).is_some()
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    start: SimVec2,
    end: SimVec2,
}

fn point_inside_aabb(point: SimVec2, center: SimVec2, half_extents: SimVec2) -> bool {
    let within_x = point.x >= center.x - half_extents.x && point.x <= center.x + half_extents.x;
    let within_y = point.y >= center.y - half_extents.y && point.y <= center.y + half_extents.y;
    within_x && within_y
}

fn circle_aabb_intersection(
    circle_center: SimVec2,
    radius: SimNum,
    rect_center: SimVec2,
    rect_half: SimVec2,
) -> bool {
    let clamp_x = sim_clamp(circle_center.x - rect_center.x, -rect_half.x, rect_half.x);
    let clamp_y = sim_clamp(circle_center.y - rect_center.y, -rect_half.y, rect_half.y);
    let nearest = SimVec2::new(rect_center.x + clamp_x, rect_center.y + clamp_y);
    let radius_sq = radius.checked_mul(radius).unwrap_or(SimNum::MAX);
    nearest.distance_squared(circle_center) <= radius_sq
}

fn aabb_intersection(
    lhs_center: SimVec2,
    lhs_half: SimVec2,
    rhs_center: SimVec2,
    rhs_half: SimVec2,
) -> bool {
    let delta_x = lhs_center.x - rhs_center.x;
    let delta_y = lhs_center.y - rhs_center.y;
    let overlap_x = lhs_half.x + rhs_half.x;
    let overlap_y = lhs_half.y + rhs_half.y;
    delta_x.abs() <= overlap_x && delta_y.abs() <= overlap_y
}

fn circle_intersects_cone(
    origin: SimVec2,
    direction: SimVec2,
    cone_radius: SimNum,
    cos_half_angle: SimNum,
    circle_center: SimVec2,
    circle_radius: SimNum,
) -> bool {
    let zero = SimNum::from_num(0);
    let effective_radius = cone_radius + circle_radius.max(zero);
    let radius_sq = effective_radius
        .checked_mul(effective_radius)
        .unwrap_or(SimNum::MAX);
    let to_center = vec_sub(circle_center, origin);
    let distance_sq = to_center.magnitude_squared();
    if distance_sq == zero {
        return true;
    }
    if distance_sq > radius_sq {
        return false;
    }

    let axis_len_sq = direction.magnitude_squared();
    if axis_len_sq == zero {
        return false;
    }

    let axis_len = axis_len_sq.sqrt();
    let distance = distance_sq.sqrt();
    if distance == zero {
        return true;
    }

    let raw = dot(direction, to_center);
    let denom = axis_len * distance;
    if denom == zero {
        return false;
    }
    let cos_value = raw / denom;
    cos_value >= cos_half_angle
}

fn segment_aabb_intersection(
    segment: &Segment,
    center: SimVec2,
    half_extents: SimVec2,
) -> Option<SimNum> {
    let zero = SimNum::from_num(0);
    let one = SimNum::from_num(1);
    let dir = vec_sub(segment.end, segment.start);
    let mut t_min = zero;
    let mut t_max = one;

    if point_inside_aabb(segment.start, center, half_extents) {
        return Some(zero);
    }

    let (min_x, max_x) = (center.x - half_extents.x, center.x + half_extents.x);
    let (min_y, max_y) = (center.y - half_extents.y, center.y + half_extents.y);

    if dir.x == zero {
        if segment.start.x < min_x || segment.start.x > max_x {
            return None;
        }
    } else {
        let inv = one / dir.x;
        let mut t0 = (min_x - segment.start.x) * inv;
        let mut t1 = (max_x - segment.start.x) * inv;
        if t0 > t1 {
            core::mem::swap(&mut t0, &mut t1);
        }
        t_min = t_min.max(t0);
        t_max = t_max.min(t1);
        if t_min > t_max {
            return None;
        }
    }

    if dir.y == zero {
        if segment.start.y < min_y || segment.start.y > max_y {
            return None;
        }
    } else {
        let inv = one / dir.y;
        let mut t0 = (min_y - segment.start.y) * inv;
        let mut t1 = (max_y - segment.start.y) * inv;
        if t0 > t1 {
            core::mem::swap(&mut t0, &mut t1);
        }
        t_min = t_min.max(t0);
        t_max = t_max.min(t1);
        if t_min > t_max {
            return None;
        }
    }

    let t = if t_min >= zero { t_min } else { t_max };
    if t < zero || t > one {
        return None;
    }

    let segment_len = magnitude(dir);
    Some((segment_len * t).max(zero))
}

fn vec_sub(lhs: SimVec2, rhs: SimVec2) -> SimVec2 {
    SimVec2::new(lhs.x - rhs.x, lhs.y - rhs.y)
}

fn dot(lhs: SimVec2, rhs: SimVec2) -> SimNum {
    lhs.x * rhs.x + lhs.y * rhs.y
}

fn magnitude(vec: SimVec2) -> SimNum {
    vec.magnitude_squared().sqrt()
}

/// Terrain runtime configuration resource controlling default grid sizing.
#[derive(Resource, Clone, Copy, Debug)]
pub struct TerrainConfig {
    pub width: u32,
    pub height: u32,
    pub cell_size: SimNum,
}

impl Default for TerrainConfig {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            cell_size: SimNum::from_num(64),
        }
    }
}

fn ensure_runtime_size(mut runtime: ResMut<TerrainRuntime>, config: Res<TerrainConfig>) {
    if runtime.width() != config.width || runtime.height() != config.height {
        runtime.resize(config.width, config.height);
    }
    if runtime.cell_size() != config.cell_size {
        runtime.set_cell_size(config.cell_size);
    }
}

fn tick_decay_system(mut runtime: ResMut<TerrainRuntime>, tick: Res<SimTick>) {
    let now = *tick;
    for cell in &mut runtime.cells {
        let _changed = cell.prune_expired(now);
    }
}

/// Terrain runtime plugin wiring the grid maintenance into the fixed simulation schedule.
#[derive(Default)]
pub struct TerrainPlugin;

impl Plugin for TerrainPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TerrainConfig>()
            .init_resource::<TerrainRuntime>()
            .add_systems(
                FixedSimSchedule,
                (ensure_runtime_size, tick_decay_system)
                    .chain()
                    .in_set(FixedCoreSet::TerrainRuntime),
            );
    }
}

/// Produce a deterministic hash of the terrain runtime grid.
pub fn terrain_state_hash(runtime: &TerrainRuntime) -> u64 {
    hash_with_u64(|hasher| {
        hasher.write_u32(runtime.width);
        hasher.write_u32(runtime.height);
        hasher.write_i32(runtime.cell_size.to_bits());

        for (index, cell) in runtime.cells.iter().enumerate() {
            let has_modifiers = !cell.modifiers.is_empty();
            let has_effects = cell.effect.move_speed_multiplier().is_some()
                || cell.effect.path_cost_add != SimNum::from_num(0)
                || !cell.effect.damage.is_empty()
                || !cell.effect.status_ids.is_empty();
            if !has_modifiers && !has_effects {
                continue;
            }

            hasher.write_u32(index as u32);
            hasher.write_u32(cell.modifiers.len() as u32);
            for modifier in &cell.modifiers {
                hasher.write_u64(modifier.id.0);
                hasher.write_u64(modifier.applied_at.0);
                hasher.write_option(modifier.expires_at.map(|tick| tick.0), |h, value| {
                    h.write_u64(value);
                });
                match &modifier.kind {
                    TerrainModKind::MoveSpeedMul(value) => {
                        hasher.write_u8(0);
                        hasher.write_i32(value.to_bits());
                    }
                    TerrainModKind::PathCostAdd(delta) => {
                        hasher.write_u8(1);
                        hasher.write_i32(delta.to_bits());
                    }
                    TerrainModKind::DamagePerTick(amount, damage_type) => {
                        hasher.write_u8(2);
                        hasher.write_u8(damage_type_tag(*damage_type));
                        hasher.write_i32(amount.to_bits());
                    }
                    TerrainModKind::StatusApply(status) => {
                        hasher.write_u8(3);
                        let bytes = status.0.as_bytes();
                        hasher.write_u32(bytes.len() as u32);
                        hasher.write_bytes(bytes);
                    }
                }
            }

            if let Some(mult) = cell.effect.move_speed_multiplier() {
                hasher.write_bool(true);
                hasher.write_i32(mult.to_bits());
            } else {
                hasher.write_bool(false);
            }
            hasher.write_i32(cell.effect.path_cost_add.to_bits());

            let mut damage = cell.effect.damage.clone();
            damage
                .sort_by_key(|entry| (damage_type_tag(entry.damage_type), entry.amount.to_bits()));
            hasher.write_u32(damage.len() as u32);
            for entry in damage {
                hasher.write_u8(damage_type_tag(entry.damage_type));
                hasher.write_i32(entry.amount.to_bits());
            }

            let mut status_ids: Vec<String> = cell
                .effect
                .status_ids
                .iter()
                .map(|status| status.0.clone())
                .collect();
            status_ids.sort();
            hasher.write_u32(status_ids.len() as u32);
            for id in status_ids {
                let bytes = id.as_bytes();
                hasher.write_u32(bytes.len() as u32);
                hasher.write_bytes(bytes);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;

    #[test]
    fn terrain_runtime_resizes_when_config_changes() {
        let mut app = App::new();
        app.add_plugins(TerrainPlugin::default());
        {
            let mut config = app.world_mut().resource_mut::<TerrainConfig>();
            config.width = 4;
            config.height = 3;
            config.cell_size = SimNum::from_num(32);
        }
        app.world_mut().insert_resource(SimTick(0));
        app.world_mut().run_schedule(FixedSimSchedule);

        let runtime = app.world().resource::<TerrainRuntime>();
        assert_eq!(runtime.width(), 4);
        assert_eq!(runtime.height(), 3);
        assert_eq!(runtime.cells.len(), 12);
        assert_eq!(runtime.cell_size(), SimNum::from_num(32));
    }

    #[test]
    fn add_modifier_rect_inserts_sorted_by_priority() {
        let mut runtime = TerrainRuntime::new(4, 4, SimNum::from_num(64));
        runtime.add_modifier_rect(
            1,
            1,
            2,
            2,
            &TerrainMod {
                id: TerrainModId::new(1),
                kind: TerrainModKind::MoveSpeedMul(SimNum::from_num(0.5)),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 10,
            },
        );
        runtime.add_modifier_rect(
            1,
            1,
            2,
            2,
            &TerrainMod {
                id: TerrainModId::new(2),
                kind: TerrainModKind::MoveSpeedMul(SimNum::from_num(0.3)),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 5,
            },
        );
        let cell = runtime.cell(1, 1).unwrap();
        let priorities: Vec<u16> = cell
            .modifiers
            .iter()
            .map(|modifier| modifier.priority)
            .collect();
        assert_eq!(priorities, vec![5, 10]);
    }

    #[test]
    fn remove_modifier_clears_all_cells() {
        let mut runtime = TerrainRuntime::new(2, 2, SimNum::from_num(64));
        let modifier = TerrainMod {
            id: TerrainModId::new(42),
            kind: TerrainModKind::MoveSpeedMul(SimNum::from_num(0.8)),
            applied_at: SimTick(0),
            expires_at: Some(SimTick(10)),
            priority: 1,
        };
        runtime.add_modifier_rect(0, 0, 1, 1, &modifier);
        let removed = runtime.remove_modifier(TerrainModId::new(42));
        assert_eq!(removed, 4);
        for y in 0..2 {
            for x in 0..2 {
                assert!(runtime.cell(x, y).unwrap().modifiers.is_empty());
            }
        }
    }

    #[test]
    fn tick_decay_system_drops_expired_entries() {
        let mut app = App::new();
        app.add_plugins(TerrainPlugin::default());
        app.world_mut().insert_resource(SimTick(0));
        {
            let mut config = app.world_mut().resource_mut::<TerrainConfig>();
            config.width = 1;
            config.height = 1;
            config.cell_size = SimNum::from_num(16);
        }
        app.world_mut().run_schedule(FixedSimSchedule);
        {
            let mut runtime = app.world_mut().resource_mut::<TerrainRuntime>();
            let modifier = TerrainMod {
                id: TerrainModId::new(7),
                kind: TerrainModKind::DamagePerTick(SimNum::from_num(1), DamageType::Kinetic),
                applied_at: SimTick(0),
                expires_at: Some(SimTick(1)),
                priority: 0,
            };
            runtime.add_modifier_cell(0, 0, modifier);
        }
        {
            let mut tick = app.world_mut().resource_mut::<SimTick>();
            *tick = SimTick(2);
        }
        app.world_mut().run_schedule(FixedSimSchedule);
        let runtime = app.world().resource::<TerrainRuntime>();
        assert!(runtime.cell(0, 0).unwrap().modifiers.is_empty());
    }

    #[test]
    fn shape_addition_applies_to_expected_cells() {
        let mut runtime = TerrainRuntime::new(4, 4, SimNum::from_num(64));
        let modifier = TerrainMod {
            id: TerrainModId::new(99),
            kind: TerrainModKind::MoveSpeedMul(SimNum::from_num(0.5)),
            applied_at: SimTick(0),
            expires_at: None,
            priority: 1,
        };
        let shape = Shape::Circle {
            center: SimVec2::new(SimNum::from_num(96), SimNum::from_num(96)),
            radius: SimNum::from_num(20),
        };
        let applied = runtime.add_modifier_shape(shape, &modifier);
        assert!(applied >= 1);
        let affected = runtime.cell_effect(1, 1).unwrap();
        assert_eq!(
            affected.move_speed_multiplier(),
            Some(SimNum::from_num(0.5))
        );
        assert!(runtime
            .cell_effect(0, 0)
            .unwrap()
            .move_speed_multiplier()
            .is_none());
    }

    #[test]
    fn terrain_effect_accumulates_damage_and_status() {
        let mut runtime = TerrainRuntime::new(2, 2, SimNum::from_num(64));
        let id = TerrainModId::new(1);
        runtime.add_modifier_cell(
            0,
            0,
            TerrainMod {
                id,
                kind: TerrainModKind::DamagePerTick(SimNum::from_num(2), DamageType::Energy),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 0,
            },
        );
        runtime.add_modifier_cell(
            0,
            0,
            TerrainMod {
                id: TerrainModId::new(2),
                kind: TerrainModKind::StatusApply(StatusId("burn".into())),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 1,
            },
        );
        runtime.add_modifier_cell(
            0,
            0,
            TerrainMod {
                id: TerrainModId::new(3),
                kind: TerrainModKind::DamagePerTick(SimNum::from_num(3), DamageType::Energy),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 2,
            },
        );
        let effect = runtime.cell_effect(0, 0).unwrap();
        assert_eq!(effect.damage.len(), 1);
        assert_eq!(effect.damage[0].damage_type, DamageType::Energy);
        assert_eq!(effect.damage[0].amount, SimNum::from_num(5));
        assert_eq!(effect.status_ids.len(), 1);
        assert_eq!(effect.status_ids[0], StatusId("burn".into()));
    }

    #[test]
    fn effect_at_point_samples_correct_cell() {
        let mut runtime = TerrainRuntime::new(2, 2, SimNum::from_num(64));
        runtime.add_modifier_cell(
            1,
            1,
            TerrainMod {
                id: TerrainModId::new(55),
                kind: TerrainModKind::MoveSpeedMul(SimNum::from_num(0.25)),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 0,
            },
        );

        let point = SimVec2::new(SimNum::from_num(100), SimNum::from_num(100));
        let effect = runtime.effect_at_point(point).unwrap();
        assert_eq!(effect.move_speed_multiplier(), Some(SimNum::from_num(0.25)));
    }

    #[test]
    fn terrain_state_hash_reflects_runtime_changes() {
        let mut runtime = TerrainRuntime::new(2, 1, SimNum::from_num(32));
        let empty_hash = terrain_state_hash(&runtime);

        runtime.add_modifier_cell(
            0,
            0,
            TerrainMod {
                id: TerrainModId::new(7),
                kind: TerrainModKind::DamagePerTick(SimNum::from_num(2), DamageType::Energy),
                applied_at: SimTick(0),
                expires_at: None,
                priority: 0,
            },
        );

        let populated_hash = terrain_state_hash(&runtime);
        assert_ne!(empty_hash, populated_hash);
    }
}

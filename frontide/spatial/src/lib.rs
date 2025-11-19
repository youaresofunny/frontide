#![deny(clippy::all)]
#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

//! Deterministic spatial queries and bucketed indices for FRONTIDE.
//!
//! This crate introduces the shared spatial index that upcoming F11 systems
//! will consume. The initial drop focuses on bucket assignment and sorted
//! query output, leaving collision/segment sweeps and terrain hooks for the
//! next milestones.

use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use bevy_math::IVec2;
use bevy_utils::{HashMap, HashSet};
use frontide_core::{
    sim_clamp, FixedCoreSet, FixedSimSchedule, SimId, SimIdComponent, SimNum, SimVec2,
};
use frontide_replay::hash_with_u64;
use smallvec::SmallVec;
use std::cmp::Ordering;

/// Position of an entity tracked by the spatial index.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct SpatialPosition {
    pub center: SimVec2,
}

impl SpatialPosition {
    #[must_use]
    pub fn new(center: SimVec2) -> Self {
        Self { center }
    }

    #[must_use]
    pub fn from_xy(x: SimNum, y: SimNum) -> Self {
        Self {
            center: SimVec2::new(x, y),
        }
    }
}

impl Default for SpatialPosition {
    fn default() -> Self {
        Self {
            center: SimVec2::zero(),
        }
    }
}

/// Circle volume used by movers/projectiles.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialCircle {
    pub radius: SimNum,
}

impl SpatialCircle {
    #[must_use]
    pub fn new(radius: SimNum) -> Self {
        debug_assert!(radius >= SimNum::from_num(0), "radius must be positive");
        Self { radius }
    }
}

/// Axis-aligned bounding box volume used by buildings/obstacles.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct SpatialAabb {
    pub half_extents: SimVec2,
}

impl SpatialAabb {
    #[must_use]
    pub fn new(half_extents: SimVec2) -> Self {
        Self { half_extents }
    }
}

/// Layer/router flags controlling how entities participate in queries.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialFlags {
    pub query_layers: u32,
    pub block_layers: u32,
}

impl Default for SpatialFlags {
    fn default() -> Self {
        Self {
            query_layers: 0,
            block_layers: 0,
        }
    }
}

/// Authoring configuration for the spatial index.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialConfig {
    pub cell_size: SimNum,
}

impl Default for SpatialConfig {
    fn default() -> Self {
        Self {
            cell_size: SimNum::from_num(64),
        }
    }
}

/// Spatial query shape for area lookups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Point {
        center: SimVec2,
    },
    Circle {
        center: SimVec2,
        radius: SimNum,
    },
    Rect {
        center: SimVec2,
        half_extents: SimVec2,
    },
    Cone {
        origin: SimVec2,
        direction: SimVec2,
        radius: SimNum,
        cos_half_angle: SimNum,
    },
    Segment {
        start: SimVec2,
        end: SimVec2,
    },
}

impl Shape {
    fn bounds(self) -> Bounds {
        match self {
            Shape::Point { center } => Bounds {
                min: center,
                max: center,
            },
            Shape::Circle { center, radius } => Bounds {
                min: SimVec2::new(center.x - radius, center.y - radius),
                max: SimVec2::new(center.x + radius, center.y + radius),
            },
            Shape::Rect {
                center,
                half_extents,
            } => Bounds {
                min: SimVec2::new(center.x - half_extents.x, center.y - half_extents.y),
                max: SimVec2::new(center.x + half_extents.x, center.y + half_extents.y),
            },
            Shape::Cone { origin, radius, .. } => Bounds {
                min: SimVec2::new(origin.x - radius, origin.y - radius),
                max: SimVec2::new(origin.x + radius, origin.y + radius),
            },
            Shape::Segment { start, end } => Bounds {
                min: SimVec2::new(start.x.min(end.x), start.y.min(end.y)),
                max: SimVec2::new(start.x.max(end.x), start.y.max(end.y)),
            },
        }
    }
}

/// Filter controlling which entities report during a query.
#[derive(Clone, Copy, Debug)]
pub struct QueryFilter {
    pub include_layers: u32,
    pub exclude_layers: u32,
    pub max_results: Option<usize>,
    pub predicate: Option<fn(Entity) -> bool>,
}

impl Default for QueryFilter {
    fn default() -> Self {
        Self {
            include_layers: 0,
            exclude_layers: 0,
            max_results: None,
            predicate: None,
        }
    }
}

/// Result of a segment sweep query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentHit {
    pub entity: Entity,
    pub start: SimNum,
    pub end: SimNum,
}

#[derive(Resource, Default, Debug)]
pub struct SpatialDirtyEntities {
    updates: Vec<Entity>,
    seen: HashSet<Entity>,
}

impl SpatialDirtyEntities {
    pub fn mark(&mut self, entity: Entity) {
        if self.seen.insert(entity) {
            self.updates.push(entity);
        }
    }

    fn drain(&mut self) -> Vec<Entity> {
        self.seen.clear();
        std::mem::take(&mut self.updates)
    }

    fn clear(&mut self) {
        self.updates.clear();
        self.seen.clear();
    }
}

/// Manually flag an entity for spatial re-indexing outside of change detection.
pub fn mark_spatial_dirty(world: &mut World, entity: Entity) {
    if let Some(mut dirty) = world.get_resource_mut::<SpatialDirtyEntities>() {
        dirty.mark(entity);
    }
}

#[derive(Clone, Copy, Debug)]
struct BucketEntry {
    entity: Entity,
    sim_id: SimId,
}

#[derive(Clone, Debug)]
struct EntryData {
    entity: Entity,
    sim_id: SimId,
    position: SpatialPosition,
    volume: Volume,
    flags: SpatialFlags,
    bounds: Bounds,
    cells: SmallVec<[IVec2; 8]>,
}

impl EntryData {
    fn new(
        entity: Entity,
        sim_id: SimId,
        position: SpatialPosition,
        volume: Volume,
        flags: SpatialFlags,
    ) -> Self {
        Self {
            entity,
            sim_id,
            position,
            bounds: volume.bounds(position.center),
            volume,
            flags,
            cells: SmallVec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    min: SimVec2,
    max: SimVec2,
}

impl Bounds {}

#[derive(Clone, Copy, Debug)]
enum Volume {
    Circle { radius: SimNum },
    Aabb { half_extents: SimVec2 },
}

impl Volume {
    fn bounds(self, center: SimVec2) -> Bounds {
        match self {
            Self::Circle { radius } => Bounds {
                min: SimVec2::new(center.x - radius, center.y - radius),
                max: SimVec2::new(center.x + radius, center.y + radius),
            },
            Self::Aabb { half_extents } => Bounds {
                min: SimVec2::new(center.x - half_extents.x, center.y - half_extents.y),
                max: SimVec2::new(center.x + half_extents.x, center.y + half_extents.y),
            },
        }
    }

    fn contains_point(self, center: SimVec2, point: SimVec2) -> bool {
        match self {
            Self::Circle { radius } => {
                let radius_sq = radius.checked_mul(radius).unwrap_or(SimNum::MAX);
                center.distance_squared(point) <= radius_sq
            }
            Self::Aabb { half_extents } => {
                let within_x =
                    point.x >= center.x - half_extents.x && point.x <= center.x + half_extents.x;
                let within_y =
                    point.y >= center.y - half_extents.y && point.y <= center.y + half_extents.y;
                within_x && within_y
            }
        }
    }

    fn intersects_shape(self, center: SimVec2, shape: Shape) -> bool {
        match shape {
            Shape::Point { center: point } => self.contains_point(center, point),
            Shape::Circle {
                center: other_center,
                radius,
            } => match self {
                Self::Circle {
                    radius: self_radius,
                } => {
                    let radius_sum = self_radius.saturating_add(radius);
                    let threshold = radius_sum.checked_mul(radius_sum).unwrap_or(SimNum::MAX);
                    center.distance_squared(other_center) <= threshold
                }
                Self::Aabb { half_extents } => {
                    circle_aabb_intersection(other_center, radius, center, half_extents)
                }
            },
            Shape::Rect {
                center: other_center,
                half_extents,
            } => match self {
                Self::Circle { radius } => {
                    circle_aabb_intersection(center, radius, other_center, half_extents)
                }
                Self::Aabb {
                    half_extents: self_half,
                } => aabb_intersection(center, self_half, other_center, half_extents),
            },
            Shape::Cone {
                origin,
                direction,
                radius,
                cos_half_angle,
            } => match self {
                Self::Circle {
                    radius: self_radius,
                } => circle_intersects_cone(
                    origin,
                    direction,
                    radius,
                    cos_half_angle,
                    center,
                    self_radius,
                ),
                Self::Aabb { half_extents } => {
                    let bound_radius = circle_radius_for_aabb(half_extents);
                    circle_intersects_cone(
                        origin,
                        direction,
                        radius,
                        cos_half_angle,
                        center,
                        bound_radius,
                    )
                }
            },
            Shape::Segment { start, end } => {
                let segment = Segment { start, end };
                match self {
                    Self::Circle { radius } => {
                        segment_circle_intersection(&segment, center, radius).is_some()
                    }
                    Self::Aabb { half_extents } => {
                        segment_aabb_intersection(&segment, center, half_extents).is_some()
                    }
                }
            }
        }
    }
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

fn point_inside_aabb(point: SimVec2, center: SimVec2, half_extents: SimVec2) -> bool {
    let within_x = point.x >= center.x - half_extents.x && point.x <= center.x + half_extents.x;
    let within_y = point.y >= center.y - half_extents.y && point.y <= center.y + half_extents.y;
    within_x && within_y
}

#[derive(Resource, Debug)]
pub struct SpatialIndex {
    cell_size: SimNum,
    buckets: HashMap<IVec2, SmallVec<[BucketEntry; 8]>>,
    entries: HashMap<Entity, EntryData>,
}

impl Default for SpatialIndex {
    fn default() -> Self {
        Self::new(SpatialConfig::default().cell_size)
    }
}

impl SpatialIndex {
    #[must_use]
    pub fn new(cell_size: SimNum) -> Self {
        let clamped = cell_size.max(Self::min_cell_size());
        Self {
            cell_size: clamped,
            buckets: HashMap::default(),
            entries: HashMap::default(),
        }
    }

    pub fn configure(&mut self, config: SpatialConfig) {
        if self.cell_size != config.cell_size {
            self.cell_size = config.cell_size.max(Self::min_cell_size());
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.buckets.clear();
        self.entries.clear();
    }

    #[must_use]
    pub fn query_area(&self, shape: Shape, filter: &QueryFilter) -> SmallVec<[Entity; 64]> {
        let mut results = SmallVec::<[(SimId, Entity); 16]>::new();
        let mut seen: HashSet<SimId> = HashSet::default();
        let bounds = shape.bounds();
        let min_cell_x = self.cell_coord_floor(bounds.min.x);
        let min_cell_y = self.cell_coord_floor(bounds.min.y);
        let mut max_cell_x = self.cell_coord_floor(bounds.max.x - self.epsilon());
        let mut max_cell_y = self.cell_coord_floor(bounds.max.y - self.epsilon());
        if max_cell_x < min_cell_x {
            max_cell_x = min_cell_x;
        }
        if max_cell_y < min_cell_y {
            max_cell_y = min_cell_y;
        }

        let mut exhausted = false;
        for cell_y in min_cell_y..=max_cell_y {
            for cell_x in min_cell_x..=max_cell_x {
                let key = IVec2::new(cell_x, cell_y);
                if let Some(bucket) = self.buckets.get(&key) {
                    for entry in bucket {
                        if seen.contains(&entry.sim_id) {
                            continue;
                        }
                        let Some(data) = self.entries.get(&entry.entity) else {
                            continue;
                        };
                        if !filter.matches(data) {
                            continue;
                        }
                        if !data.volume.intersects_shape(data.position.center, shape) {
                            continue;
                        }
                        seen.insert(entry.sim_id);
                        results.push((entry.sim_id, entry.entity));
                        if let Some(limit) = filter.max_results {
                            if results.len() >= limit {
                                exhausted = true;
                                break;
                            }
                        }
                    }
                }
                if exhausted {
                    break;
                }
            }
            if exhausted {
                break;
            }
        }

        results.sort_by_key(|candidate| candidate.0 .0);
        results.into_iter().map(|(_, entity)| entity).collect()
    }

    #[must_use]
    #[allow(clippy::unused_self)]
    pub fn first_hit_segment(&self, segment: Segment, filter: &QueryFilter) -> Option<SegmentHit> {
        let bounds = Shape::Segment {
            start: segment.start,
            end: segment.end,
        }
        .bounds();
        let cells = self.cells_for_bounds(bounds);
        let mut seen: HashSet<SimId> = HashSet::default();
        let mut best: Option<(SimNum, SimId, (Entity, SimNum))> = None;

        for cell in cells {
            if let Some(bucket) = self.buckets.get(&cell) {
                for entry in bucket {
                    if !seen.insert(entry.sim_id) {
                        continue;
                    }
                    let Some(data) = self.entries.get(&entry.entity) else {
                        continue;
                    };
                    if !filter.matches(data) {
                        continue;
                    }

                    let hit_distance = match data.volume {
                        Volume::Circle { radius } => {
                            segment_circle_intersection(&segment, data.position.center, radius)
                        }
                        Volume::Aabb { half_extents } => {
                            segment_aabb_intersection(&segment, data.position.center, half_extents)
                        }
                    };

                    let Some(hit) = hit_distance else {
                        continue;
                    };

                    let should_replace = match best {
                        None => true,
                        Some((best_distance, best_id, _)) => match hit.start.cmp(&best_distance) {
                            Ordering::Less => true,
                            Ordering::Equal => entry.sim_id.0 < best_id.0,
                            Ordering::Greater => false,
                        },
                    };

                    if should_replace {
                        best = Some((hit.start, entry.sim_id, (entry.entity, hit.end)));
                    }
                }
            }
        }

        best.map(|(distance, _, (entity, end))| SegmentHit {
            entity,
            start: distance,
            end,
        })
    }

    fn epsilon(&self) -> SimNum {
        // Smallest positive increment supported by SimNum.
        SimNum::from_bits(1)
    }

    fn min_cell_size() -> SimNum {
        SimNum::from_num(1)
    }

    fn cell_coord_floor(&self, value: SimNum) -> i32 {
        let cell = self.cell_size;
        if cell <= SimNum::from_num(0) {
            return 0;
        }
        let ratio = value / cell;
        ratio.to_num::<i32>()
    }

    fn insert_entry(&mut self, mut entry: EntryData) {
        entry.bounds = entry.volume.bounds(entry.position.center);
        let cells = self.cells_for_bounds(entry.bounds);
        for cell in &cells {
            let bucket = self.buckets.entry(*cell).or_insert_with(SmallVec::new);
            insert_sorted(
                bucket,
                BucketEntry {
                    entity: entry.entity,
                    sim_id: entry.sim_id,
                },
            );
        }
        entry.cells = cells;
        self.entries.insert(entry.entity, entry);
    }

    fn remove_entry(&mut self, entity: Entity) -> Option<EntryData> {
        let entry = self.entries.remove(&entity)?;
        for cell in &entry.cells {
            if let Some(bucket) = self.buckets.get_mut(cell) {
                if let Ok(index) =
                    bucket.binary_search_by(|candidate| candidate.sim_id.0.cmp(&entry.sim_id.0))
                {
                    bucket.remove(index);
                }
                if bucket.is_empty() {
                    self.buckets.remove(cell);
                }
            }
        }
        Some(entry)
    }

    fn upsert_entry(&mut self, entry: EntryData) {
        if self.entries.contains_key(&entry.entity) {
            let _ = self.remove_entry(entry.entity);
        }
        self.insert_entry(entry);
    }

    fn cells_for_bounds(&self, bounds: Bounds) -> SmallVec<[IVec2; 8]> {
        let min_cell_x = self.cell_coord_floor(bounds.min.x);
        let min_cell_y = self.cell_coord_floor(bounds.min.y);
        let mut max_cell_x = self.cell_coord_floor(bounds.max.x - self.epsilon());
        let mut max_cell_y = self.cell_coord_floor(bounds.max.y - self.epsilon());
        if max_cell_x < min_cell_x {
            max_cell_x = min_cell_x;
        }
        if max_cell_y < min_cell_y {
            max_cell_y = min_cell_y;
        }
        let mut cells = SmallVec::<[IVec2; 8]>::new();
        for cell_y in min_cell_y..=max_cell_y {
            for cell_x in min_cell_x..=max_cell_x {
                cells.push(IVec2::new(cell_x, cell_y));
            }
        }
        cells
    }
}

fn insert_sorted(bucket: &mut SmallVec<[BucketEntry; 8]>, entry: BucketEntry) {
    match bucket.binary_search_by(|candidate| candidate.sim_id.0.cmp(&entry.sim_id.0)) {
        Ok(index) => {
            bucket[index] = entry;
        }
        Err(index) => {
            bucket.insert(index, entry);
        }
    };
}

trait Filterable {
    fn matches(&self, data: &EntryData) -> bool;
}

impl Filterable for QueryFilter {
    fn matches(&self, data: &EntryData) -> bool {
        if self.include_layers != 0 && data.flags.block_layers & self.include_layers == 0 {
            return false;
        }
        if self.exclude_layers != 0 && data.flags.block_layers & self.exclude_layers != 0 {
            return false;
        }
        if let Some(predicate) = self.predicate {
            predicate(data.entity)
        } else {
            true
        }
    }
}

/// Line segment described by start/end points. Segment sweeps return the first
/// blocking entity along the path in deterministic order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start: SimVec2,
    pub end: SimVec2,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SegmentSpan {
    start: SimNum,
    end: SimNum,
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

fn simnum_to_raw(value: SimNum) -> i128 {
    i128::from(value.to_bits())
}

fn raw_to_simnum(raw: i128) -> SimNum {
    let min = i128::from(i32::MIN);
    let max = i128::from(i32::MAX);
    let clamped = raw.clamp(min, max) as i32;
    SimNum::from_bits(clamped)
}

fn int_sqrt(value: i128) -> i128 {
    if value <= 0 {
        return 0;
    }
    let mut n = value as u128;
    let mut result: u128 = 0;
    let mut bit: u128 = 1 << 126;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if n >= result + bit {
            n -= result + bit;
            result = (result >> 1) + bit;
        } else {
            result >>= 1;
        }
        bit >>= 2;
    }
    result as i128
}

fn circle_radius_for_aabb(half_extents: SimVec2) -> SimNum {
    let sum_sq = half_extents.x * half_extents.x + half_extents.y * half_extents.y;
    sum_sq.sqrt()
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

fn segment_circle_intersection(
    segment: &Segment,
    center: SimVec2,
    radius: SimNum,
) -> Option<SegmentSpan> {
    let zero = SimNum::from_num(0);
    let start_to_center = vec_sub(segment.start, center);
    let radius = radius.max(zero);
    let radius_sq = radius.checked_mul(radius).unwrap_or(SimNum::MAX);

    let dx = simnum_to_raw(segment.end.x - segment.start.x);
    let dy = simnum_to_raw(segment.end.y - segment.start.y);
    if dx == 0 && dy == 0 {
        if start_to_center.magnitude_squared() <= radius_sq {
            return Some(SegmentSpan {
                start: zero,
                end: zero,
            });
        }
        return None;
    }

    let fx = simnum_to_raw(segment.start.x - center.x);
    let fy = simnum_to_raw(segment.start.y - center.y);
    let radius_raw = simnum_to_raw(radius);

    let a = dx * dx + dy * dy;
    if a == 0 {
        return None;
    }

    let b = 2 * (fx * dx + fy * dy);
    let c = fx * fx + fy * fy - radius_raw * radius_raw;

    let discriminant = b * b - 4 * a * c;
    if discriminant < 0 {
        return None;
    }
    let sqrt_disc = int_sqrt(discriminant);
    let denom = 2 * a;
    if denom == 0 {
        return None;
    }

    let segment_len_raw = int_sqrt(a);
    if segment_len_raw == 0 {
        if start_to_center.magnitude_squared() <= radius_sq {
            return Some(SegmentSpan {
                start: zero,
                end: zero,
            });
        }
        return None;
    }

    let mut distances: SmallVec<[SimNum; 2]> = SmallVec::new();
    if start_to_center.magnitude_squared() <= radius_sq {
        distances.push(zero);
    }

    for numerator in [-b - sqrt_disc, -b + sqrt_disc] {
        if numerator < 0 || numerator > denom {
            continue;
        }
        let distance_raw = (segment_len_raw * numerator) / denom;
        if distance_raw < 0 {
            continue;
        }
        let distance = raw_to_simnum(distance_raw);
        distances.push(distance.max(zero));
    }

    if distances.is_empty() {
        None
    } else {
        distances.sort();
        let start = distances[0];
        let end = *distances.last().unwrap();
        Some(SegmentSpan { start, end })
    }
}

fn segment_aabb_intersection(
    segment: &Segment,
    center: SimVec2,
    half_extents: SimVec2,
) -> Option<SegmentSpan> {
    let zero = SimNum::from_num(0);
    let one = SimNum::from_num(1);
    let dir = vec_sub(segment.end, segment.start);
    let mut t_min = zero;
    let mut t_max = one;

    if point_inside_aabb(segment.start, center, half_extents) {
        if dir.magnitude_squared() == zero {
            return Some(SegmentSpan {
                start: zero,
                end: zero,
            });
        }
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
            std::mem::swap(&mut t0, &mut t1);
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
            std::mem::swap(&mut t0, &mut t1);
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
    if segment_len == zero {
        return Some(SegmentSpan {
            start: zero,
            end: zero,
        });
    }

    let entry_t = t_min.max(zero).min(one);
    let exit_t = t_max.max(zero).min(one);
    if exit_t < entry_t {
        return None;
    }
    Some(SegmentSpan {
        start: (segment_len * entry_t).max(zero),
        end: (segment_len * exit_t).max(zero),
    })
}

fn maintain_spatial_index(
    config: Res<SpatialConfig>,
    mut index: ResMut<SpatialIndex>,
    mut dirty_entities: ResMut<SpatialDirtyEntities>,
    all_entries: Query<(
        Entity,
        &SimIdComponent,
        &SpatialPosition,
        Option<&SpatialCircle>,
        Option<&SpatialAabb>,
        Option<&SpatialFlags>,
    )>,
    mut removed_positions: RemovedComponents<SpatialPosition>,
    mut removed_circles: RemovedComponents<SpatialCircle>,
    mut removed_aabbs: RemovedComponents<SpatialAabb>,
    mut removed_flags: RemovedComponents<SpatialFlags>,
    mut removed_ids: RemovedComponents<SimIdComponent>,
) {
    if config.is_changed() {
        index.configure(*config);
        index.clear();
        dirty_entities.clear();
        for (entity, sim_id, position, circle, aabb, flags) in &all_entries {
            let Some(volume) = volume_from_components(circle, aabb) else {
                continue;
            };
            let entry = EntryData::new(
                entity,
                sim_id.0,
                *position,
                volume,
                flags.copied().unwrap_or_default(),
            );
            index.insert_entry(entry);
        }
        return;
    }

    let mut to_remove: HashSet<Entity> = HashSet::default();
    for entity in removed_positions.read() {
        to_remove.insert(entity);
    }
    for entity in removed_circles.read() {
        to_remove.insert(entity);
    }
    for entity in removed_aabbs.read() {
        to_remove.insert(entity);
    }
    for entity in removed_ids.read() {
        to_remove.insert(entity);
    }

    let mut flags_removed: SmallVec<[Entity; 8]> = SmallVec::new();
    for entity in removed_flags.read() {
        flags_removed.push(entity);
        to_remove.insert(entity);
    }

    for &entity in to_remove.iter() {
        let _ = index.remove_entry(entity);
    }

    let mut pending_updates = dirty_entities.drain();
    if !pending_updates.is_empty() {
        if !to_remove.is_empty() {
            pending_updates.retain(|entity| !to_remove.contains(entity));
        }

        if !pending_updates.is_empty() {
            let mut upserts: Vec<EntryData> = Vec::with_capacity(pending_updates.len());
            for entity in pending_updates {
                if let Ok((entity, sim_id, position, circle, aabb, flags)) = all_entries.get(entity)
                {
                    if let Some(volume) = volume_from_components(circle, aabb) {
                        upserts.push(EntryData::new(
                            entity,
                            sim_id.0,
                            *position,
                            volume,
                            flags.copied().unwrap_or_default(),
                        ));
                    } else {
                        let _ = index.remove_entry(entity);
                    }
                }
            }

            if !upserts.is_empty() {
                upserts.sort_by_key(|entry| entry.sim_id.0);
                for entry in upserts {
                    index.upsert_entry(entry);
                }
            }
        }
    }

    for entity in flags_removed {
        if let Ok((entity, sim_id, position, circle, aabb, _)) = all_entries.get(entity) {
            if let Some(volume) = volume_from_components(circle, aabb) {
                let entry =
                    EntryData::new(entity, sim_id.0, *position, volume, SpatialFlags::default());
                index.upsert_entry(entry);
            }
        }
    }
}

fn volume_from_components(
    circle: Option<&SpatialCircle>,
    aabb: Option<&SpatialAabb>,
) -> Option<Volume> {
    if let Some(circle) = circle {
        Some(Volume::Circle {
            radius: circle.radius,
        })
    } else if let Some(aabb) = aabb {
        Some(Volume::Aabb {
            half_extents: aabb.half_extents,
        })
    } else {
        None
    }
}

fn collect_spatial_dirty(
    mut dirty: ResMut<SpatialDirtyEntities>,
    query: Query<
        Entity,
        Or<(
            Added<SimIdComponent>,
            Changed<SimIdComponent>,
            Changed<SpatialPosition>,
            Added<SpatialPosition>,
            Changed<SpatialCircle>,
            Added<SpatialCircle>,
            Changed<SpatialAabb>,
            Added<SpatialAabb>,
            Changed<SpatialFlags>,
            Added<SpatialFlags>,
        )>,
    >,
) {
    for entity in &query {
        dirty.mark(entity);
    }
}

/// Plugin that wires the spatial systems into the fixed simulation schedule.
#[derive(Default)]
pub struct SpatialPlugin;

impl Plugin for SpatialPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SpatialConfig>()
            .init_resource::<SpatialIndex>()
            .init_resource::<SpatialDirtyEntities>()
            .add_systems(
                FixedSimSchedule,
                collect_spatial_dirty
                    .in_set(FixedCoreSet::Spatial)
                    .before(maintain_spatial_index),
            )
            .add_systems(
                FixedSimSchedule,
                maintain_spatial_index.in_set(FixedCoreSet::Spatial),
            );
    }
}

/// Produce a deterministic hash summarising the spatial index contents.
pub fn spatial_state_hash(index: &SpatialIndex) -> u64 {
    let mut cells: Vec<(IVec2, Vec<u64>)> = Vec::new();
    for (cell, bucket) in &index.buckets {
        if bucket.is_empty() {
            continue;
        }
        let mut ids: Vec<u64> = bucket.iter().map(|entry| entry.sim_id.0).collect();
        ids.sort_unstable();
        ids.dedup();
        cells.push((*cell, ids));
    }

    cells.sort_by_key(|(cell, _)| (cell.x, cell.y));

    hash_with_u64(|hasher| {
        hasher.write_i32(index.cell_size.to_bits());
        hasher.write_u32(cells.len() as u32);
        for (cell, ids) in cells {
            hasher.write_i32(cell.x);
            hasher.write_i32(cell.y);
            hasher.write_u32(ids.len() as u32);
            for id in ids {
                hasher.write_u64(id);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;
    use frontide_core::FixedSimPlugin;

    #[test]
    fn query_returns_sorted_results_and_respects_filters() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());
        app.world_mut().spawn((
            SimIdComponent(SimId(1)),
            SpatialPosition::from_xy(SimNum::from_num(4), SimNum::from_num(4)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                query_layers: 0,
                block_layers: 0b01,
            },
        ));
        app.world_mut().spawn((
            SimIdComponent(SimId(2)),
            SpatialPosition::from_xy(SimNum::from_num(8), SimNum::from_num(4)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                query_layers: 0,
                block_layers: 0b10,
            },
        ));
        app.world_mut().spawn((
            SimIdComponent(SimId(3)),
            SpatialPosition::from_xy(SimNum::from_num(100), SimNum::from_num(100)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                query_layers: 0,
                block_layers: 0b01,
            },
        ));

        app.world_mut().run_schedule(FixedSimSchedule);

        let index = app.world().resource::<SpatialIndex>();
        let shape = Shape::Circle {
            center: SimVec2::from_i32(6, 4),
            radius: SimNum::from_num(4),
        };
        let filter = QueryFilter {
            include_layers: 0b11,
            ..QueryFilter::default()
        };
        let entities = index.query_area(shape, &filter);
        assert_eq!(entities.len(), 2);

        let first_id = app
            .world()
            .get::<SimIdComponent>(entities[0])
            .map(|component| component.0 .0)
            .unwrap();
        let second_id = app
            .world()
            .get::<SimIdComponent>(entities[1])
            .map(|component| component.0 .0)
            .unwrap();
        assert!(first_id < second_id);
    }

    #[test]
    fn cone_query_includes_entities_within_angle() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());

        app.world_mut().spawn((
            SimIdComponent(SimId(10)),
            SpatialPosition::from_xy(SimNum::from_num(6), SimNum::from_num(0)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                block_layers: 0b01,
                ..SpatialFlags::default()
            },
        ));

        app.world_mut().spawn((
            SimIdComponent(SimId(11)),
            SpatialPosition::from_xy(SimNum::from_num(0), SimNum::from_num(6)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                block_layers: 0b01,
                ..SpatialFlags::default()
            },
        ));

        app.world_mut().run_schedule(FixedSimSchedule);

        let index = app.world().resource::<SpatialIndex>();
        let shape = Shape::Cone {
            origin: SimVec2::from_i32(0, 0),
            direction: SimVec2::from_i32(1, 0),
            radius: SimNum::from_num(10),
            cos_half_angle: SimNum::from_num(0.5),
        };
        let filter = QueryFilter {
            include_layers: 0b01,
            ..QueryFilter::default()
        };
        let entities = index.query_area(shape, &filter);
        assert_eq!(entities.len(), 1);
        let entity = entities[0];
        let sim_id = app.world().get::<SimIdComponent>(entity).unwrap().0 .0;
        assert_eq!(sim_id, 10);
    }

    #[test]
    fn first_hit_segment_prefers_closer_entity() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());

        let fast = app
            .world_mut()
            .spawn((
                SimIdComponent(SimId(20)),
                SpatialPosition::from_xy(SimNum::from_num(3), SimNum::from_num(0)),
                SpatialCircle::new(SimNum::from_num(1)),
                SpatialFlags {
                    block_layers: 0b01,
                    ..SpatialFlags::default()
                },
            ))
            .id();
        let _slow = app
            .world_mut()
            .spawn((
                SimIdComponent(SimId(21)),
                SpatialPosition::from_xy(SimNum::from_num(8), SimNum::from_num(0)),
                SpatialCircle::new(SimNum::from_num(1)),
                SpatialFlags {
                    block_layers: 0b01,
                    ..SpatialFlags::default()
                },
            ))
            .id();

        app.world_mut().run_schedule(FixedSimSchedule);

        let segment = Segment {
            start: SimVec2::from_i32(0, 0),
            end: SimVec2::from_i32(12, 0),
        };
        let filter = QueryFilter {
            include_layers: 0b01,
            ..QueryFilter::default()
        };
        {
            let index = app.world().resource::<SpatialIndex>();
            let hit = index
                .first_hit_segment(segment, &filter)
                .expect("expected hit");
            assert_eq!(hit.start, SimNum::from_num(2));
            assert!(hit.end >= hit.start);
            let hit_id = app.world().get::<SimIdComponent>(hit.entity).unwrap().0 .0;
            assert_eq!(hit_id, 20);
        }

        // Despawn the closer entity and ensure the farther one is reported next tick.
        app.world_mut().despawn(fast);
        app.world_mut().run_schedule(FixedSimSchedule);
        {
            let index = app.world().resource::<SpatialIndex>();
            let next_hit = index
                .first_hit_segment(segment, &filter)
                .expect("expected hit");
            let next_id = app
                .world()
                .get::<SimIdComponent>(next_hit.entity)
                .unwrap()
                .0
                 .0;
            assert_eq!(next_id, 21);
        }
    }

    #[test]
    fn dirty_queue_updates_spatial_position_once() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());

        let entity = app
            .world_mut()
            .spawn((
                SimIdComponent(SimId(100)),
                SpatialPosition::from_xy(SimNum::from_num(0), SimNum::from_num(0)),
                SpatialCircle::new(SimNum::from_num(1)),
                SpatialFlags {
                    block_layers: 0b01,
                    ..SpatialFlags::default()
                },
            ))
            .id();

        app.world_mut().run_schedule(FixedSimSchedule);

        {
            let mut pos = app
                .world_mut()
                .get_mut::<SpatialPosition>(entity)
                .expect("position present");
            pos.center.x = SimNum::from_num(32);
            pos.center.y = SimNum::from_num(0);
            // mutate again before the next schedule run to emulate multiple changes.
            pos.center.x = SimNum::from_num(48);
        }

        app.world_mut().run_schedule(FixedSimSchedule);

        let index = app.world().resource::<SpatialIndex>();
        let filter = QueryFilter {
            include_layers: 0b01,
            ..QueryFilter::default()
        };

        let near_old = Shape::Circle {
            center: SimVec2::from_i32(0, 0),
            radius: SimNum::from_num(1),
        };
        let old_hits = index.query_area(near_old, &filter);
        assert!(
            old_hits.is_empty(),
            "entity should have been removed from old cell"
        );

        let near_new = Shape::Circle {
            center: SimVec2::from_i32(48, 0),
            radius: SimNum::from_num(2),
        };
        let new_hits = index.query_area(near_new, &filter);
        assert_eq!(new_hits.len(), 1);
        assert_eq!(new_hits[0], entity);
    }

    #[test]
    fn first_hit_segment_reports_zero_span_when_inside() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());

        let entity = app
            .world_mut()
            .spawn((
                SimIdComponent(SimId(500)),
                SpatialPosition::from_xy(SimNum::from_num(4), SimNum::from_num(4)),
                SpatialCircle::new(SimNum::from_num(2)),
                SpatialFlags {
                    block_layers: 0b01,
                    ..SpatialFlags::default()
                },
            ))
            .id();

        app.world_mut().run_schedule(FixedSimSchedule);

        let segment = Segment {
            start: SimVec2::from_i32(4, 4),
            end: SimVec2::from_i32(4, 4),
        };
        let filter = QueryFilter {
            include_layers: 0b01,
            ..QueryFilter::default()
        };
        let index = app.world().resource::<SpatialIndex>();
        let hit = index
            .first_hit_segment(segment, &filter)
            .expect("expected hit");
        assert_eq!(hit.entity, entity);
        assert_eq!(hit.start, SimNum::from_num(0));
        assert_eq!(hit.end, SimNum::from_num(0));
    }

    #[test]
    fn first_hit_segment_grazes_circle_at_tangent() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());

        let entity = app
            .world_mut()
            .spawn((
                SimIdComponent(SimId(600)),
                SpatialPosition::from_xy(SimNum::from_num(5), SimNum::from_num(5)),
                SpatialCircle::new(SimNum::from_num(1)),
                SpatialFlags {
                    block_layers: 0b01,
                    ..SpatialFlags::default()
                },
            ))
            .id();

        app.world_mut().run_schedule(FixedSimSchedule);

        let segment = Segment {
            start: SimVec2::from_i32(0, 4),
            end: SimVec2::from_i32(10, 4),
        };
        let filter = QueryFilter {
            include_layers: 0b01,
            ..QueryFilter::default()
        };
        let index = app.world().resource::<SpatialIndex>();
        let hit = index
            .first_hit_segment(segment, &filter)
            .expect("expected tangent hit");
        assert_eq!(hit.entity, entity);
        assert!(hit.start >= SimNum::from_num(4));
        assert!(hit.end >= hit.start);
        assert!(
            (hit.end - hit.start).abs() <= SimNum::from_num(0.1),
            "tangent should produce near-zero span"
        );
    }

    #[test]
    fn spatial_state_hash_reflects_cell_membership() {
        let mut app = App::new();
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());

        app.world_mut().spawn((
            SimIdComponent(SimId(42)),
            SpatialPosition::from_xy(SimNum::from_num(2), SimNum::from_num(2)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                block_layers: 0b01,
                ..SpatialFlags::default()
            },
        ));

        app.world_mut().run_schedule(FixedSimSchedule);
        let index = app.world().resource::<SpatialIndex>();
        let first_hash = spatial_state_hash(index);

        app.world_mut().spawn((
            SimIdComponent(SimId(43)),
            SpatialPosition::from_xy(SimNum::from_num(10), SimNum::from_num(10)),
            SpatialCircle::new(SimNum::from_num(1)),
            SpatialFlags {
                block_layers: 0b01,
                ..SpatialFlags::default()
            },
        ));
        app.world_mut().run_schedule(FixedSimSchedule);
        let second_hash = spatial_state_hash(app.world().resource::<SpatialIndex>());
        assert_ne!(first_hash, second_hash);
    }
}

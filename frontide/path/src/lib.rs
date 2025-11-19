use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use frontide_io::{NavCell, NavGrid};

#[cfg(feature = "terrain_cost_in_path")]
use frontide_core::SimNum;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GridPos {
    pub x: u32,
    pub y: u32,
}

impl GridPos {
    pub fn new(x: u32, y: u32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Footprint {
    Small,
    Medium,
    Large,
}

impl Footprint {
    fn level(self) -> u8 {
        match self {
            Footprint::Small => 1,
            Footprint::Medium => 2,
            Footprint::Large => 3,
        }
    }
}

pub fn find_path(grid: &NavGrid, start: GridPos, goal: GridPos) -> PathResult {
    find_path_with_cache(grid, start, goal, Footprint::Small, None)
}

pub fn find_path_with_cache(
    grid: &NavGrid,
    start: GridPos,
    goal: GridPos,
    footprint: Footprint,
    mut cache: Option<&mut PathCache>,
) -> PathResult {
    find_path_inner(grid, start, goal, footprint, &mut cache, None)
}

#[cfg(feature = "terrain_cost_in_path")]
pub fn find_path_with_terrain(
    grid: &NavGrid,
    terrain: &frontide_terrain::TerrainRuntime,
    start: GridPos,
    goal: GridPos,
    footprint: Footprint,
    mut cache: Option<&mut PathCache>,
) -> PathResult {
    let adapter = TerrainCostAdapter { terrain };
    find_path_inner(grid, start, goal, footprint, &mut cache, Some(&adapter))
}

fn find_path_inner(
    grid: &NavGrid,
    start: GridPos,
    goal: GridPos,
    footprint: Footprint,
    cache: &mut Option<&mut PathCache>,
    cost_hook: Option<&dyn PathCostHook>,
) -> PathResult {
    if start == goal {
        return PathResult::Found {
            waypoints: vec![start],
            cost: 0,
        };
    }

    if let Some(cache) = cache.as_mut() {
        if let Some(cached) = cache.lookup(nav_grid_id(grid), footprint, start, goal) {
            log::trace!(
                "path cache hit grid={:?} fp={:?} start=({},{}) goal=({},{})",
                nav_grid_id(grid),
                footprint,
                start.x,
                start.y,
                goal.x,
                goal.y
            );
            return cached;
        }
    }

    let width = grid.width();
    let height = grid.height();

    if !is_walkable(grid, start, footprint) || !is_walkable(grid, goal, footprint) {
        let result = PathResult::Blocked;
        if let Some(cache) = cache.as_mut() {
            log::trace!(
                "path cache miss-blocked grid={:?} fp={:?} start=({},{}) goal=({},{})",
                nav_grid_id(grid),
                footprint,
                start.x,
                start.y,
                goal.x,
                goal.y
            );
            cache.store(nav_grid_id(grid), footprint, start, goal, result.clone());
        }
        return result;
    }

    let node_count = (width as usize) * (height as usize);
    let mut open = BinaryHeap::new();
    let mut g_scores = vec![u32::MAX; node_count];
    let mut came_from: Vec<Option<GridPos>> = vec![None; node_count];

    let start_idx = index(width, start);
    g_scores[start_idx] = 0;
    open.push(QueueEntry::new(start, 0, heuristic(start, goal), 0));

    let mut visit_counter: u64 = 1;

    while let Some(QueueEntry { pos, g_score, .. }) = open.pop() {
        if pos == goal {
            let mut waypoints = reconstruct_path(goal, start, &came_from, width);
            waypoints.insert(0, start);
            let result = PathResult::Found {
                waypoints,
                cost: g_score,
            };
            if let Some(cache) = cache.as_mut() {
                log::trace!(
                    "path cache store-hit grid={:?} fp={:?} start=({},{}) goal=({},{}) cost={}",
                    nav_grid_id(grid),
                    footprint,
                    start.x,
                    start.y,
                    goal.x,
                    goal.y,
                    g_score
                );
                cache.store(nav_grid_id(grid), footprint, start, goal, result.clone());
            }
            return result;
        }

        let idx = index(width, pos);
        if g_score > g_scores[idx] {
            continue; // stale queue entry
        }

        for neighbour in neighbours(pos, width, height) {
            if !is_walkable(grid, neighbour, footprint) {
                continue;
            }
            let neighbor_idx = index(width, neighbour);
            let mut tentative_g = g_score.saturating_add(10);
            if let Some(hook) = cost_hook {
                tentative_g = tentative_g.saturating_add(hook.cost_for(neighbour));
            }
            if tentative_g < g_scores[neighbor_idx] {
                came_from[neighbor_idx] = Some(pos);
                g_scores[neighbor_idx] = tentative_g;
                let f_score = tentative_g + heuristic(neighbour, goal);
                open.push(QueueEntry::new(
                    neighbour,
                    tentative_g,
                    f_score,
                    visit_counter,
                ));
                visit_counter += 1;
            }
        }
    }

    if let Some(cache) = cache.as_mut() {
        log::trace!(
            "path cache store-blocked grid={:?} fp={:?} start=({},{}) goal=({},{})",
            nav_grid_id(grid),
            footprint,
            start.x,
            start.y,
            goal.x,
            goal.y
        );
        cache.store(
            nav_grid_id(grid),
            footprint,
            start,
            goal,
            PathResult::Blocked,
        );
    }
    PathResult::Blocked
}

trait PathCostHook {
    fn cost_for(&self, cell: GridPos) -> u32;
}

#[cfg(feature = "terrain_cost_in_path")]
struct TerrainCostAdapter<'a> {
    terrain: &'a frontide_terrain::TerrainRuntime,
}

#[cfg(feature = "terrain_cost_in_path")]
impl<'a> PathCostHook for TerrainCostAdapter<'a> {
    fn cost_for(&self, cell: GridPos) -> u32 {
        self.terrain
            .cell_effect(cell.x, cell.y)
            .map(|effect| simnum_to_cost(effect.path_cost_add))
            .unwrap_or(0)
    }
}

#[cfg(feature = "terrain_cost_in_path")]
fn simnum_to_cost(value: SimNum) -> u32 {
    let raw = value.to_bits() as i64;
    if raw <= 0 {
        return 0;
    }
    // Convert from Q16.16 to integer cost, rounding up so small positive deltas still affect search.
    ((raw + 0xFFFF) >> 16) as u32
}

fn reconstruct_path(
    goal: GridPos,
    start: GridPos,
    came_from: &[Option<GridPos>],
    width: u32,
) -> Vec<GridPos> {
    let mut current = goal;
    let mut path = Vec::new();
    while current != start {
        path.push(current);
        let idx = index(width, current);
        if let Some(prev) = came_from[idx] {
            current = prev;
        } else {
            break;
        }
    }
    path.reverse();
    path
}

fn neighbours(pos: GridPos, width: u32, height: u32) -> impl Iterator<Item = GridPos> {
    let mut result = Vec::with_capacity(4);
    if pos.y > 0 {
        result.push(GridPos::new(pos.x, pos.y - 1));
    }
    if pos.x + 1 < width {
        result.push(GridPos::new(pos.x + 1, pos.y));
    }
    if pos.y + 1 < height {
        result.push(GridPos::new(pos.x, pos.y + 1));
    }
    if pos.x > 0 {
        result.push(GridPos::new(pos.x - 1, pos.y));
    }
    result.into_iter()
}

fn heuristic(a: GridPos, b: GridPos) -> u32 {
    let dx = if a.x > b.x { a.x - b.x } else { b.x - a.x };
    let dy = if a.y > b.y { a.y - b.y } else { b.y - a.y };
    (dx + dy) * 10
}

fn is_walkable(grid: &NavGrid, pos: GridPos, footprint: Footprint) -> bool {
    match grid.get(pos.x, pos.y) {
        Some(NavCell::Footprint(level)) => level >= footprint.level(),
        _ => false,
    }
}

fn index(width: u32, pos: GridPos) -> usize {
    (pos.y * width + pos.x) as usize
}

#[derive(Clone, Copy, Debug)]
struct QueueEntry {
    pos: GridPos,
    g_score: u32,
    f_score: u32,
    order: u64,
}

impl QueueEntry {
    fn new(pos: GridPos, g_score: u32, f_score: u32, order: u64) -> Self {
        Self {
            pos,
            g_score,
            f_score,
            order,
        }
    }
}

impl PartialEq for QueueEntry {
    fn eq(&self, other: &Self) -> bool {
        self.f_score == other.f_score && self.g_score == other.g_score && self.pos == other.pos
    }
}

impl Eq for QueueEntry {}

impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_score
            .cmp(&self.f_score)
            .then_with(|| other.g_score.cmp(&self.g_score))
            .then_with(|| self.pos.y.cmp(&other.pos.y))
            .then_with(|| self.pos.x.cmp(&other.pos.x))
            .then_with(|| self.order.cmp(&other.order))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontide_io::{
        bake_layers,
        map::{MapData, MapHeader, ResourceCell, MAP_VERSION},
    };

    fn simple_map() -> NavGrid {
        let map = MapData::new(
            MapHeader::new(MAP_VERSION, 1, 4, 3),
            vec![0; 12],
            vec![1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1],
            vec![ResourceCell::Empty; 12],
            vec![0; 12],
        )
        .unwrap();
        let baked = bake_layers(&map);
        baked.nav
    }

    #[test]
    fn path_finds_clear_route() {
        let nav = simple_map();
        let result = find_path(&nav, GridPos::new(0, 0), GridPos::new(3, 2));
        match result {
            PathResult::Found { waypoints, cost } => {
                assert!(cost > 0);
                assert_eq!(waypoints.last().copied(), Some(GridPos::new(3, 2)));
            }
            PathResult::Blocked => panic!("expected path"),
        }
    }

    #[test]
    fn path_respects_blockers() {
        let nav = simple_map();
        let result = find_path(&nav, GridPos::new(1, 1), GridPos::new(2, 1));
        assert!(matches!(result, PathResult::Blocked));
    }

    #[test]
    fn deterministic_tie_breaking() {
        let map = MapData::new(
            MapHeader::new(MAP_VERSION, 1, 3, 3),
            vec![0; 9],
            vec![1, 1, 1, 1, 1, 1, 1, 1, 1],
            vec![ResourceCell::Empty; 9],
            vec![0; 9],
        )
        .unwrap();
        let nav = bake_layers(&map).nav;
        let result_a = find_path(&nav, GridPos::new(0, 0), GridPos::new(2, 2));
        let result_b = find_path(&nav, GridPos::new(0, 0), GridPos::new(2, 2));
        assert_eq!(result_a, result_b);
        if let PathResult::Found { waypoints, .. } = result_a {
            let expected_end = waypoints.last().copied().unwrap();
            assert_eq!(expected_end, GridPos::new(2, 2));
        }
    }

    #[test]
    fn cache_hits_return_cached_result() {
        let nav = simple_map();
        let mut cache = PathCache::new(4);
        let start = GridPos::new(0, 0);
        let goal = GridPos::new(3, 2);

        let first = find_path_with_cache(&nav, start, goal, Footprint::Small, Some(&mut cache));
        let second = find_path_with_cache(&nav, start, goal, Footprint::Small, Some(&mut cache));
        assert_eq!(first, second);
        assert!(cache
            .lookup(nav_grid_id(&nav), Footprint::Small, start, goal)
            .is_some());
    }

    #[test]
    fn cache_evicts_old_entries() {
        let nav = simple_map();
        let mut cache = PathCache::new(1);
        let start = GridPos::new(0, 0);
        let goal_a = GridPos::new(3, 2);
        let goal_b = GridPos::new(0, 2);

        find_path_with_cache(&nav, start, goal_a, Footprint::Small, Some(&mut cache));
        assert!(cache
            .lookup(nav_grid_id(&nav), Footprint::Small, start, goal_a)
            .is_some());

        find_path_with_cache(&nav, start, goal_b, Footprint::Small, Some(&mut cache));
        assert!(cache
            .lookup(nav_grid_id(&nav), Footprint::Small, start, goal_b)
            .is_some());
        assert!(cache
            .lookup(nav_grid_id(&nav), Footprint::Small, start, goal_a)
            .is_none());
    }

    #[test]
    fn local_avoidance_prevents_collisions() {
        let nav = simple_map();
        let requests = [
            LocalAvoidanceRequest {
                agent_id: 1,
                position: GridPos::new(0, 0),
                desired: Some(GridPos::new(1, 0)),
                footprint: Footprint::Small,
            },
            LocalAvoidanceRequest {
                agent_id: 2,
                position: GridPos::new(0, 1),
                desired: Some(GridPos::new(1, 0)),
                footprint: Footprint::Small,
            },
        ];
        let resolved = resolve_local_avoidance(&nav, &requests);
        assert_eq!(resolved.len(), 2);
        let first = resolved.iter().find(|r| r.agent_id == 1).unwrap();
        let second = resolved.iter().find(|r| r.agent_id == 2).unwrap();
        assert_eq!(first.resolved, GridPos::new(1, 0));
        assert_ne!(second.resolved, GridPos::new(1, 0));
    }

    #[test]
    fn formation_line_aligns_with_facing() {
        let config = FormationConfig::new(
            GridPos::new(10, 10),
            Facing::North,
            FormationStyle::Line,
            1,
            4,
        );
        let slots = formation_slots(config);
        assert_eq!(slots.len(), 4);
        assert_eq!(slots[0], GridPos::new(10, 10));
        assert_eq!(slots[1], GridPos::new(10, 11));
        assert_eq!(slots[2], GridPos::new(10, 12));
    }

    #[test]
    fn formation_block_generates_grid() {
        let config = FormationConfig::new(
            GridPos::new(5, 5),
            Facing::East,
            FormationStyle::Block { columns: 2 },
            1,
            4,
        );
        let slots = formation_slots(config);
        assert_eq!(slots.len(), 4);
        let expected = vec![
            GridPos::new(5, 5),
            GridPos::new(5, 6),
            GridPos::new(4, 5),
            GridPos::new(4, 6),
        ];
        assert_eq!(slots, expected);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PathResult {
    Found { waypoints: Vec<GridPos>, cost: u32 },
    Blocked,
}

impl Clone for PathResult {
    fn clone(&self) -> Self {
        match self {
            PathResult::Found { waypoints, cost } => PathResult::Found {
                waypoints: waypoints.clone(),
                cost: *cost,
            },
            PathResult::Blocked => PathResult::Blocked,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PathCache {
    entries: VecDeque<CacheEntry>,
    capacity: usize,
}

impl PathCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity,
        }
    }

    pub fn lookup(
        &self,
        grid_id: GridId,
        footprint: Footprint,
        start: GridPos,
        goal: GridPos,
    ) -> Option<PathResult> {
        self.entries
            .iter()
            .rev()
            .find(|entry| {
                entry.grid == grid_id
                    && entry.footprint == footprint
                    && entry.start == start
                    && entry.goal == goal
            })
            .map(|entry| entry.result.clone())
    }

    pub fn store(
        &mut self,
        grid_id: GridId,
        footprint: Footprint,
        start: GridPos,
        goal: GridPos,
        result: PathResult,
    ) {
        if self.capacity == 0 {
            return;
        }

        if let Some(existing) = self.entries.iter_mut().find(|entry| {
            entry.grid == grid_id
                && entry.footprint == footprint
                && entry.start == start
                && entry.goal == goal
        }) {
            existing.result = result;
            return;
        }

        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(CacheEntry {
            grid: grid_id,
            footprint,
            start,
            goal,
            result,
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Facing {
    North,
    East,
    South,
    West,
}

impl Facing {
    fn forward(self) -> (i32, i32) {
        match self {
            Facing::North => (0, -1),
            Facing::East => (1, 0),
            Facing::South => (0, 1),
            Facing::West => (-1, 0),
        }
    }

    fn right(self) -> (i32, i32) {
        match self {
            Facing::North => (1, 0),
            Facing::East => (0, 1),
            Facing::South => (-1, 0),
            Facing::West => (0, -1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormationStyle {
    Line,
    Block { columns: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormationConfig {
    pub anchor: GridPos,
    pub facing: Facing,
    pub style: FormationStyle,
    pub spacing: u32,
    pub count: usize,
}

impl FormationConfig {
    pub fn new(
        anchor: GridPos,
        facing: Facing,
        style: FormationStyle,
        spacing: u32,
        count: usize,
    ) -> Self {
        Self {
            anchor,
            facing,
            style,
            spacing,
            count,
        }
    }
}

pub fn formation_slots(config: FormationConfig) -> Vec<GridPos> {
    let spacing = config.spacing.max(1) as i32;
    let forward = config.facing.forward();
    let backward = (-forward.0, -forward.1);
    let right = config.facing.right();

    match config.style {
        FormationStyle::Line => {
            let mut slots = Vec::with_capacity(config.count);
            for index in 0..config.count {
                let offset = (
                    backward.0 * index as i32 * spacing,
                    backward.1 * index as i32 * spacing,
                );
                slots.push(apply_offset(config.anchor, offset.0, offset.1));
            }
            slots
        }
        FormationStyle::Block { columns } => {
            let columns = columns.max(1);
            let mut slots = Vec::with_capacity(config.count);
            for index in 0..config.count {
                let row = (index / columns) as i32;
                let col = (index % columns) as i32;
                let forward_offset = (backward.0 * row * spacing, backward.1 * row * spacing);
                let lateral_offset = (right.0 * col * spacing, right.1 * col * spacing);
                let x = config.anchor.x as i32 + forward_offset.0 + lateral_offset.0;
                let y = config.anchor.y as i32 + forward_offset.1 + lateral_offset.1;
                slots.push(GridPos::new(clamp_u32(x), clamp_u32(y)));
            }
            slots
        }
    }
}

fn apply_offset(base: GridPos, dx: i32, dy: i32) -> GridPos {
    let x = base.x as i32 + dx;
    let y = base.y as i32 + dy;
    GridPos::new(clamp_u32(x), clamp_u32(y))
}

fn clamp_u32(value: i32) -> u32 {
    if value < 0 {
        0
    } else {
        value as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalAvoidanceRequest {
    pub agent_id: u64,
    pub position: GridPos,
    pub desired: Option<GridPos>,
    pub footprint: Footprint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalAvoidanceResult {
    pub agent_id: u64,
    pub resolved: GridPos,
}

pub fn resolve_local_avoidance(
    grid: &NavGrid,
    requests: &[LocalAvoidanceRequest],
) -> Vec<LocalAvoidanceResult> {
    if requests.is_empty() {
        return Vec::new();
    }

    let mut sorted = requests.to_vec();
    sorted.sort_by_key(|req| req.agent_id);

    let width = grid.width();
    let height = grid.height();

    let mut occupancy: HashMap<GridPos, u64> = sorted
        .iter()
        .map(|req| (req.position, req.agent_id))
        .collect();
    let mut reserved: HashMap<GridPos, u64> = HashMap::new();
    let mut results = Vec::with_capacity(sorted.len());

    for req in sorted {
        occupancy.remove(&req.position);
        if !is_walkable(grid, req.position, req.footprint) {
            // Treat invalid current cell as a blocked state; skip.
            continue;
        }

        let mut resolved = req.position;

        if let Some(target) = req.desired {
            if candidate_available(
                grid,
                target,
                req.footprint,
                &reserved,
                &occupancy,
                width,
                height,
            ) {
                resolved = target;
            } else {
                if let Some(alternative) = fallback_position(
                    grid,
                    req.position,
                    req.footprint,
                    &reserved,
                    &occupancy,
                    width,
                    height,
                ) {
                    resolved = alternative;
                }
            }
        } else if let Some(alternative) = fallback_position(
            grid,
            req.position,
            req.footprint,
            &reserved,
            &occupancy,
            width,
            height,
        ) {
            resolved = alternative;
        }

        reserved.insert(resolved, req.agent_id);
        occupancy.insert(resolved, req.agent_id);
        results.push(LocalAvoidanceResult {
            agent_id: req.agent_id,
            resolved,
        });
    }

    results
}

fn candidate_available(
    grid: &NavGrid,
    candidate: GridPos,
    footprint: Footprint,
    reserved: &HashMap<GridPos, u64>,
    occupancy: &HashMap<GridPos, u64>,
    width: u32,
    height: u32,
) -> bool {
    if candidate.x >= width || candidate.y >= height {
        return false;
    }

    if reserved.contains_key(&candidate) {
        return false;
    }

    if !is_walkable(grid, candidate, footprint) {
        return false;
    }

    match occupancy.get(&candidate) {
        Some(_) => false,
        None => true,
    }
}

fn fallback_position(
    grid: &NavGrid,
    origin: GridPos,
    footprint: Footprint,
    reserved: &HashMap<GridPos, u64>,
    occupancy: &HashMap<GridPos, u64>,
    width: u32,
    height: u32,
) -> Option<GridPos> {
    const OFFSETS: &[(i32, i32)] = &[(0, 0), (1, 0), (0, 1), (-1, 0), (0, -1)];

    for &(dx, dy) in OFFSETS {
        let Some(candidate) = offset_within(origin, dx, dy, width, height) else {
            continue;
        };
        if candidate_available(
            grid, candidate, footprint, reserved, occupancy, width, height,
        ) {
            return Some(candidate);
        }
    }
    None
}

fn offset_within(origin: GridPos, dx: i32, dy: i32, width: u32, height: u32) -> Option<GridPos> {
    let nx = origin.x as i32 + dx;
    let ny = origin.y as i32 + dy;
    if nx < 0 || ny < 0 {
        return None;
    }
    if nx as u32 >= width || ny as u32 >= height {
        return None;
    }
    Some(GridPos::new(nx as u32, ny as u32))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GridId(u64);

impl GridId {
    pub fn new(id: u64) -> Self {
        Self(id)
    }
}

fn nav_grid_id(grid: &NavGrid) -> GridId {
    let ptr = grid.tiles().as_ptr() as u64;
    let dims = ((grid.width() as u64) << 32) ^ (grid.height() as u64);
    GridId::new(ptr ^ dims)
}

#[derive(Clone, Debug)]
struct CacheEntry {
    grid: GridId,
    footprint: Footprint,
    start: GridPos,
    goal: GridPos,
    result: PathResult,
}

//! Deterministic stat projections and modifier scaffolding for FRONTIDE units.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use frontide_core::{FixedCoreSet, FixedSimSchedule, SimNum, SimTick};
use ron::de as ron_de;
use serde::{Deserialize, Serialize};
use serde_yaml;
use smallvec::SmallVec;

/// Identifier for a registered base stat archetype.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StatsArchetypeId(pub String);

impl From<&str> for StatsArchetypeId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Component with archetype baseline statistics sourced from data.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct BaseStats {
    pub move_speed: SimNum,
    pub attack_speed: SimNum,
    pub damage_min: SimNum,
    pub damage_max: SimNum,
    pub armor: SimNum,
    pub hp_max: SimNum,
    pub hp_regen: SimNum,
    /// Extensible key/value pairs for future stats.
    pub extra: BTreeMap<String, SimNum>,
}

impl Default for BaseStats {
    fn default() -> Self {
        Self {
            move_speed: SimNum::from_num(1),
            attack_speed: SimNum::from_num(1),
            damage_min: SimNum::from_num(1),
            damage_max: SimNum::from_num(1),
            armor: SimNum::from_num(0),
            hp_max: SimNum::from_num(1),
            hp_regen: SimNum::from_num(0),
            extra: BTreeMap::new(),
        }
    }
}

fn default_move_speed() -> f32 {
    1.0
}

fn default_attack_speed() -> f32 {
    1.0
}

fn default_damage_min() -> f32 {
    1.0
}

fn default_damage_max() -> f32 {
    1.0
}

fn default_armor() -> f32 {
    0.0
}

fn default_hp_max() -> f32 {
    1.0
}

fn default_hp_regen() -> f32 {
    0.0
}

fn default_extra_stats() -> BTreeMap<String, f32> {
    BTreeMap::new()
}

/// Serializable definition for an archetype's base stats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsArchetypeDefinition {
    /// Unique identifier for the archetype (kebab-case recommended).
    pub id: String,
    /// Baseline movement speed (tiles per second in fixed point).
    #[serde(default = "default_move_speed")]
    pub move_speed: f32,
    /// Baseline attack cadence expressed as attacks per second.
    #[serde(default = "default_attack_speed")]
    pub attack_speed: f32,
    /// Minimum damage per attack.
    #[serde(default = "default_damage_min")]
    pub damage_min: f32,
    /// Maximum damage per attack.
    #[serde(default = "default_damage_max")]
    pub damage_max: f32,
    /// Armor/resistance value (can be negative).
    #[serde(default = "default_armor")]
    pub armor: f32,
    /// Maximum hit points.
    #[serde(default = "default_hp_max")]
    pub hp_max: f32,
    /// Regeneration per second.
    #[serde(default = "default_hp_regen")]
    pub hp_regen: f32,
    /// Extra stats exposed to gameplay code.
    #[serde(default = "default_extra_stats")]
    pub extra: BTreeMap<String, f32>,
}

impl StatsArchetypeDefinition {
    /// Parse a definition from a RON string.
    pub fn from_ron_str(input: &str) -> Result<Self> {
        ron_de::from_str(input).context("parsing stats archetype definition (ron)")
    }

    /// Parse a definition from a YAML string.
    pub fn from_yaml_str(input: &str) -> Result<Self> {
        serde_yaml::from_str(input).context("parsing stats archetype definition (yaml)")
    }

    fn into_entry(self) -> Result<(StatsArchetypeId, BaseStats)> {
        let id_str = self.id.trim();
        ensure!(!id_str.is_empty(), "stats archetype id must not be empty");

        ensure!(
            !self.move_speed.is_nan()
                && !self.attack_speed.is_nan()
                && !self.damage_min.is_nan()
                && !self.damage_max.is_nan()
                && !self.hp_max.is_nan()
                && !self.hp_regen.is_nan(),
            "stats '{}' numeric fields must not be NaN",
            id_str
        );

        ensure!(
            self.move_speed >= 0.0,
            "stats '{}' move_speed must be non-negative",
            id_str
        );
        ensure!(
            self.attack_speed >= 0.0,
            "stats '{}' attack_speed must be non-negative",
            id_str
        );
        ensure!(
            self.damage_min >= 0.0,
            "stats '{}' damage_min must be non-negative",
            id_str
        );
        ensure!(
            self.damage_max >= 0.0,
            "stats '{}' damage_max must be non-negative",
            id_str
        );
        ensure!(
            self.hp_max > 0.0,
            "stats '{}' hp_max must be greater than zero",
            id_str
        );

        let mut extra = BTreeMap::new();
        for (key, value) in self.extra.into_iter() {
            let trimmed = key.trim();
            ensure!(
                !trimmed.is_empty(),
                "stats '{}' extra stat key must not be empty",
                id_str
            );
            ensure!(
                !value.is_nan(),
                "stats '{}' extra stat '{}' must not be NaN",
                id_str,
                trimmed
            );
            ensure!(
                extra.insert(trimmed.to_owned(), value).is_none(),
                "stats '{}' duplicate extra stat '{}'",
                id_str,
                trimmed
            );
        }

        let move_speed = SimNum::from_num(self.move_speed);
        let attack_speed = SimNum::from_num(self.attack_speed);
        let damage_min = SimNum::from_num(self.damage_min);
        let damage_max_raw = SimNum::from_num(self.damage_max);
        let armor = SimNum::from_num(self.armor);
        let hp_max = SimNum::from_num(self.hp_max);
        let hp_regen = SimNum::from_num(self.hp_regen);

        let damage_max = damage_max_raw.max(damage_min);

        let extra = extra
            .into_iter()
            .map(|(key, value)| (key, SimNum::from_num(value)))
            .collect();

        let stats = BaseStats {
            move_speed,
            attack_speed,
            damage_min,
            damage_max,
            armor,
            hp_max,
            hp_regen,
            extra,
        };

        Ok((StatsArchetypeId(id_str.to_owned()), stats))
    }
}

/// Wrapper used for documents that group multiple archetypes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsArchetypeSet {
    #[serde(default)]
    pub archetypes: Vec<StatsArchetypeDefinition>,
}

/// Registry of reusable base stats archetypes.
#[derive(Resource, Default)]
pub struct BaseStatsRegistry {
    archetypes: BTreeMap<StatsArchetypeId, Arc<BaseStats>>,
}

impl BaseStatsRegistry {
    /// Insert or replace a base stats archetype.
    pub fn insert(&mut self, id: StatsArchetypeId, stats: BaseStats) -> Arc<BaseStats> {
        let arc = Arc::new(stats);
        self.archetypes.insert(id, arc.clone());
        arc
    }

    /// Lookup an archetype by identifier.
    pub fn get(&self, id: &StatsArchetypeId) -> Option<Arc<BaseStats>> {
        self.archetypes.get(id).cloned()
    }

    /// Register an archetype definition after validation.
    pub fn register_definition(&mut self, definition: StatsArchetypeDefinition) -> Result<()> {
        let (id, stats) = definition.into_entry()?;
        ensure!(
            !self.archetypes.contains_key(&id),
            "duplicate stats archetype '{}'",
            id.0
        );
        self.insert(id, stats);
        Ok(())
    }

    /// Register multiple archetypes.
    pub fn register_definitions(
        &mut self,
        definitions: impl IntoIterator<Item = StatsArchetypeDefinition>,
    ) -> Result<()> {
        for definition in definitions {
            self.register_definition(definition)?;
        }
        Ok(())
    }

    /// Parse and register archetypes from a RON string.
    pub fn register_ron(&mut self, input: &str) -> Result<()> {
        if let Ok(definition) = ron_de::from_str::<StatsArchetypeDefinition>(input) {
            return self.register_definition(definition);
        }

        if let Ok(list) = ron_de::from_str::<Vec<StatsArchetypeDefinition>>(input) {
            return self.register_definitions(list);
        }

        let wrapper: StatsArchetypeSet =
            ron_de::from_str(input).context("parsing stats definition document (ron)")?;
        ensure!(
            !wrapper.archetypes.is_empty(),
            "stats definition document must provide at least one archetype"
        );
        self.register_definitions(wrapper.archetypes)
    }

    /// Parse and register archetypes from a YAML string.
    pub fn register_yaml(&mut self, input: &str) -> Result<()> {
        if let Ok(definition) = serde_yaml::from_str::<StatsArchetypeDefinition>(input) {
            return self.register_definition(definition);
        }

        if let Ok(list) = serde_yaml::from_str::<Vec<StatsArchetypeDefinition>>(input) {
            return self.register_definitions(list);
        }

        let wrapper: StatsArchetypeSet =
            serde_yaml::from_str(input).context("parsing stats definition document (yaml)")?;
        ensure!(
            !wrapper.archetypes.is_empty(),
            "stats definition document must provide at least one archetype"
        );
        self.register_definitions(wrapper.archetypes)
    }
}

/// Clamp definition applied to a stat projection.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatClamp {
    /// Minimum value allowed for the stat (inclusive).
    pub min: Option<SimNum>,
    /// Maximum value allowed for the stat (inclusive).
    pub max: Option<SimNum>,
}

impl StatClamp {
    /// Construct a clamp with only a minimum bound.
    pub fn with_min(min: SimNum) -> Self {
        Self {
            min: Some(min),
            max: None,
        }
    }

    /// Construct a clamp with only a maximum bound.
    pub fn with_max(max: SimNum) -> Self {
        Self {
            min: None,
            max: Some(max),
        }
    }

    /// Construct a clamp with both minimum and maximum bounds.
    pub fn with_bounds(min: SimNum, max: SimNum) -> Self {
        Self {
            min: Some(min),
            max: Some(max),
        }
    }

    fn clamp(&self, value: SimNum) -> SimNum {
        let mut result = value;
        if let Some(min) = self.min {
            result = result.max(min);
        }
        if let Some(max) = self.max {
            result = result.min(max);
        }
        result
    }
}

/// Registry storing clamp rules for stats (built-in and custom keys).
#[derive(Resource, Clone, Debug, Default)]
pub struct StatClampRegistry {
    clamps: BTreeMap<String, StatClamp>,
}

impl StatClampRegistry {
    /// Assign a clamp rule for the provided stat key.
    pub fn set<S: Into<String>>(&mut self, stat: S, clamp: StatClamp) {
        self.clamps.insert(stat.into(), clamp);
    }

    /// Remove a clamp for the provided stat.
    pub fn remove(&mut self, stat: &str) -> Option<StatClamp> {
        self.clamps.remove(stat)
    }

    /// Clamp a value using the stored rule if present.
    pub fn clamp_value(&self, stat: &str, value: SimNum) -> SimNum {
        self.clamps
            .get(stat)
            .map(|clamp| clamp.clamp(value))
            .unwrap_or(value)
    }
}

/// Defines how a modifier should be combined with base stats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModMode {
    AddFlat,
    AddPercent,
    Multiply,
}

/// Unique identifier for the source of a modifier.
pub type ModSource = u64;

/// Describes a single stat modifier applied to an entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatMod {
    pub source: ModSource,
    pub stat: String,
    pub mode: ModMode,
    pub value: SimNum,
    pub apply_order: u16,
    pub expires_at: Option<SimTick>,
}

impl StatMod {
    /// Returns true if the modifier has expired at the provided tick.
    pub fn is_expired(&self, now: SimTick) -> bool {
        self.expires_at
            .map_or(false, |deadline| deadline.0 <= now.0)
    }
}

/// Component tracking all modifiers active on an entity.
#[derive(Component, Default, Debug, Clone)]
pub struct StatModifiers {
    pub stacks: SmallVec<[StatMod; 8]>,
}

impl StatModifiers {
    /// Push a modifier and keep the stack sorted.
    pub fn push(&mut self, modifier: StatMod) {
        self.stacks.push(modifier);
        self.sort_stacks();
    }

    /// Insert or replace a modifier by source, returning true if the stack changed.
    pub fn upsert(&mut self, modifier: StatMod) -> bool {
        if let Some(existing) = self
            .stacks
            .iter_mut()
            .find(|entry| entry.source == modifier.source)
        {
            if existing.stat == modifier.stat
                && existing.mode == modifier.mode
                && existing.value == modifier.value
                && existing.apply_order == modifier.apply_order
                && existing.expires_at == modifier.expires_at
            {
                return false;
            }
            *existing = modifier;
            self.sort_stacks();
            true
        } else {
            self.push(modifier);
            true
        }
    }

    /// Remove all modifiers associated with the provided source.
    pub fn remove_source(&mut self, source: ModSource) -> bool {
        let before = self.stacks.len();
        self.stacks.retain(|modifier| modifier.source != source);
        before != self.stacks.len()
    }

    /// Remove modifiers that have expired at the provided tick.
    pub fn prune_expired(&mut self, now: SimTick) -> bool {
        let before = self.stacks.len();
        self.stacks.retain(|modifier| !modifier.is_expired(now));
        before != self.stacks.len()
    }

    /// Sort the modifier stack by deterministic order.
    pub fn sort(&mut self) {
        self.sort_stacks();
    }

    fn sort_stacks(&mut self) {
        self.stacks.sort_by(|a, b| {
            a.apply_order
                .cmp(&b.apply_order)
                .then_with(|| a.source.cmp(&b.source))
        });
    }
}

/// Derived stats that feed downstream simulation systems.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct FinalStats {
    pub move_speed: SimNum,
    pub attack_period_ticks: u32,
    pub damage_min: SimNum,
    pub damage_max: SimNum,
    pub armor: SimNum,
    pub hp_max: SimNum,
    pub hp_regen_per_tick: SimNum,
    /// Additional stats keyed by name (author-defined).
    pub extra: BTreeMap<String, SimNum>,
}

impl Default for FinalStats {
    fn default() -> Self {
        Self {
            move_speed: SimNum::from_num(1),
            attack_period_ticks: 30,
            damage_min: SimNum::from_num(1),
            damage_max: SimNum::from_num(1),
            armor: SimNum::from_num(0),
            hp_max: SimNum::from_num(1),
            hp_regen_per_tick: SimNum::from_num(0),
            extra: BTreeMap::new(),
        }
    }
}

/// Marker component flagging that final stats should be recomputed.
#[derive(Component, Default, Debug)]
pub struct StatsDirty(pub bool);

impl StatsDirty {
    /// Mark the stat projection as dirty.
    pub fn mark(&mut self) {
        self.0 = true;
    }

    /// Returns true if stats need to be recomputed.
    pub fn is_dirty(&self) -> bool {
        self.0
    }

    /// Reset the dirty flag.
    pub fn clear(&mut self) {
        self.0 = false;
    }
}

fn ensure_stats_components(
    mut commands: Commands,
    add_final: Query<Entity, (With<BaseStats>, Without<FinalStats>)>,
    add_dirty: Query<Entity, (With<BaseStats>, Without<StatsDirty>)>,
) {
    for entity in &add_final {
        commands.entity(entity).insert(FinalStats::default());
    }

    for entity in &add_dirty {
        commands.entity(entity).insert(StatsDirty(true));
    }
}

fn mark_dirty_on_base_change(
    mut query: Query<
        &mut StatsDirty,
        (With<BaseStats>, Or<(Added<BaseStats>, Changed<BaseStats>)>),
    >,
) {
    for mut dirty in &mut query {
        dirty.mark();
    }
}

/// Plugin wiring the deterministic stat recomputation system.
#[derive(Default)]
pub struct StatsPlugin;

impl Plugin for StatsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BaseStatsRegistry>()
            .init_resource::<StatClampRegistry>()
            .add_systems(
                FixedSimSchedule,
                (
                    ensure_stats_components,
                    mark_dirty_on_base_change,
                    prune_and_recompute_stats,
                )
                    .chain()
                    .in_set(FixedCoreSet::Stats),
            );
    }
}

fn prune_and_recompute_stats(world: &mut World) {
    let tick = *world.resource::<SimTick>();
    let clamp_snapshot = world.get_resource::<StatClampRegistry>().cloned();
    let clamp_ref = clamp_snapshot.as_ref();
    let mut query = world.query::<(
        &BaseStats,
        &mut StatModifiers,
        &mut FinalStats,
        &mut StatsDirty,
    )>();

    for (base, mut modifiers, mut final_stats, mut dirty) in query.iter_mut(world) {
        if modifiers.prune_expired(tick) {
            dirty.mark();
        }

        if !dirty.is_dirty() {
            continue;
        }

        recompute_stats(base, &mut modifiers, &mut final_stats, clamp_ref);
        dirty.clear();
    }
}

fn recompute_stats(
    base: &BaseStats,
    modifiers: &mut StatModifiers,
    final_stats: &mut FinalStats,
    clamps: Option<&StatClampRegistry>,
) {
    const TICKS_PER_SECOND: u32 = 30;

    let mut move_speed = base.move_speed;
    let mut attack_speed = base.attack_speed;
    let mut damage_min = base.damage_min;
    let mut damage_max = base.damage_max;
    let mut armor = base.armor;
    let mut hp_max = base.hp_max;
    let mut hp_regen = base.hp_regen;
    let mut extra = base.extra.clone();

    for modifier in modifiers.stacks.iter() {
        apply_modifier(
            modifier,
            &mut move_speed,
            &mut attack_speed,
            &mut damage_min,
            &mut damage_max,
            &mut armor,
            &mut hp_max,
            &mut hp_regen,
            &mut extra,
        );
    }

    if damage_max < damage_min {
        damage_max = damage_min;
    }

    move_speed = clamp_non_negative(move_speed);
    attack_speed = clamp_non_negative(attack_speed);
    damage_min = clamp_non_negative(damage_min);
    damage_max = clamp_non_negative(damage_max);
    hp_max = clamp_non_negative(hp_max);
    hp_regen = clamp_non_negative(hp_regen);

    if let Some(clamps) = clamps {
        move_speed = clamps.clamp_value("move_speed", move_speed);
        attack_speed = clamps.clamp_value("attack_speed", attack_speed);
        damage_min = clamps.clamp_value("damage_min", damage_min);
        damage_max = clamps.clamp_value("damage_max", damage_max);
        armor = clamps.clamp_value("armor", armor);
        hp_max = clamps.clamp_value("hp_max", hp_max);
        hp_regen = clamps.clamp_value("hp_regen", hp_regen);
        for (key, value) in extra.iter_mut() {
            *value = clamps.clamp_value(key, *value);
        }
    }

    let ticks_per_second = SimNum::from_num(TICKS_PER_SECOND as i32);

    let attack_period_ticks = if attack_speed > SimNum::from_num(0) {
        let period = ticks_per_second / attack_speed;
        let ceil = period.ceil();
        let mut ticks = ceil.to_num::<u32>();
        if ticks == 0 {
            ticks = 1;
        }
        ticks
    } else {
        u32::MAX
    };

    let hp_regen_per_tick = hp_regen / ticks_per_second;

    let hp_regen_per_tick = if let Some(clamps) = clamps {
        clamps.clamp_value("hp_regen_per_tick", hp_regen_per_tick)
    } else {
        hp_regen_per_tick
    };

    final_stats.move_speed = move_speed;
    final_stats.attack_period_ticks = attack_period_ticks;
    final_stats.damage_min = damage_min;
    final_stats.damage_max = damage_max;
    final_stats.armor = armor;
    final_stats.hp_max = hp_max;
    final_stats.hp_regen_per_tick = hp_regen_per_tick;
    final_stats.extra = extra;
}

fn apply_modifier(
    modifier: &StatMod,
    move_speed: &mut SimNum,
    attack_speed: &mut SimNum,
    damage_min: &mut SimNum,
    damage_max: &mut SimNum,
    armor: &mut SimNum,
    hp_max: &mut SimNum,
    hp_regen: &mut SimNum,
    extra: &mut BTreeMap<String, SimNum>,
) {
    let target = match modifier.stat.as_str() {
        "move_speed" => Some(move_speed),
        "attack_speed" => Some(attack_speed),
        "damage_min" => Some(damage_min),
        "damage_max" => Some(damage_max),
        "armor" => Some(armor),
        "hp_max" => Some(hp_max),
        "hp_regen" => Some(hp_regen),
        other => {
            let entry = extra
                .entry(other.to_owned())
                .or_insert_with(|| SimNum::from_num(0));
            Some(entry)
        }
    };

    if let Some(value) = target {
        match modifier.mode {
            ModMode::AddFlat => {
                *value += modifier.value;
            }
            ModMode::AddPercent => {
                *value += *value * modifier.value;
            }
            ModMode::Multiply => {
                *value *= modifier.value;
            }
        }
    }
}

fn clamp_non_negative(value: SimNum) -> SimNum {
    value.max(SimNum::from_num(0))
}

/// Add a stat modifier to an entity, ensuring supporting components exist and marking stats dirty.
pub fn add_modifier(world: &mut World, entity: Entity, modifier: StatMod) -> Result<()> {
    {
        let mut entity_mut = world.entity_mut(entity);
        if !entity_mut.contains::<StatModifiers>() {
            entity_mut.insert(StatModifiers::default());
        }
        if !entity_mut.contains::<StatsDirty>() {
            entity_mut.insert(StatsDirty(true));
        }
        if !entity_mut.contains::<FinalStats>() {
            entity_mut.insert(FinalStats::default());
        }
    }

    {
        let mut modifiers = world
            .get_mut::<StatModifiers>(entity)
            .context("entity missing StatModifiers component")?;
        modifiers.push(modifier);
    }

    if let Some(mut dirty) = world.get_mut::<StatsDirty>(entity) {
        dirty.mark();
    }

    Ok(())
}

/// Remove all modifiers originating from `source`, returning whether any were cleared.
pub fn remove_modifiers_by_source(
    world: &mut World,
    entity: Entity,
    source: ModSource,
) -> Result<bool> {
    let mut removed = false;
    if let Some(mut modifiers) = world.get_mut::<StatModifiers>(entity) {
        removed = modifiers.remove_source(source);
        if removed {
            if let Some(mut dirty) = world.get_mut::<StatsDirty>(entity) {
                dirty.mark();
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::system::RunSystemOnce;
    use frontide_core::SimNum;
    use std::collections::BTreeMap;

    #[test]
    fn stats_definition_registers_from_ron() {
        let hero_def = StatsArchetypeDefinition::from_ron_str(
            r#"
            (
                id: "hero",
                move_speed: 3,
                attack_speed: 2,
                damage_min: 5,
                damage_max: 8,
                armor: 1,
                hp_max: 120,
                hp_regen: 1,
                extra: { "energy": 10 },
            )
        "#,
        )
        .expect("hero definition");

        let worker_def = StatsArchetypeDefinition::from_ron_str(
            r#"
            (
                id: "worker",
            )
        "#,
        )
        .expect("worker definition");

        let mut registry = BaseStatsRegistry::default();
        registry
            .register_definitions(vec![hero_def, worker_def])
            .expect("registered");

        let hero_stats = registry
            .get(&StatsArchetypeId("hero".into()))
            .expect("hero stats");
        assert_eq!(hero_stats.move_speed, SimNum::from_num(3));
        assert_eq!(hero_stats.damage_max, SimNum::from_num(8));
        assert_eq!(hero_stats.extra.get("energy"), Some(&SimNum::from_num(10)));

        let worker_stats = registry
            .get(&StatsArchetypeId("worker".into()))
            .expect("worker stats");
        assert_eq!(worker_stats.damage_min, SimNum::from_num(1));
        assert_eq!(worker_stats.hp_max, SimNum::from_num(1));
    }

    #[test]
    fn stats_definition_rejects_duplicates_and_invalid_values() {
        let mut registry = BaseStatsRegistry::default();
        registry
            .register_definition(
                StatsArchetypeDefinition::from_ron_str("(id: \"archer\", hp_max: 10)")
                    .expect("archer definition"),
            )
            .expect("first archetype");

        let duplicate = registry.register_definition(
            StatsArchetypeDefinition::from_ron_str("(id: \"archer\")").expect("dup definition"),
        );
        assert!(duplicate.is_err(), "expected duplicate archetype to error");

        let invalid = StatsArchetypeDefinition {
            id: "broken".into(),
            move_speed: -1.0,
            attack_speed: 0.0,
            damage_min: 1.0,
            damage_max: 1.0,
            armor: 0.0,
            hp_max: 1.0,
            hp_regen: 0.0,
            extra: BTreeMap::new(),
        };

        assert!(
            invalid.into_entry().is_err(),
            "negative move speed rejected"
        );
    }

    #[test]
    fn stats_registry_loads_wrapper_document() {
        let input = r#"
            (
                archetypes: [
                    (
                        id: "blade",
                        move_speed: 4,
                        hp_max: 90,
                    ),
                    (
                        id: "archer",
                        hp_max: 70,
                    ),
                ],
            )
        "#;

        let mut registry = BaseStatsRegistry::default();
        registry.register_ron(input).expect("wrapper registered");
        assert!(registry.get(&StatsArchetypeId("blade".into())).is_some());
        assert!(registry.get(&StatsArchetypeId("archer".into())).is_some());
    }

    #[test]
    fn modifier_expiration_check() {
        let modifier = StatMod {
            source: 1,
            stat: "move_speed".into(),
            mode: ModMode::AddFlat,
            value: SimNum::from_num(1),
            apply_order: 10,
            expires_at: Some(SimTick(5)),
        };

        assert!(!modifier.is_expired(SimTick(4)));
        assert!(modifier.is_expired(SimTick(5)));
    }

    #[test]
    fn recompute_applies_modifiers() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));

        let entity = world
            .spawn((
                BaseStats {
                    move_speed: SimNum::from_num(1),
                    attack_speed: SimNum::from_num(1),
                    damage_min: SimNum::from_num(5),
                    damage_max: SimNum::from_num(7),
                    armor: SimNum::from_num(0),
                    hp_max: SimNum::from_num(100),
                    hp_regen: SimNum::from_num(3),
                    extra: BTreeMap::new(),
                },
                StatModifiers::default(),
                FinalStats::default(),
                StatsDirty(true),
            ))
            .id();

        {
            let mut modifiers = world
                .get_mut::<StatModifiers>(entity)
                .expect("modifiers present");
            modifiers.push(StatMod {
                source: 1,
                stat: "move_speed".into(),
                mode: ModMode::AddFlat,
                value: SimNum::from_num(1),
                apply_order: 0,
                expires_at: None,
            });
            modifiers.push(StatMod {
                source: 2,
                stat: "damage_min".into(),
                mode: ModMode::Multiply,
                value: SimNum::from_num(1.5),
                apply_order: 10,
                expires_at: None,
            });
        }

        world
            .get_mut::<StatsDirty>(entity)
            .expect("dirty present")
            .mark();

        prune_and_recompute_stats(&mut world);

        let final_stats = world.get::<FinalStats>(entity).expect("final stats");
        assert_eq!(final_stats.move_speed, SimNum::from_num(2));
        assert_eq!(final_stats.damage_min, SimNum::from_num(7.5));
        assert_eq!(final_stats.attack_period_ticks, 30);
    }

    #[test]
    fn ensure_components_adds_missing_and_marks_dirty_on_change() {
        let mut world = World::new();
        world.spawn(BaseStats::default());

        world.run_system_once(ensure_stats_components);

        let entity = world.iter_entities().next().unwrap().id();
        assert!(world.get::<FinalStats>(entity).is_some());
        assert!(world.get::<StatsDirty>(entity).is_some());

        world.run_system_once(mark_dirty_on_base_change);
        {
            let mut dirty = world.get_mut::<StatsDirty>(entity).unwrap();
            dirty.clear();
        }

        {
            let mut base = world.get_mut::<BaseStats>(entity).unwrap();
            base.move_speed = SimNum::from_num(5);
        }

        world.run_system_once(mark_dirty_on_base_change);
        assert!(world.get::<StatsDirty>(entity).unwrap().is_dirty());
    }

    #[test]
    fn add_modifier_helper_marks_dirty() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        let entity = world.spawn(BaseStats::default()).id();

        add_modifier(
            &mut world,
            entity,
            StatMod {
                source: 42,
                stat: "move_speed".into(),
                mode: ModMode::AddFlat,
                value: SimNum::from_num(2),
                apply_order: 10,
                expires_at: None,
            },
        )
        .expect("modifier added");

        let modifiers = world.get::<StatModifiers>(entity).unwrap();
        assert_eq!(modifiers.stacks.len(), 1);
        assert!(world.get::<StatsDirty>(entity).unwrap().is_dirty());
    }

    #[test]
    fn clamp_registry_limits_extra_stat() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StatClampRegistry::default());
        world
            .resource_mut::<StatClampRegistry>()
            .set("energy", StatClamp::with_max(SimNum::from_num(50)));

        let mut extra = BTreeMap::new();
        extra.insert("energy".into(), SimNum::from_num(120));

        let entity = world
            .spawn((
                BaseStats {
                    move_speed: SimNum::from_num(1),
                    attack_speed: SimNum::from_num(1),
                    damage_min: SimNum::from_num(1),
                    damage_max: SimNum::from_num(1),
                    armor: SimNum::from_num(0),
                    hp_max: SimNum::from_num(100),
                    hp_regen: SimNum::from_num(0),
                    extra,
                },
                StatModifiers::default(),
                FinalStats::default(),
                StatsDirty(true),
            ))
            .id();

        prune_and_recompute_stats(&mut world);

        let final_stats = world.get::<FinalStats>(entity).unwrap();
        assert_eq!(final_stats.extra.get("energy"), Some(&SimNum::from_num(50)));
    }
}

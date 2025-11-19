//! Deterministic status effect scaffolding for FRONTIDE units.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use blake3::Hasher;
use frontide_core::{FixedCoreSet, FixedSimSchedule, SimNum, SimTick};
use frontide_stats::{ModMode, StatMod, StatModifiers, StatsDirty};
use ron::de as ron_de;
use serde::{Deserialize, Serialize};
use serde_yaml;
use smallvec::SmallVec;

/// Identifier for a status specification.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StatusId(pub String);

impl From<&str> for StatusId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Identifier for a guard predicate referenced by status applications.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuardId(pub String);

impl From<&str> for GuardId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Parsed guard invocation (`[!]id[:argument]`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuardCall {
    pub id: GuardId,
    pub argument: Option<String>,
    pub negate: bool,
}

impl GuardCall {
    /// Parse a guard call from its textual representation.
    pub fn parse(input: &str) -> Result<Self, GuardParseError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(GuardParseError::new("guard string must not be empty"));
        }

        let (negate, rest) = if let Some(stripped) = trimmed.strip_prefix('!') {
            (true, stripped)
        } else {
            (false, trimmed)
        };

        let mut parts = rest.splitn(2, ':');
        let id_part = parts.next().unwrap().trim();
        if id_part.is_empty() {
            return Err(GuardParseError::new("guard id must not be empty"));
        }

        let argument = parts
            .next()
            .map(|arg| {
                let value = arg.trim();
                if value.is_empty() {
                    Err(GuardParseError::new("guard argument must not be empty"))
                } else {
                    Ok(value.to_owned())
                }
            })
            .transpose()?;

        Ok(Self {
            id: GuardId(id_part.to_owned()),
            argument,
            negate,
        })
    }

    fn as_string(&self) -> String {
        let mut repr = String::new();
        if self.negate {
            repr.push('!');
        }
        repr.push_str(&self.id.0);
        if let Some(arg) = &self.argument {
            repr.push(':');
            repr.push_str(arg);
        }
        repr
    }
}

impl Serialize for GuardCall {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.as_string())
    }
}

impl<'de> Deserialize<'de> for GuardCall {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        GuardCall::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Error returned when parsing guard call strings.
#[derive(Debug)]
pub struct GuardParseError {
    message: String,
}

impl GuardParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for GuardParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for GuardParseError {}

/// How multiple applications of the same status should stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stacking {
    Refresh,
    StackAdd,
    IgnoreWhileActive,
}

/// Optional periodic action attached to a status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Periodic {
    pub period_ticks: u32,
    pub action_id: Option<String>,
}

/// Template describing a stat modifier spawned by a status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatModTemplate {
    pub stat: String,
    pub mode: ModMode,
    pub value: SimNum,
    pub apply_order: u16,
}

/// Immutable specification describing a status effect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusSpec {
    pub id: StatusId,
    pub tags: SmallVec<[String; 4]>,
    pub duration_ticks: u32,
    pub stacking: Stacking,
    pub periodic: Option<Periodic>,
    pub stat_mods: SmallVec<[StatModTemplate; 4]>,
    pub guards: SmallVec<[GuardCall; 2]>,
}

fn default_status_duration() -> u32 {
    1
}

fn default_status_stacking() -> Stacking {
    Stacking::Refresh
}

/// Authoring representation of a stat modifier template.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatModTemplateDefinition {
    /// Target stat to modify.
    pub stat: String,
    /// Combination mode applied to the stat.
    pub mode: ModMode,
    /// Scalar value applied through [`mode`].
    pub value: f32,
    /// Deterministic apply ordering.
    #[serde(default)]
    pub apply_order: u16,
}

/// Serializable status specification definition loaded from authoring data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusSpecDefinition {
    /// Unique identifier for the status.
    pub id: String,
    /// Tags applied to entities carrying this status.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Lifetime of the status in ticks. Zero maps to a single tick.
    #[serde(default = "default_status_duration")]
    pub duration_ticks: u32,
    /// Stacking behaviour for repeated applications.
    #[serde(default = "default_status_stacking")]
    pub stacking: Stacking,
    /// Optional periodic action triggered while the status is active.
    #[serde(default)]
    pub periodic: Option<Periodic>,
    /// Stat modifier templates spawned when the status is applied.
    #[serde(default)]
    pub stat_mods: Vec<StatModTemplateDefinition>,
    /// Guard predicates that gate application of the status.
    #[serde(default)]
    pub guards: Vec<GuardCall>,
}

impl StatusSpecDefinition {
    /// Parse a specification from a RON string.
    pub fn from_ron_str(input: &str) -> Result<Self> {
        ron_de::from_str(input).context("parsing status spec definition (ron)")
    }

    /// Parse a specification from a YAML string.
    pub fn from_yaml_str(input: &str) -> Result<Self> {
        serde_yaml::from_str(input).context("parsing status spec definition (yaml)")
    }

    fn into_spec(self) -> Result<StatusSpec> {
        let id_str = self.id.trim();
        ensure!(!id_str.is_empty(), "status spec id must not be empty");

        let mut tags = SmallVec::<[String; 4]>::new();
        let mut seen_tags = BTreeSet::new();
        for (index, tag) in self.tags.into_iter().enumerate() {
            let trimmed = tag.trim();
            ensure!(
                !trimmed.is_empty(),
                "status '{}' tag at index {} must not be empty",
                id_str,
                index
            );
            ensure!(
                seen_tags.insert(trimmed.to_owned()),
                "status '{}' has duplicate tag '{}'",
                id_str,
                trimmed
            );
            tags.push(trimmed.to_owned());
        }

        let duration = self.duration_ticks.max(1);
        let periodic = match self.periodic {
            Some(periodic) if periodic.period_ticks == 0 => None,
            other => other,
        };

        let mut stat_mods = SmallVec::<[StatModTemplate; 4]>::new();
        for (index, template) in self.stat_mods.into_iter().enumerate() {
            ensure!(
                !template.value.is_nan(),
                "status '{}' modifier {} value must not be NaN",
                id_str,
                index
            );

            let stat_name = template.stat.trim();
            ensure!(
                !stat_name.is_empty(),
                "status '{}' modifier {} stat must not be empty",
                id_str,
                index
            );
            stat_mods.push(StatModTemplate {
                stat: stat_name.to_owned(),
                mode: template.mode,
                value: SimNum::from_num(template.value),
                apply_order: template.apply_order,
            });
        }

        let guards = SmallVec::<[GuardCall; 2]>::from_vec(self.guards);

        Ok(StatusSpec {
            id: StatusId(id_str.to_owned()),
            tags,
            duration_ticks: duration,
            stacking: self.stacking,
            periodic,
            stat_mods,
            guards,
        })
    }
}

/// Status specification document supporting single or batched definitions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum StatusSpecDocument {
    Single(StatusSpecDefinition),
    List(Vec<StatusSpecDefinition>),
    Wrapper { statuses: Vec<StatusSpecDefinition> },
}

impl StatusSpecDocument {
    fn into_vec(self) -> Vec<StatusSpecDefinition> {
        match self {
            StatusSpecDocument::Single(spec) => vec![spec],
            StatusSpecDocument::List(list) => list,
            StatusSpecDocument::Wrapper { statuses } => statuses,
        }
    }
}

/// Active status entry on an entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveStatus {
    pub effect_id: StatusId,
    pub source: u64,
    pub applied_at: SimTick,
    pub expires_at: SimTick,
    pub stacks: u8,
    pub next_periodic_at: Option<SimTick>,
    pub mod_sources: SmallVec<[u64; 4]>,
}

impl ActiveStatus {
    pub fn is_expired(&self, now: SimTick) -> bool {
        self.expires_at.0 <= now.0
    }
}

/// Component containing all statuses affecting an entity.
#[derive(Component, Default, Debug, Clone)]
pub struct StatusEffects {
    pub active: SmallVec<[ActiveStatus; 8]>,
}

impl StatusEffects {
    pub fn has_tag(&self, tag: &str, registry: &StatusSpecRegistry) -> bool {
        self.active.iter().any(|status| {
            registry
                .spec(&status.effect_id)
                .map_or(false, |spec| spec.tags.iter().any(|entry| entry == tag))
        })
    }
}

/// Registry of immutable status specifications.
#[derive(Resource, Default)]
pub struct StatusSpecRegistry {
    specs: BTreeMap<StatusId, Arc<StatusSpec>>,
}

impl StatusSpecRegistry {
    pub fn insert(&mut self, spec: StatusSpec) {
        self.specs.insert(spec.id.clone(), Arc::new(spec));
    }

    pub fn spec(&self, id: &StatusId) -> Option<Arc<StatusSpec>> {
        self.specs.get(id).cloned()
    }

    /// Validate and register a status specification definition.
    pub fn register_definition(&mut self, definition: StatusSpecDefinition) -> Result<()> {
        let spec = definition.into_spec()?;
        let id = spec.id.clone();
        ensure!(
            !self.specs.contains_key(&id),
            "duplicate status spec '{}'",
            id.0
        );
        self.insert(spec);
        Ok(())
    }

    /// Register multiple status specifications in sequence.
    pub fn register_definitions(
        &mut self,
        definitions: impl IntoIterator<Item = StatusSpecDefinition>,
    ) -> Result<()> {
        for definition in definitions {
            self.register_definition(definition)?;
        }
        Ok(())
    }

    /// Parse and register definitions from a RON string.
    pub fn register_ron(&mut self, input: &str) -> Result<()> {
        let document: StatusSpecDocument =
            ron_de::from_str(input).context("parsing status spec document (ron)")?;
        self.register_definitions(document.into_vec())
    }

    /// Parse and register definitions from a YAML string.
    pub fn register_yaml(&mut self, input: &str) -> Result<()> {
        let document: StatusSpecDocument =
            serde_yaml::from_str(input).context("parsing status spec document (yaml)")?;
        self.register_definitions(document.into_vec())
    }
}

/// Signature for guard predicates evaluated during status application.
pub type StatusGuardFn = fn(Entity, &World, Option<&str>) -> bool;

/// Registry mapping guard identifiers to deterministic predicates.
#[derive(Resource, Default)]
pub struct StatusGuardRegistry {
    guards: BTreeMap<GuardId, StatusGuardFn>,
}

impl StatusGuardRegistry {
    pub fn register(&mut self, id: GuardId, guard: StatusGuardFn) -> bool {
        self.guards.insert(id, guard).is_none()
    }

    fn get(&self, id: &GuardId) -> Option<&StatusGuardFn> {
        self.guards.get(id)
    }
}

/// Event fired when a periodic status action is due.
#[derive(Event, Debug, Clone)]
pub struct StatusPeriodicEvent {
    /// Entity carrying the status.
    pub entity: Entity,
    /// Identifier of the status triggering the tick.
    pub status: StatusId,
    /// Optional action identifier specified by the status definition.
    pub action_id: Option<String>,
    /// Stack count at the moment of the tick.
    pub stacks: u8,
}

/// Result of attempting to apply a status effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyStatusResult {
    Applied,
    Refreshed,
    Stacked(u8),
    Ignored,
    GuardFailed,
    MissingSpec,
}

/// Status plugin initialises registries and schedules the maintenance system.
#[derive(Default)]
pub struct StatusPlugin;

impl Plugin for StatusPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StatusSpecRegistry>()
            .init_resource::<StatusGuardRegistry>()
            .add_event::<StatusPeriodicEvent>()
            .add_systems(
                FixedSimSchedule,
                tick_status_effects.in_set(FixedCoreSet::StatusEffects),
            );
    }
}

/// Apply or refresh a status effect on an entity.
pub fn apply_status(
    world: &mut World,
    entity: Entity,
    spec_id: &StatusId,
    source: u64,
) -> ApplyStatusResult {
    let now = match world.get_resource::<SimTick>() {
        Some(tick) => *tick,
        None => return ApplyStatusResult::MissingSpec,
    };

    let spec_registry = match world.get_resource::<StatusSpecRegistry>() {
        Some(registry) => registry,
        None => return ApplyStatusResult::MissingSpec,
    };

    let guard_registry = match world.get_resource::<StatusGuardRegistry>() {
        Some(registry) => registry,
        None => return ApplyStatusResult::MissingSpec,
    };

    let spec = match spec_registry.spec(spec_id) {
        Some(spec) => spec,
        None => return ApplyStatusResult::MissingSpec,
    };

    if !passes_guards(entity, world, spec.as_ref(), guard_registry) {
        return ApplyStatusResult::GuardFailed;
    }

    ensure_components(world, entity);

    let mut old_sources = SmallVec::<[u64; 4]>::new();
    let (status_index, result) = {
        let mut effects = world
            .get_mut::<StatusEffects>(entity)
            .expect("status effects component present");

        if let Some((index, status)) = effects
            .active
            .iter_mut()
            .enumerate()
            .find(|(_, status)| status.effect_id == *spec_id)
        {
            old_sources = status.mod_sources.clone();
            let outcome = match spec.stacking {
                Stacking::Refresh => {
                    status.applied_at = now;
                    status.expires_at = expiry_tick(now, spec.duration_ticks);
                    status.next_periodic_at = periodic_schedule(now, spec.periodic.as_ref());
                    status.stacks = 1;
                    ApplyStatusResult::Refreshed
                }
                Stacking::StackAdd => {
                    let new_stacks = status.stacks.saturating_add(1);
                    status.stacks = new_stacks;
                    status.expires_at = expiry_tick(now, spec.duration_ticks);
                    status.next_periodic_at = periodic_schedule(now, spec.periodic.as_ref());
                    ApplyStatusResult::Stacked(new_stacks)
                }
                Stacking::IgnoreWhileActive => {
                    return ApplyStatusResult::Ignored;
                }
            };
            (Some(index), outcome)
        } else {
            effects.active.push(ActiveStatus {
                effect_id: spec_id.clone(),
                source,
                applied_at: now,
                expires_at: expiry_tick(now, spec.duration_ticks),
                stacks: 1,
                next_periodic_at: periodic_schedule(now, spec.periodic.as_ref()),
                mod_sources: SmallVec::new(),
            });
            effects.active.sort_by(|a, b| {
                a.effect_id
                    .cmp(&b.effect_id)
                    .then_with(|| a.source.cmp(&b.source))
            });
            let idx = effects
                .active
                .iter()
                .position(|status| status.effect_id == *spec_id && status.source == source);
            (idx, ApplyStatusResult::Applied)
        }
    };

    if let Some(index) = status_index {
        sync_status_modifiers(world, entity, index, spec.as_ref(), old_sources);
    }

    result
}

/// Remove up to `max` status effects carrying the given tag.
pub fn dispel_by_tag(world: &mut World, entity: Entity, tag: &str, max: usize) -> usize {
    if max == 0 {
        return 0;
    }

    let mut removed = 0usize;
    world.resource_scope(|world, spec_registry: Mut<StatusSpecRegistry>| {
        removed = dispel_internal(world, &spec_registry, entity, tag, max);
    });
    removed
}

fn dispel_internal(
    world: &mut World,
    spec_registry: &StatusSpecRegistry,
    entity: Entity,
    tag: &str,
    max: usize,
) -> usize {
    let removal_targets: SmallVec<[(usize, SmallVec<[u64; 4]>); 4]> =
        match world.get::<StatusEffects>(entity) {
            Some(effects) => effects
                .active
                .iter()
                .enumerate()
                .filter(|(_, status)| {
                    spec_registry
                        .spec(&status.effect_id)
                        .map_or(false, |spec| spec.tags.iter().any(|entry| entry == tag))
                })
                .take(max)
                .map(|(idx, status)| (idx, status.mod_sources.clone()))
                .collect(),
            None => SmallVec::new(),
        };

    if removal_targets.is_empty() {
        return 0;
    }

    if let Some(mut effects) = world.get_mut::<StatusEffects>(entity) {
        for (index, _) in removal_targets.iter().rev() {
            effects.active.remove(*index);
        }
        if effects.active.is_empty() {
            drop(effects);
            world.entity_mut(entity).remove::<StatusEffects>();
        }
    }

    for (_, sources) in &removal_targets {
        clear_status_modifiers(world, entity, sources);
    }

    removal_targets.len()
}

/// Returns true if the entity currently has a status with the provided tag.
pub fn has_status(world: &World, entity: Entity, tag: &str) -> bool {
    let Some(spec_registry) = world.get_resource::<StatusSpecRegistry>() else {
        return false;
    };

    world
        .get::<StatusEffects>(entity)
        .map_or(false, |effects| effects.has_tag(tag, spec_registry))
}

fn tick_status_effects(world: &mut World) {
    let tick = if let Some(tick) = world.get_resource::<SimTick>() {
        *tick
    } else {
        return;
    };

    world.resource_scope(|world, spec_registry: Mut<StatusSpecRegistry>| {
        tick_status_effects_internal(world, &spec_registry, tick);
    });
}

fn tick_status_effects_internal(
    world: &mut World,
    spec_registry: &StatusSpecRegistry,
    now: SimTick,
) {
    let entities: Vec<Entity> = {
        let mut query = world.query_filtered::<Entity, With<StatusEffects>>();
        query.iter(world).collect()
    };

    let mut periodic_events: Vec<StatusPeriodicEvent> = Vec::new();

    for entity in entities {
        let mut removals: SmallVec<[SmallVec<[u64; 4]>; 4]> = SmallVec::new();
        let mut periodic_updates: Vec<(usize, Arc<StatusSpec>)> = Vec::new();
        let mut periodic_due: SmallVec<[(usize, StatusId, u8, Option<String>); 4]> =
            SmallVec::new();

        if let Some(effects) = world.get::<StatusEffects>(entity) {
            for (index, status) in effects.active.iter().enumerate() {
                if status.is_expired(now) {
                    removals.push(status.mod_sources.clone());
                } else if let Some(spec) = spec_registry.spec(&status.effect_id) {
                    if let Some(periodic) = spec.periodic.as_ref() {
                        if status
                            .next_periodic_at
                            .map_or(false, |next| now.0 >= next.0)
                        {
                            periodic_due.push((
                                index,
                                status.effect_id.clone(),
                                status.stacks,
                                periodic.action_id.clone(),
                            ));
                        }
                    }
                    periodic_updates.push((index, spec));
                }
            }
        }

        if removals.is_empty() && periodic_updates.is_empty() {
            continue;
        }

        if let Some(mut effects) = world.get_mut::<StatusEffects>(entity) {
            for (index, spec) in periodic_updates {
                if let Some(status) = effects.active.get_mut(index) {
                    advance_periodic_schedule(status, spec.as_ref(), now);
                }
            }

            if !removals.is_empty() {
                let mut indices: Vec<usize> = removals
                    .iter()
                    .filter_map(|sources| {
                        effects
                            .active
                            .iter()
                            .position(|status| status.mod_sources == *sources)
                    })
                    .collect();
                indices.sort_unstable();
                indices.dedup();
                for index in indices.iter().rev() {
                    effects.active.remove(*index);
                }
                if effects.active.is_empty() {
                    drop(effects);
                    world.entity_mut(entity).remove::<StatusEffects>();
                }
            }
        }

        for (_, status_id, stacks, action_id) in periodic_due {
            periodic_events.push(StatusPeriodicEvent {
                entity,
                status: status_id,
                action_id,
                stacks,
            });
        }

        for sources in removals {
            clear_status_modifiers(world, entity, &sources);
        }
    }

    if !periodic_events.is_empty() {
        if let Some(mut writer) = world.get_resource_mut::<Events<StatusPeriodicEvent>>() {
            for event in periodic_events {
                writer.send(event);
            }
        }
    }
}

fn ensure_components(world: &mut World, entity: Entity) {
    let mut entity_mut = world.entity_mut(entity);
    if !entity_mut.contains::<StatusEffects>() {
        entity_mut.insert(StatusEffects::default());
    }
    if !entity_mut.contains::<StatModifiers>() {
        entity_mut.insert(StatModifiers::default());
    }
    if !entity_mut.contains::<StatsDirty>() {
        entity_mut.insert(StatsDirty(true));
    }
}

fn sync_status_modifiers(
    world: &mut World,
    entity: Entity,
    status_index: usize,
    spec: &StatusSpec,
    old_sources: SmallVec<[u64; 4]>,
) {
    let (effect_id, source, stacks, expires_at) = {
        let effects = world
            .get::<StatusEffects>(entity)
            .expect("status effects present");
        let status = &effects.active[status_index];
        (
            status.effect_id.clone(),
            status.source,
            status.stacks,
            status.expires_at,
        )
    };

    let mut new_sources = SmallVec::<[u64; 4]>::with_capacity(spec.stat_mods.len());
    let mut new_mods: SmallVec<[StatMod; 4]> = SmallVec::new();

    for (idx, template) in spec.stat_mods.iter().enumerate() {
        let mod_source = derive_mod_source(&effect_id, source, idx);
        new_sources.push(mod_source);
        new_mods.push(StatMod {
            source: mod_source,
            stat: template.stat.clone(),
            mode: template.mode,
            value: stacked_value(template, stacks),
            apply_order: template.apply_order,
            expires_at: Some(expires_at),
        });
    }

    let mut dirty_marked = false;
    if let Some(mut modifiers) = world.get_mut::<StatModifiers>(entity) {
        for source in old_sources {
            if !new_sources.iter().any(|candidate| *candidate == source) {
                if modifiers.remove_source(source) {
                    dirty_marked = true;
                }
            }
        }

        for modifier in new_mods.iter().cloned() {
            if modifiers.upsert(modifier) {
                dirty_marked = true;
            }
        }
    }

    if dirty_marked {
        if let Some(mut dirty) = world.get_mut::<StatsDirty>(entity) {
            dirty.mark();
        }
    }

    if let Some(mut effects) = world.get_mut::<StatusEffects>(entity) {
        if let Some(status) = effects.active.get_mut(status_index) {
            status.mod_sources = new_sources;
        }
    }
}

fn clear_status_modifiers(world: &mut World, entity: Entity, sources: &[u64]) {
    if sources.is_empty() {
        return;
    }

    let mut dirty_marked = false;
    if let Some(mut modifiers) = world.get_mut::<StatModifiers>(entity) {
        for source in sources {
            if modifiers.remove_source(*source) {
                dirty_marked = true;
            }
        }
    }

    if dirty_marked {
        if let Some(mut dirty) = world.get_mut::<StatsDirty>(entity) {
            dirty.mark();
        }
    }
}

fn derive_mod_source(effect: &StatusId, source: u64, template_index: usize) -> u64 {
    let mut hasher = Hasher::new();
    hasher.update(effect.0.as_bytes());
    hasher.update(&source.to_le_bytes());
    hasher.update(&(template_index as u64).to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

fn stacked_value(template: &StatModTemplate, stacks: u8) -> SimNum {
    if stacks <= 1 {
        return template.value;
    }

    match template.mode {
        ModMode::AddFlat | ModMode::AddPercent => template.value * SimNum::from_num(stacks as i32),
        ModMode::Multiply => {
            let mut result = SimNum::from_num(1);
            for _ in 0..stacks {
                result *= template.value;
            }
            result
        }
    }
}

fn expiry_tick(now: SimTick, duration_ticks: u32) -> SimTick {
    let duration = duration_ticks.max(1) as u64;
    SimTick(now.0.saturating_add(duration))
}

fn periodic_schedule(now: SimTick, periodic: Option<&Periodic>) -> Option<SimTick> {
    periodic.as_ref().and_then(|period| {
        if period.period_ticks == 0 {
            None
        } else {
            Some(SimTick(now.0.saturating_add(period.period_ticks as u64)))
        }
    })
}

fn advance_periodic_schedule(status: &mut ActiveStatus, spec: &StatusSpec, now: SimTick) {
    let Some(periodic) = spec.periodic.as_ref() else {
        return;
    };
    if periodic.period_ticks == 0 {
        return;
    }

    match status.next_periodic_at {
        Some(next) if now.0 >= next.0 => {
            status.next_periodic_at =
                Some(SimTick(next.0.saturating_add(periodic.period_ticks as u64)));
        }
        None => {
            status.next_periodic_at =
                Some(SimTick(now.0.saturating_add(periodic.period_ticks as u64)));
        }
        _ => {}
    }
}

fn passes_guards(
    entity: Entity,
    world: &World,
    spec: &StatusSpec,
    registry: &StatusGuardRegistry,
) -> bool {
    for guard in &spec.guards {
        let Some(guard_fn) = registry.get(&guard.id) else {
            return false;
        };
        let mut passes = guard_fn(entity, world, guard.argument.as_deref());
        if guard.negate {
            passes = !passes;
        }
        if !passes {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontide_core::SimNum;
    use smallvec::smallvec;

    #[test]
    fn status_spec_definition_parses_and_registers() {
        let input = r#"
            (
                id: "slow_30",
                tags: [" slow ", "root"],
                duration_ticks: 0,
                stat_mods: [
                    (stat: " move_speed ", mode: Multiply, value: 0.70, apply_order: 200),
                ],
            )
        "#;

        let definition = StatusSpecDefinition::from_ron_str(input).expect("parsed");
        let mut registry = StatusSpecRegistry::default();
        registry
            .register_definition(definition)
            .expect("registered");

        let spec = registry
            .spec(&StatusId("slow_30".into()))
            .expect("spec present");
        assert_eq!(spec.duration_ticks, 1);
        assert_eq!(spec.tags.len(), 2);
        assert_eq!(spec.tags[0], "slow");
        assert_eq!(spec.stat_mods.len(), 1);
        assert_eq!(spec.stat_mods[0].stat, "move_speed");
        assert!(spec.periodic.is_none());
    }

    #[test]
    fn status_spec_registers_from_list_and_rejects_duplicates() {
        let input = r#"
            [
                (id: "haste", duration_ticks: 30),
                (id: "shield", duration_ticks: 45),
            ]
        "#;

        let mut registry = StatusSpecRegistry::default();
        registry.register_ron(input).expect("batch registered");

        assert!(registry.spec(&StatusId("haste".into())).is_some());
        assert!(registry.spec(&StatusId("shield".into())).is_some());

        let dup = r#"(id: "haste")"#;
        let err = registry.register_ron(dup).expect_err("duplicate rejected");
        assert!(
            err.to_string().contains("duplicate status spec"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn guard_call_parse_roundtrip() {
        let call = GuardCall::parse("!has_status:stunned").expect("parsed");
        assert_eq!(call.id.0, "has_status");
        assert_eq!(call.argument.as_deref(), Some("stunned"));
        assert!(call.negate);

        let ron = ron::ser::to_string(&call).expect("serialise");
        let roundtrip: GuardCall = ron::from_str(&ron).expect("roundtrip");
        assert_eq!(roundtrip.id.0, "has_status");
        assert_eq!(roundtrip.argument.as_deref(), Some("stunned"));
        assert!(roundtrip.negate);
    }

    #[test]
    fn apply_status_adds_modifiers() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StatusSpecRegistry::default());
        world.insert_resource(StatusGuardRegistry::default());

        world
            .resource_mut::<StatusSpecRegistry>()
            .insert(StatusSpec {
                id: StatusId("slow".into()),
                tags: smallvec!["slow".to_owned()],
                duration_ticks: 60,
                stacking: Stacking::Refresh,
                periodic: None,
                stat_mods: smallvec![StatModTemplate {
                    stat: "move_speed".into(),
                    mode: ModMode::Multiply,
                    value: SimNum::from_num(0.5),
                    apply_order: 200,
                }],
                guards: SmallVec::new(),
            });

        let entity = world
            .spawn((
                StatusEffects::default(),
                StatModifiers::default(),
                StatsDirty(true),
            ))
            .id();

        assert_eq!(
            apply_status(&mut world, entity, &StatusId("slow".into()), 42),
            ApplyStatusResult::Applied
        );

        let modifiers = world
            .get::<StatModifiers>(entity)
            .expect("modifiers present");
        assert_eq!(modifiers.stacks.len(), 1);
        assert_eq!(modifiers.stacks[0].value, SimNum::from_num(0.5));
    }

    #[test]
    fn dispel_removes_modifiers() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StatusSpecRegistry::default());
        world.insert_resource(StatusGuardRegistry::default());

        world
            .resource_mut::<StatusSpecRegistry>()
            .insert(StatusSpec {
                id: StatusId("slow".into()),
                tags: smallvec!["slow".to_owned()],
                duration_ticks: 60,
                stacking: Stacking::Refresh,
                periodic: None,
                stat_mods: smallvec![StatModTemplate {
                    stat: "move_speed".into(),
                    mode: ModMode::Multiply,
                    value: SimNum::from_num(0.5),
                    apply_order: 200,
                }],
                guards: SmallVec::new(),
            });

        let entity = world
            .spawn((
                StatusEffects::default(),
                StatModifiers::default(),
                StatsDirty(true),
            ))
            .id();

        apply_status(&mut world, entity, &StatusId("slow".into()), 7);
        assert_eq!(dispel_by_tag(&mut world, entity, "slow", 1), 1);

        let modifiers = world
            .get::<StatModifiers>(entity)
            .expect("modifiers present");
        assert!(modifiers.stacks.is_empty());
    }

    #[test]
    fn stack_add_recomputes_modifier_value() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StatusSpecRegistry::default());
        world.insert_resource(StatusGuardRegistry::default());

        world
            .resource_mut::<StatusSpecRegistry>()
            .insert(StatusSpec {
                id: StatusId("frenzy".into()),
                tags: smallvec!["buff".to_owned()],
                duration_ticks: 120,
                stacking: Stacking::StackAdd,
                periodic: None,
                stat_mods: smallvec![StatModTemplate {
                    stat: "attack_speed".into(),
                    mode: ModMode::AddFlat,
                    value: SimNum::from_num(0.1),
                    apply_order: 100,
                }],
                guards: SmallVec::new(),
            });

        let entity = world
            .spawn((
                StatusEffects::default(),
                StatModifiers::default(),
                StatsDirty(false),
            ))
            .id();

        assert_eq!(
            apply_status(&mut world, entity, &StatusId("frenzy".into()), 1),
            ApplyStatusResult::Applied
        );
        assert!(matches!(
            apply_status(&mut world, entity, &StatusId("frenzy".into()), 1),
            ApplyStatusResult::Stacked(2)
        ));

        let modifiers = world
            .get::<StatModifiers>(entity)
            .expect("modifiers present");
        assert_eq!(modifiers.stacks.len(), 1);
        let stacked = modifiers.stacks[0].value.to_num::<f32>();
        assert!(
            (stacked - 0.2).abs() < 0.0001,
            "expected stacked value near 0.2, got {stacked}"
        );

        let dirty = world.get::<StatsDirty>(entity).expect("dirty flag");
        assert!(dirty.0, "stats should be marked dirty after stacking");
    }

    #[test]
    fn periodic_event_fires_and_reschedules() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StatusSpecRegistry::default());
        world.insert_resource(StatusGuardRegistry::default());
        world.insert_resource(Events::<StatusPeriodicEvent>::default());

        world
            .resource_mut::<StatusSpecRegistry>()
            .insert(StatusSpec {
                id: StatusId("burn".into()),
                tags: smallvec!["dot".to_owned()],
                duration_ticks: 30,
                stacking: Stacking::Refresh,
                periodic: Some(Periodic {
                    period_ticks: 5,
                    action_id: Some("burn_tick".to_owned()),
                }),
                stat_mods: SmallVec::new(),
                guards: SmallVec::new(),
            });

        let entity = world
            .spawn((
                StatusEffects::default(),
                StatModifiers::default(),
                StatsDirty(false),
            ))
            .id();

        assert_eq!(
            apply_status(&mut world, entity, &StatusId("burn".into()), 99),
            ApplyStatusResult::Applied
        );

        world.insert_resource(SimTick(5));
        tick_status_effects(&mut world);

        {
            let mut events = world.resource_mut::<Events<StatusPeriodicEvent>>();
            let collected: Vec<_> = events.drain().collect();
            assert_eq!(collected.len(), 1);
            assert_eq!(collected[0].entity, entity);
            assert_eq!(collected[0].status.0, "burn");
            assert_eq!(collected[0].action_id.as_deref(), Some("burn_tick"));
            assert_eq!(collected[0].stacks, 1);
        }

        let effects = world
            .get::<StatusEffects>(entity)
            .expect("status effects present");
        let next = effects.active[0]
            .next_periodic_at
            .expect("next periodic scheduled");
        assert_eq!(next, SimTick(10));
    }
}

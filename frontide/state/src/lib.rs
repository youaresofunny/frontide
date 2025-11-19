//! Deterministic lifecycle finite state machine scaffolding for FRONTIDE units.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use bevy_app::prelude::*;
use bevy_ecs::event::{EventReader, Events};
use bevy_ecs::prelude::*;
use bevy_ecs::system::Commands;
use frontide_core::{FixedCoreSet, FixedSimSchedule, SimIdComponent, SimTick};
use frontide_status::has_status as world_has_status;
use ron::de as ron_de;
use serde::{Deserialize, Serialize};
use serde_yaml;
use smallvec::SmallVec;

/// Identifier for a registered state graph.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StateGraphId(pub String);

impl From<&str> for StateGraphId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Identifier for a state within a graph.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StateId(pub String);

impl From<&str> for StateId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Identifier for a guard predicate referenced by transitions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GuardId(pub String);

impl From<&str> for GuardId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Parsed guard invocation with optional argument and negation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuardCall {
    /// Identifier of the guard function.
    pub id: GuardId,
    /// Optional parameter passed to the guard.
    pub argument: Option<String>,
    /// Indicates the guard result should be negated.
    pub negate: bool,
}

impl GuardCall {
    /// Parse a guard call from its textual representation (`[!]id[:argument]`).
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
                let arg_trimmed = arg.trim();
                if arg_trimmed.is_empty() {
                    Err(GuardParseError::new("guard argument must not be empty"))
                } else {
                    Ok(arg_trimmed.to_owned())
                }
            })
            .transpose()?;

        Ok(Self {
            id: GuardId(id_part.to_owned()),
            argument,
            negate,
        })
    }

    fn to_string_repr(&self) -> String {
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
        serializer.serialize_str(&self.to_string_repr())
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

/// Component tracking the current FSM state for an entity.
#[derive(Component, Debug, Clone, Serialize, Deserialize)]
pub struct SimStateMachine {
    /// Graph archetype identifier.
    pub graph_id: StateGraphId,
    /// Currently active state.
    pub current: StateId,
    /// Simulation tick when the entity entered the current state.
    pub entered_at: SimTick,
}

impl SimStateMachine {
    /// Creates a new state machine instance beginning in the provided state.
    pub fn new(graph_id: StateGraphId, initial: StateId, at: SimTick) -> Self {
        Self {
            graph_id,
            current: initial,
            entered_at: at,
        }
    }
}

/// Representation of a deterministic state transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateTransition {
    /// Source state.
    pub from: StateId,
    /// Destination state.
    pub to: StateId,
    /// Guard invocation (identifier + optional argument).
    pub guard: GuardCall,
}

/// Authoring representation of a state graph loaded from data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateGraphDefinition {
    /// Graph identifier (kebab-case recommended).
    pub id: String,
    /// List of states; order establishes deterministic iteration order.
    pub states: Vec<String>,
    /// Ordered list of transitions with guard predicates.
    #[serde(default)]
    pub transitions: Vec<StateTransitionDefinition>,
}

impl StateGraphDefinition {
    /// Parse a definition from a RON string.
    pub fn from_ron_str(input: &str) -> Result<Self> {
        ron_de::from_str(input).context("parsing state graph definition (ron)")
    }

    /// Parse a definition from a YAML string.
    pub fn from_yaml_str(input: &str) -> Result<Self> {
        serde_yaml::from_str(input).context("parsing state graph definition (yaml)")
    }
}

/// Authoring representation of an individual transition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateTransitionDefinition {
    /// Source state identifier.
    pub from: String,
    /// Destination state identifier.
    pub to: String,
    /// Guard predicate string (`[!]id[:argument]`).
    pub guard: GuardCall,
}

/// In-memory structure describing a lifecycle state machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateGraph {
    /// Graph identifier.
    pub id: StateGraphId,
    /// Available states in deterministic order.
    pub states: SmallVec<[StateId; 8]>,
    /// Ordered transitions evaluated each tick.
    pub transitions: SmallVec<[StateTransition; 16]>,
}

impl StateGraph {
    /// Returns the graph identifier.
    pub fn id(&self) -> &StateGraphId {
        &self.id
    }

    /// Build a runtime graph from a definition instance.
    pub fn from_definition(definition: StateGraphDefinition) -> Result<Self> {
        ensure!(
            !definition.id.trim().is_empty(),
            "state graph id must not be empty"
        );
        ensure!(
            !definition.states.is_empty(),
            "state graph '{}' must declare at least one state",
            definition.id
        );

        let mut states_vec = Vec::with_capacity(definition.states.len());
        let mut seen_states = BTreeMap::new();

        for (index, state_name) in definition.states.into_iter().enumerate() {
            let trimmed = state_name.trim();
            ensure!(
                !trimmed.is_empty(),
                "state graph '{}' has an empty state name at index {}",
                definition.id,
                index
            );
            let state_id = StateId(trimmed.to_owned());
            ensure!(
                seen_states.insert(state_id.clone(), index).is_none(),
                "state graph '{}' has duplicate state name '{}'",
                definition.id,
                trimmed
            );
            states_vec.push(state_id);
        }

        let mut transitions: Vec<(usize, StateTransition)> =
            Vec::with_capacity(definition.transitions.len());

        for (index, transition) in definition.transitions.into_iter().enumerate() {
            let from_id = StateId(transition.from.trim().to_owned());
            let to_id = StateId(transition.to.trim().to_owned());

            ensure!(
                seen_states.contains_key(&from_id),
                "state graph '{}' transition {} references unknown `from` state '{}'",
                definition.id,
                index,
                from_id.0
            );
            ensure!(
                seen_states.contains_key(&to_id),
                "state graph '{}' transition {} references unknown `to` state '{}'",
                definition.id,
                index,
                to_id.0
            );

            transitions.push((
                index,
                StateTransition {
                    from: from_id,
                    to: to_id,
                    guard: transition.guard,
                },
            ));
        }

        transitions.sort_by(|a, b| a.1.from.cmp(&b.1.from).then_with(|| a.0.cmp(&b.0)));

        let transitions_vec = transitions
            .into_iter()
            .map(|(_, transition)| transition)
            .collect::<Vec<_>>();

        Ok(Self {
            id: StateGraphId(definition.id),
            states: SmallVec::from_vec(states_vec),
            transitions: SmallVec::from_vec(transitions_vec),
        })
    }

    /// Iterate over transitions originating from `state` in deterministic order.
    pub fn transitions_from<'a>(
        &'a self,
        state: &'a StateId,
    ) -> impl Iterator<Item = &'a StateTransition> + 'a {
        self.transitions
            .iter()
            .filter(move |transition| &transition.from == state)
    }

    /// Returns true if the graph contains the provided state identifier.
    pub fn contains_state(&self, state: &StateId) -> bool {
        self.states.iter().any(|entry| entry == state)
    }
}

/// Registry of state graphs available to the simulation.
#[derive(Resource, Default)]
pub struct StateGraphRegistry {
    graphs: BTreeMap<StateGraphId, Arc<StateGraph>>,
}

impl StateGraphRegistry {
    /// Register or replace a state graph definition.
    pub fn insert(&mut self, graph: StateGraph) {
        self.graphs.insert(graph.id.clone(), Arc::new(graph));
    }

    /// Fetch a state graph by identifier.
    pub fn get(&self, id: &StateGraphId) -> Option<Arc<StateGraph>> {
        self.graphs.get(id).cloned()
    }

    /// Parse a definition and register it within the registry.
    pub fn register_definition(&mut self, definition: StateGraphDefinition) -> Result<()> {
        let graph = StateGraph::from_definition(definition)?;
        self.insert(graph);
        Ok(())
    }

    /// Register a graph from a RON string.
    pub fn register_ron(&mut self, input: &str) -> Result<()> {
        let definition = StateGraphDefinition::from_ron_str(input)?;
        self.register_definition(definition)
    }

    /// Register a graph from a YAML string.
    pub fn register_yaml(&mut self, input: &str) -> Result<()> {
        let definition = StateGraphDefinition::from_yaml_str(input)?;
        self.register_definition(definition)
    }
}

/// Guard evaluation context used by transition predicates.
pub trait StateGuardCtx {
    /// Returns true if the entity currently has a queued order.
    fn has_order(&self) -> bool;
    /// Returns true if the current target is within attack range.
    fn target_in_range(&self) -> bool;
    /// Returns true if the entity has been flagged as dead.
    fn is_dead(&self) -> bool;
    /// Returns true if the entity has the specified status tag.
    fn has_status(&self, tag: &str) -> bool;
    /// Returns the number of ticks spent in the current state.
    fn elapsed_in_state(&self) -> u32;
}

/// Lightweight view over world state supplied to guard predicates.
pub struct GuardContext<'w> {
    entity: Entity,
    world: &'w World,
    machine: &'w SimStateMachine,
    signals: Option<&'w LifecycleSignals>,
    tick: SimTick,
}

impl<'w> GuardContext<'w> {
    fn new(entity: Entity, world: &'w World, machine: &'w SimStateMachine, tick: SimTick) -> Self {
        let signals = world.get::<LifecycleSignals>(entity);
        Self {
            entity,
            world,
            machine,
            signals,
            tick,
        }
    }

    /// Entity currently being evaluated.
    pub fn entity(&self) -> Entity {
        self.entity
    }

    /// Access to the underlying state machine component.
    pub fn machine(&self) -> &'w SimStateMachine {
        self.machine
    }

    /// World reference for advanced guard logic.
    pub fn world(&self) -> &'w World {
        self.world
    }
}

impl StateGuardCtx for GuardContext<'_> {
    fn has_order(&self) -> bool {
        self.signals
            .map(LifecycleSignals::has_order)
            .unwrap_or(false)
    }

    fn target_in_range(&self) -> bool {
        self.signals
            .map(LifecycleSignals::target_in_range)
            .unwrap_or(false)
    }

    fn is_dead(&self) -> bool {
        self.signals.map(LifecycleSignals::is_dead).unwrap_or(false)
    }

    fn has_status(&self, tag: &str) -> bool {
        world_has_status(self.world, self.entity, tag)
    }

    fn elapsed_in_state(&self) -> u32 {
        self.tick.0.saturating_sub(self.machine.entered_at.0) as u32
    }
}

/// Optional callbacks invoked as entities move through the lifecycle.
pub trait StateCallbacks {
    /// Invoked when an entity enters a state.
    fn on_enter(&mut self, _commands: &mut Commands, _entity: Entity, _state: &StateId) {}
    /// Invoked each tick while an entity remains in a state.
    fn on_tick(&mut self, _commands: &mut Commands, _entity: Entity, _state: &StateId) {}
    /// Invoked when an entity exits a state.
    fn on_exit(&mut self, _commands: &mut Commands, _entity: Entity, _state: &StateId) {}
}

/// Function signature for guard predicates evaluated during transitions.
pub type StateGuardFn = fn(&GuardContext, Option<&str>) -> bool;

/// Registry mapping guard identifiers to deterministic predicate functions.
#[derive(Resource, Default)]
pub struct StateGuardRegistry {
    guards: BTreeMap<GuardId, StateGuardFn>,
}

impl StateGuardRegistry {
    /// Register a guard function. Returns `false` if it replaced an existing guard.
    pub fn register(&mut self, id: GuardId, guard: StateGuardFn) -> bool {
        self.guards.insert(id, guard).is_none()
    }

    /// Resolve a guard function by identifier.
    pub fn get(&self, id: &GuardId) -> Option<&StateGuardFn> {
        self.guards.get(id)
    }
}

type CallbackList = SmallVec<[Box<dyn StateCallbacks + Send + Sync>; 2]>;

/// Registry storing lifecycle callbacks per state graph.
#[derive(Resource, Default)]
pub struct StateCallbackRegistry {
    callbacks: BTreeMap<StateGraphId, CallbackList>,
}

impl StateCallbackRegistry {
    /// Register callbacks for a given graph identifier.
    pub fn register<C>(&mut self, id: StateGraphId, callbacks: C)
    where
        C: StateCallbacks + Send + Sync + 'static,
    {
        self.callbacks
            .entry(id)
            .or_default()
            .push(Box::new(callbacks));
    }

    /// Invoke the provided closure for every callback attached to `id`.
    pub fn dispatch_mut<F>(&mut self, id: &StateGraphId, mut f: F)
    where
        F: FnMut(&mut dyn StateCallbacks),
    {
        if let Some(list) = self.callbacks.get_mut(id) {
            for entry in list.iter_mut() {
                f(entry.as_mut());
            }
        }
    }

    /// Returns true when callbacks are already registered for `id`.
    pub fn has_callbacks(&self, id: &StateGraphId) -> bool {
        self.callbacks.contains_key(id)
    }
}

/// Signals component exposing precomputed flags for state guard evaluation.
#[derive(Component, Default, Debug, Clone, Copy)]
pub struct LifecycleSignals {
    has_order: bool,
    target_in_range: bool,
    is_dead: bool,
}

impl LifecycleSignals {
    /// Update the "has order" flag.
    pub fn set_has_order(&mut self, value: bool) {
        self.has_order = value;
    }

    /// Update the "target in range" flag.
    pub fn set_target_in_range(&mut self, value: bool) {
        self.target_in_range = value;
    }

    /// Update the "is dead" flag.
    pub fn set_is_dead(&mut self, value: bool) {
        self.is_dead = value;
    }

    /// Returns true when the entity has an order queued.
    pub fn has_order(&self) -> bool {
        self.has_order
    }

    /// Returns true when the tracked target is within range.
    pub fn target_in_range(&self) -> bool {
        self.target_in_range
    }

    /// Returns true when the entity is flagged as dead.
    pub fn is_dead(&self) -> bool {
        self.is_dead
    }
}

/// Event emitted when a state machine transitions between states.
#[derive(Event, Debug, Clone)]
pub struct StateTransitionEvent {
    /// Entity whose state changed.
    pub entity: Entity,
    /// Graph that owns the transition.
    pub graph: StateGraphId,
    /// Previous state before the transition.
    pub from: StateId,
    /// Newly active state.
    pub to: StateId,
}

/// Empty plugin for now—used to signal upcoming lifecycle integration.
#[derive(Default)]
pub struct StatePlugin;

impl Plugin for StatePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StateGraphRegistry>()
            .init_resource::<StateGuardRegistry>()
            .init_resource::<StateCallbackRegistry>()
            .add_event::<StateTransitionEvent>()
            .add_systems(
                FixedSimSchedule,
                (
                    apply_state_transitions,
                    dispatch_state_callbacks,
                    tick_state_callbacks,
                )
                    .chain()
                    .in_set(FixedCoreSet::StateMachine),
            );

        register_builtin_guards(app.world_mut());
    }
}

fn apply_state_transitions(world: &mut World) {
    let tick = match world.get_resource::<SimTick>() {
        Some(tick) => *tick,
        None => return,
    };

    let mut ordered_entities: Vec<(u64, bool, u32, Entity)> = {
        let mut id_query =
            world.query_filtered::<(Entity, Option<&SimIdComponent>), With<SimStateMachine>>();
        id_query
            .iter(world)
            .map(|(entity, sim_id)| {
                let (key, fallback) = match sim_id {
                    Some(sim_id) => (sim_id.0 .0, false),
                    None => (entity.index() as u64, true),
                };
                (key, fallback, entity.index(), entity)
            })
            .collect()
    };
    ordered_entities.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let Some(graphs) = world.get_resource::<StateGraphRegistry>() else {
        return;
    };
    let Some(guards) = world.get_resource::<StateGuardRegistry>() else {
        return;
    };

    let mut pending: Vec<StateTransitionEvent> = Vec::new();

    for (_, _, _, entity) in ordered_entities {
        let Some(machine) = world.get::<SimStateMachine>(entity) else {
            continue;
        };

        let Some(graph) = graphs.get(&machine.graph_id) else {
            continue;
        };

        let context = GuardContext::new(entity, world, machine, tick);

        for transition in graph.transitions_from(&machine.current) {
            let Some(guard_fn) = guards.get(&transition.guard.id) else {
                continue;
            };

            let mut passes = guard_fn(&context, transition.guard.argument.as_deref());
            if transition.guard.negate {
                passes = !passes;
            }

            if passes && transition.to != machine.current {
                pending.push(StateTransitionEvent {
                    entity,
                    graph: machine.graph_id.clone(),
                    from: machine.current.clone(),
                    to: transition.to.clone(),
                });
                break;
            }
        }
    }

    if pending.is_empty() {
        return;
    }

    for event in pending.iter() {
        if let Some(mut machine) = world.get_mut::<SimStateMachine>(event.entity) {
            machine.current = event.to.clone();
            machine.entered_at = tick;
        }
    }

    if let Some(mut writer) = world.get_resource_mut::<Events<StateTransitionEvent>>() {
        for event in pending {
            writer.send(event);
        }
    }
}

fn register_builtin_guards(world: &mut World) {
    if let Some(mut registry) = world.get_resource_mut::<StateGuardRegistry>() {
        registry.register(GuardId::from("has_order"), guard_has_order);
        registry.register(GuardId::from("target_in_range"), guard_target_in_range);
        registry.register(GuardId::from("is_dead"), guard_is_dead);
        registry.register(
            GuardId::from("elapsed_ticks_at_least"),
            guard_elapsed_ticks_at_least,
        );
        registry.register(GuardId::from("has_status"), guard_has_status);
    }
}

fn guard_has_order(ctx: &GuardContext, _argument: Option<&str>) -> bool {
    ctx.has_order()
}

fn guard_target_in_range(ctx: &GuardContext, _argument: Option<&str>) -> bool {
    ctx.target_in_range()
}

fn guard_is_dead(ctx: &GuardContext, _argument: Option<&str>) -> bool {
    ctx.is_dead()
}

fn guard_elapsed_ticks_at_least(ctx: &GuardContext, argument: Option<&str>) -> bool {
    let Some(arg) = argument else {
        return false;
    };

    let Ok(threshold) = arg.parse::<u32>() else {
        return false;
    };

    ctx.elapsed_in_state() >= threshold
}

fn guard_has_status(ctx: &GuardContext, argument: Option<&str>) -> bool {
    let Some(tag) = argument else {
        return false;
    };
    ctx.has_status(tag)
}

fn dispatch_state_callbacks(
    mut commands: Commands,
    mut transitions: EventReader<StateTransitionEvent>,
    mut registry: ResMut<StateCallbackRegistry>,
) {
    for event in transitions.read() {
        registry.dispatch_mut(&event.graph, |callback| {
            callback.on_exit(&mut commands, event.entity, &event.from);
            callback.on_enter(&mut commands, event.entity, &event.to);
        });
    }
}

fn tick_state_callbacks(
    mut commands: Commands,
    mut registry: ResMut<StateCallbackRegistry>,
    query: Query<(Entity, &SimStateMachine, Option<&SimIdComponent>)>,
) {
    let mut ordered: Vec<(u64, bool, u32, Entity, StateGraphId, StateId)> = query
        .iter()
        .map(|(entity, machine, sim_id)| {
            let (key, fallback) = match sim_id {
                Some(sim) => (sim.0 .0, false),
                None => (entity.index() as u64, true),
            };
            (
                key,
                fallback,
                entity.index(),
                entity,
                machine.graph_id.clone(),
                machine.current.clone(),
            )
        })
        .collect();

    ordered.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    for (_, _, _, entity, graph_id, state_id) in ordered {
        registry.dispatch_mut(&graph_id, |callback| {
            callback.on_tick(&mut commands, entity, &state_id);
        });
    }
}

/// Forcefully set the active state on an entity's state machine, emitting a transition event.
pub fn force_state(world: &mut World, entity: Entity, to: StateId) -> Result<bool> {
    let (graph_id, previous_state) = world
        .get::<SimStateMachine>(entity)
        .map(|machine| (machine.graph_id.clone(), machine.current.clone()))
        .context("entity is missing SimStateMachine")?;

    if previous_state == to {
        return Ok(false);
    }

    if let Some(graphs) = world.get_resource::<StateGraphRegistry>() {
        if let Some(graph) = graphs.get(&graph_id) {
            ensure!(
                graph.contains_state(&to),
                "state '{}' not present in graph '{}'",
                to.0,
                graph_id.0
            );
        }
    }

    let tick = world.get_resource::<SimTick>().copied().unwrap_or_default();

    {
        let mut machine = world
            .get_mut::<SimStateMachine>(entity)
            .expect("state machine present");
        machine.current = to.clone();
        machine.entered_at = tick;
    }

    if let Some(mut writer) = world.get_resource_mut::<Events<StateTransitionEvent>>() {
        writer.send(StateTransitionEvent {
            entity,
            graph: graph_id.clone(),
            from: previous_state,
            to: to.clone(),
        });
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::event::Events;
    use bevy_ecs::system::RunSystemOnce;
    use frontide_status::{
        apply_status, ApplyStatusResult, Stacking, StatusGuardRegistry, StatusId, StatusSpec,
        StatusSpecRegistry,
    };
    use ron::ser::to_string;
    use smallvec::{smallvec, SmallVec};
    use std::sync::{Arc, Mutex};

    fn register_sample_graph(registry: &mut StateGraphRegistry) {
        let ron = r#"
            (
                id: "unit_basic",
                states: ["Idle", "Moving"],
                transitions: [
                    (from: "Idle", to: "Moving", guard: "has_order"),
                    (from: "Moving", to: "Idle", guard: "!has_order"),
                ],
            )
        "#;
        registry.register_ron(ron).expect("graph parsed");
    }

    #[test]
    fn guard_call_roundtrip() {
        let call = GuardCall::parse("!has_status:stunned").expect("parsed");
        assert_eq!(call.id.0, "has_status");
        assert_eq!(call.argument.as_deref(), Some("stunned"));
        assert!(call.negate);

        let ron = to_string(&call).expect("serialise");
        let roundtrip: GuardCall = ron_de::from_str(&ron).expect("roundtrip");
        assert_eq!(roundtrip.id.0, "has_status");
        assert_eq!(roundtrip.argument.as_deref(), Some("stunned"));
        assert!(roundtrip.negate);
    }

    #[test]
    fn graph_definition_registers() {
        let mut registry = StateGraphRegistry::default();
        register_sample_graph(&mut registry);

        let graph = registry
            .get(&StateGraphId("unit_basic".into()))
            .expect("graph present");

        let idle = StateId("Idle".into());
        let transitions: Vec<_> = graph.transitions_from(&idle).collect();
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].to.0, "Moving");
    }

    #[test]
    fn state_machine_applies_transition() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StateGraphRegistry::default());
        world.insert_resource(StateGuardRegistry::default());
        world.insert_resource(Events::<StateTransitionEvent>::default());

        register_builtin_guards(&mut world);

        world
            .resource_mut::<StateGraphRegistry>()
            .register_ron(
                r#"
                (
                    id: "unit_basic",
                    states: ["Idle", "Moving"],
                    transitions: [
                        (from: "Idle", to: "Moving", guard: "has_order"),
                    ],
                )
            "#,
            )
            .expect("graph registered");

        let entity = {
            let mut signals = LifecycleSignals::default();
            signals.set_has_order(true);

            let entity_mut = world.spawn((
                SimStateMachine::new(
                    StateGraphId("unit_basic".into()),
                    StateId("Idle".into()),
                    SimTick(0),
                ),
                signals,
            ));
            entity_mut.id()
        };

        apply_state_transitions(&mut world);

        let machine = world
            .get::<SimStateMachine>(entity)
            .expect("machine exists");
        assert_eq!(machine.current.0, "Moving");

        let mut events = world.resource_mut::<Events<StateTransitionEvent>>();
        let collected: Vec<_> = events.drain().collect();
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].from.0, "Idle");
        assert_eq!(collected[0].to.0, "Moving");
    }

    #[test]
    fn builtin_guards_use_signals_and_elapsed() {
        let mut world = World::new();
        world.insert_resource(SimTick(15));
        world.insert_resource(StatusSpecRegistry::default());
        world.insert_resource(StatusGuardRegistry::default());

        let mut signals = LifecycleSignals::default();
        signals.set_has_order(true);
        signals.set_target_in_range(false);
        signals.set_is_dead(true);

        let entity = world.spawn(signals).id();
        let machine = SimStateMachine::new(
            StateGraphId("test".into()),
            StateId("Idle".into()),
            SimTick(4),
        );

        let tick = *world.resource::<SimTick>();
        let ctx = GuardContext::new(entity, &world, &machine, tick);

        assert!(guard_has_order(&ctx, None));
        assert!(!guard_target_in_range(&ctx, None));
        assert!(guard_is_dead(&ctx, None));
        assert!(guard_elapsed_ticks_at_least(&ctx, Some("5")));
        assert!(!guard_elapsed_ticks_at_least(&ctx, Some("20")));

        {
            let mut registry = world.resource_mut::<StatusSpecRegistry>();
            registry.insert(StatusSpec {
                id: StatusId::from("stunned"),
                tags: smallvec!["stun".to_owned()],
                duration_ticks: 60,
                stacking: Stacking::Refresh,
                periodic: None,
                stat_mods: SmallVec::new(),
                guards: SmallVec::new(),
            });
        }

        let status_id = StatusId::from("stunned");
        let result = apply_status(&mut world, entity, &status_id, 0);
        assert!(matches!(
            result,
            ApplyStatusResult::Applied
                | ApplyStatusResult::Refreshed
                | ApplyStatusResult::Stacked(_)
        ));
        let ctx_after = GuardContext::new(entity, &world, &machine, tick);
        assert!(guard_has_status(&ctx_after, Some("stun")));
        assert!(!guard_has_status(&ctx_after, Some("root")));
    }

    #[test]
    fn state_machine_respects_sim_id_order() {
        use frontide_core::{SimId, SimIdComponent};

        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StateGraphRegistry::default());
        world.insert_resource(StateGuardRegistry::default());
        world.insert_resource(Events::<StateTransitionEvent>::default());

        register_builtin_guards(&mut world);

        world
            .resource_mut::<StateGraphRegistry>()
            .register_ron(
                r#"
                (
                    id: "unit_basic",
                    states: ["Idle", "Moving"],
                    transitions: [
                        (from: "Idle", to: "Moving", guard: "has_order"),
                    ],
                )
            "#,
            )
            .expect("graph registered");

        let graph_id = StateGraphId("unit_basic".into());

        let spawn_machine = |world: &mut World, sim_id: u64| {
            let mut signals = LifecycleSignals::default();
            signals.set_has_order(true);

            world
                .spawn((
                    SimStateMachine::new(graph_id.clone(), StateId("Idle".into()), SimTick(0)),
                    signals,
                    SimIdComponent(SimId(sim_id)),
                ))
                .id()
        };

        let slow = spawn_machine(&mut world, 10);
        let fast = spawn_machine(&mut world, 1);

        apply_state_transitions(&mut world);

        let mut events = world.resource_mut::<Events<StateTransitionEvent>>();
        let collected: Vec<_> = events.drain().collect();
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].entity, fast);
        assert_eq!(collected[1].entity, slow);
    }

    #[test]
    fn state_machine_applies_negated_guard() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StateGraphRegistry::default());
        world.insert_resource(StateGuardRegistry::default());
        world.insert_resource(Events::<StateTransitionEvent>::default());

        register_builtin_guards(&mut world);

        world
            .resource_mut::<StateGraphRegistry>()
            .register_ron(
                r#"
                (
                    id: "unit_basic",
                    states: ["Idle", "Moving"],
                    transitions: [
                        (from: "Idle", to: "Moving", guard: "!has_order"),
                    ],
                )
            "#,
            )
            .expect("graph registered");

        let mut signals = LifecycleSignals::default();
        signals.set_has_order(false);

        let entity = world
            .spawn((
                SimStateMachine::new(
                    StateGraphId("unit_basic".into()),
                    StateId("Idle".into()),
                    SimTick(0),
                ),
                signals,
            ))
            .id();

        apply_state_transitions(&mut world);

        let machine = world
            .get::<SimStateMachine>(entity)
            .expect("machine present");
        assert_eq!(machine.current.0, "Moving");
    }

    #[test]
    fn force_state_emits_transition() {
        use frontide_core::{SimId, SimIdComponent};

        let mut world = World::new();
        world.insert_resource(SimTick(5));
        world.insert_resource(StateGraphRegistry::default());
        world.insert_resource(StateGuardRegistry::default());
        world.insert_resource(StateCallbackRegistry::default());
        world.insert_resource(Events::<StateTransitionEvent>::default());

        register_builtin_guards(&mut world);

        world
            .resource_mut::<StateGraphRegistry>()
            .register_ron(
                r#"
                (
                    id: "unit_basic",
                    states: ["Idle", "Moving"],
                    transitions: [],
                )
            "#,
            )
            .expect("graph registered");

        let entity = world
            .spawn((
                SimStateMachine::new(
                    StateGraphId("unit_basic".into()),
                    StateId("Idle".into()),
                    SimTick(0),
                ),
                LifecycleSignals::default(),
                SimIdComponent(SimId(1)),
            ))
            .id();

        let changed =
            force_state(&mut world, entity, StateId::from("Moving")).expect("force state");
        assert!(changed);

        {
            let machine = world
                .get::<SimStateMachine>(entity)
                .expect("machine present");
            assert_eq!(machine.current.0, "Moving");
            assert_eq!(machine.entered_at, SimTick(5));
        }

        let mut events = world.resource_mut::<Events<StateTransitionEvent>>();
        let collected: Vec<_> = events.drain().collect();
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].from.0, "Idle");
        assert_eq!(collected[0].to.0, "Moving");

        let unchanged =
            force_state(&mut world, entity, StateId::from("Moving")).expect("force same state");
        assert!(!unchanged);
    }

    #[derive(Clone)]
    struct RecordingCallbacks {
        log: Arc<Mutex<Vec<String>>>,
        label: &'static str,
    }

    impl RecordingCallbacks {
        fn new(label: &'static str, log: Arc<Mutex<Vec<String>>>) -> Self {
            Self { log, label }
        }
    }

    impl StateCallbacks for RecordingCallbacks {
        fn on_enter(&mut self, _commands: &mut Commands, entity: Entity, state: &StateId) {
            self.log.lock().unwrap().push(format!(
                "{}:enter:{}:{}",
                self.label,
                entity.index(),
                state.0
            ));
        }

        fn on_tick(&mut self, _commands: &mut Commands, entity: Entity, state: &StateId) {
            self.log.lock().unwrap().push(format!(
                "{}:tick:{}:{}",
                self.label,
                entity.index(),
                state.0
            ));
        }

        fn on_exit(&mut self, _commands: &mut Commands, entity: Entity, state: &StateId) {
            self.log.lock().unwrap().push(format!(
                "{}:exit:{}:{}",
                self.label,
                entity.index(),
                state.0
            ));
        }
    }

    #[test]
    fn callbacks_fire_on_transitions() {
        let mut world = World::new();
        world.insert_resource(SimTick(0));
        world.insert_resource(StateGraphRegistry::default());
        world.insert_resource(StateGuardRegistry::default());
        world.insert_resource(StateCallbackRegistry::default());
        world.insert_resource(Events::<StateTransitionEvent>::default());

        register_builtin_guards(&mut world);

        world
            .resource_mut::<StateGraphRegistry>()
            .register_ron(
                r#"
                (
                    id: "unit_basic",
                    states: ["Idle", "Moving"],
                    transitions: [
                        (from: "Idle", to: "Moving", guard: "has_order"),
                    ],
                )
            "#,
            )
            .expect("graph registered");

        let log = Arc::new(Mutex::new(Vec::new()));
        world.resource_mut::<StateCallbackRegistry>().register(
            StateGraphId("unit_basic".into()),
            RecordingCallbacks::new("cb", log.clone()),
        );

        let entity = {
            let mut signals = LifecycleSignals::default();
            signals.set_has_order(true);

            world
                .spawn((
                    SimStateMachine::new(
                        StateGraphId("unit_basic".into()),
                        StateId("Idle".into()),
                        SimTick(0),
                    ),
                    signals,
                ))
                .id()
        };

        apply_state_transitions(&mut world);
        world.run_system_once(dispatch_state_callbacks);

        let entries = log.lock().unwrap().clone();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], format!("cb:exit:{}:Idle", entity.index()));
        assert_eq!(entries[1], format!("cb:enter:{}:Moving", entity.index()));
    }

    #[test]
    fn callbacks_tick_each_frame() {
        let mut world = World::new();
        world.insert_resource(StateCallbackRegistry::default());

        let log = Arc::new(Mutex::new(Vec::new()));
        world.resource_mut::<StateCallbackRegistry>().register(
            StateGraphId("unit_basic".into()),
            RecordingCallbacks::new("cb", log.clone()),
        );

        world.spawn((
            SimStateMachine::new(
                StateGraphId("unit_basic".into()),
                StateId("Moving".into()),
                SimTick(0),
            ),
            SimIdComponent(frontide_core::SimId(2)),
        ));
        world.spawn((
            SimStateMachine::new(
                StateGraphId("unit_basic".into()),
                StateId("Moving".into()),
                SimTick(1),
            ),
            SimIdComponent(frontide_core::SimId(1)),
        ));

        world.run_system_once(tick_state_callbacks);

        let entries = log.lock().unwrap().clone();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], "cb:tick:1:Moving");
        assert_eq!(entries[1], "cb:tick:0:Moving");
    }
}

use bevy_ecs::prelude::{
    Added, Changed, Entity, Or, Query, RemovedComponents, ResMut, Resource, World,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::buffer::CommandValidationError;
use crate::{
    CommandActionId, CommandOrderKey, CommandPayload, OrderHandler, OrderRegistry,
    OrderRegistryError, PlayerId, StampedCommand,
};

/// Action identifiers reserved for the default order set.
pub const ACTION_MOVE: CommandActionId = 0x0100;
pub const ACTION_STOP: CommandActionId = 0x0101;
pub const ACTION_HOLD: CommandActionId = 0x0102;
pub const ACTION_RALLY: CommandActionId = 0x0103;
pub const ACTION_BUILD: CommandActionId = 0x0104;
pub const ACTION_RESEARCH: CommandActionId = 0x0105;

/// Fixed-point agnostic grid coordinate used by the default orders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetPoint {
    pub x: i32,
    pub y: i32,
}

impl TargetPoint {
    pub fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    fn key(&self) -> i64 {
        ((self.x as i64) << 32).wrapping_add(self.y as i64)
    }
}

/// Minimal description of a build blueprint. This intentionally only contains
/// an identifier to keep the order payload deterministic and compact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildBlueprintId(pub u32);

/// Identifier for a research item (tech node) exposed by the standard order set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ResearchItemId(pub u64);

/// Stable identifier that callers can map to deterministic entity handles (for example a `SimId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ActorId(pub u64);

impl ActorId {
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<frontide_core::SimId> for ActorId {
    fn from(sim_id: frontide_core::SimId) -> Self {
        ActorId(sim_id.0)
    }
}

impl From<ActorId> for frontide_core::SimId {
    fn from(actor: ActorId) -> Self {
        frontide_core::SimId(actor.0)
    }
}

/// Built-in order payloads that cover common RTS interactions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StandardOrder {
    Move {
        unit: ActorId,
        destination: TargetPoint,
    },
    Stop {
        unit: ActorId,
    },
    HoldPosition {
        unit: ActorId,
    },
    Rally {
        structure: ActorId,
        destination: TargetPoint,
    },
    Build {
        actor: ActorId,
        blueprint: BuildBlueprintId,
    },
    Research {
        structure: ActorId,
        tech: ResearchItemId,
    },
}

impl StandardOrder {
    fn subject(&self) -> ActorId {
        match self {
            StandardOrder::Move { unit, .. }
            | StandardOrder::Stop { unit }
            | StandardOrder::HoldPosition { unit }
            | StandardOrder::Build { actor: unit, .. }
            | StandardOrder::Research {
                structure: unit, ..
            } => *unit,
            StandardOrder::Rally { structure, .. } => *structure,
        }
    }
}

impl CommandPayload for StandardOrder {
    fn action_id(&self) -> CommandActionId {
        match self {
            StandardOrder::Move { .. } => ACTION_MOVE,
            StandardOrder::Stop { .. } => ACTION_STOP,
            StandardOrder::HoldPosition { .. } => ACTION_HOLD,
            StandardOrder::Rally { .. } => ACTION_RALLY,
            StandardOrder::Build { .. } => ACTION_BUILD,
            StandardOrder::Research { .. } => ACTION_RESEARCH,
        }
    }

    fn order_key(&self) -> CommandOrderKey {
        let subject_key = actor_order_key(self.subject());
        match self {
            StandardOrder::Move { destination, .. } => {
                CommandOrderKey::new(0, subject_key, destination.key())
            }
            StandardOrder::Stop { .. } => CommandOrderKey::new(1, subject_key, 0),
            StandardOrder::HoldPosition { .. } => CommandOrderKey::new(2, subject_key, 0),
            StandardOrder::Rally { destination, .. } => {
                CommandOrderKey::new(3, subject_key, destination.key())
            }
            StandardOrder::Build { blueprint, .. } => {
                CommandOrderKey::new(4, subject_key, blueprint.0 as i64)
            }
            StandardOrder::Research { tech, .. } => {
                CommandOrderKey::new(5, subject_key, tech.0 as i64)
            }
        }
    }
}

fn actor_order_key(actor: ActorId) -> i64 {
    match i64::try_from(actor.as_u64()) {
        Ok(value) => value,
        Err(_) => i64::MAX,
    }
}

pub fn actor_id_for_entity(world: &World, entity: Entity) -> Option<ActorId> {
    if let Some(registry) = world.get_resource::<ActorRegistry>() {
        if let Some(actor) = registry.actor(entity) {
            return Some(actor);
        }
    }
    let entity_ref = world.get_entity(entity)?;
    entity_ref
        .get::<frontide_core::SimIdComponent>()
        .map(|comp| ActorId::from(comp.0))
}

pub fn resolve_actor(world: &World, actor: ActorId) -> Option<Entity> {
    if let Some(registry) = world.get_resource::<ActorRegistry>() {
        if let Some(entity) = registry.entity(actor) {
            return Some(entity);
        }
    }

    let target = frontide_core::SimId::from(actor);
    world.iter_entities().find_map(|entity_ref| {
        let sim_id = entity_ref.get::<frontide_core::SimIdComponent>()?;
        if sim_id.0 == target {
            Some(entity_ref.id())
        } else {
            None
        }
    })
}

#[derive(Resource, Default, Clone, Debug)]
pub struct ActorRegistry {
    forward: HashMap<ActorId, Entity>,
    reverse: HashMap<Entity, ActorId>,
}

impl ActorRegistry {
    pub fn entity(&self, actor: ActorId) -> Option<Entity> {
        self.forward.get(&actor).copied()
    }

    pub fn actor(&self, entity: Entity) -> Option<ActorId> {
        self.reverse.get(&entity).copied()
    }

    fn sync_entry(&mut self, actor: ActorId, entity: Entity) {
        if let Some(prev_actor) = self.reverse.get(&entity).copied() {
            if prev_actor != actor {
                self.forward.remove(&prev_actor);
            }
        }
        if let Some(prev_entity) = self.forward.get(&actor).copied() {
            if prev_entity != entity {
                self.reverse.remove(&prev_entity);
            }
        }

        self.forward.insert(actor, entity);
        self.reverse.insert(entity, actor);
    }

    pub fn clear(&mut self) {
        self.forward.clear();
        self.reverse.clear();
    }

    pub fn remove_entity(&mut self, entity: Entity) {
        if let Some(actor) = self.reverse.remove(&entity) {
            self.forward.remove(&actor);
        }
    }
}

pub fn update_actor_registry(
    mut registry: ResMut<ActorRegistry>,
    query: Query<
        (Entity, &frontide_core::SimIdComponent),
        Or<(
            Added<frontide_core::SimIdComponent>,
            Changed<frontide_core::SimIdComponent>,
        )>,
    >,
    mut removed: RemovedComponents<frontide_core::SimIdComponent>,
) {
    for (entity, sim_id) in &query {
        registry.sync_entry(ActorId::from(sim_id.0), entity);
    }

    for entity in removed.read() {
        registry.remove_entity(entity);
    }
}

pub fn register_standard_orders(
    registry: &mut OrderRegistry<StandardOrder>,
) -> Result<(), OrderRegistryError> {
    registry.register(ACTION_MOVE, StandardOrderHandler::default())?;
    registry.register(ACTION_STOP, StandardOrderHandler::default())?;
    registry.register(ACTION_HOLD, StandardOrderHandler::default())?;
    registry.register(ACTION_RALLY, StandardOrderHandler::default())?;
    registry.register(ACTION_BUILD, StandardOrderHandler::default())?;
    Ok(())
}

#[derive(Resource)]
pub struct StandardOrderRegistry {
    inner: OrderRegistry<StandardOrder>,
}

impl StandardOrderRegistry {
    pub fn new() -> Self {
        let mut inner = OrderRegistry::new();
        register_standard_orders(&mut inner).expect("standard orders register once");
        Self { inner }
    }

    pub fn get(&self) -> &OrderRegistry<StandardOrder> {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut OrderRegistry<StandardOrder> {
        &mut self.inner
    }
}

impl Default for StandardOrderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Resource that captures the orders applied by the default handler. This lets
/// gameplay plugins drain the inbox deterministically each tick.
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct StandardOrderInbox {
    events: Vec<StandardOrderEvent>,
}

impl StandardOrderInbox {
    pub fn push(&mut self, event: StandardOrderEvent) {
        self.events.push(event);
    }

    pub fn drain(&mut self) -> impl Iterator<Item = StandardOrderEvent> + '_ {
        self.events.drain(..)
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn drain_matching<F>(&mut self, mut predicate: F) -> Vec<StandardOrderEvent>
    where
        F: FnMut(&StandardOrderEvent) -> bool,
    {
        let mut matched = Vec::new();
        let mut retained = Vec::new();
        for event in self.events.drain(..) {
            if predicate(&event) {
                matched.push(event);
            } else {
                retained.push(event);
            }
        }
        self.events = retained;
        matched
    }
}

/// Event emitted whenever a standard order is applied.
#[derive(Clone, Debug, PartialEq)]
pub struct StandardOrderEvent {
    pub player: PlayerId,
    pub tick: u64,
    pub order: StandardOrder,
}

impl From<&StampedCommand<StandardOrder>> for StandardOrderEvent {
    fn from(command: &StampedCommand<StandardOrder>) -> Self {
        Self {
            player: command.player,
            tick: command.tick,
            order: command.payload.clone(),
        }
    }
}

/// Order handler that validates and records the built-in standard orders.
#[derive(Default)]
pub struct StandardOrderHandler;

impl OrderHandler<StandardOrder> for StandardOrderHandler {
    fn validate(
        &self,
        command: &StampedCommand<StandardOrder>,
    ) -> Result<(), CommandValidationError> {
        match &command.payload {
            StandardOrder::Move { destination, .. } | StandardOrder::Rally { destination, .. } => {
                if destination.x.abs() > 131_072 || destination.y.abs() > 131_072 {
                    return Err(CommandValidationError::new(
                        "destination exceeds safety bounds",
                    ));
                }
            }
            StandardOrder::Build { blueprint, .. } => {
                if blueprint.0 == 0 {
                    return Err(CommandValidationError::new("invalid blueprint id"));
                }
            }
            StandardOrder::Research { tech, .. } => {
                if tech.0 == 0 {
                    return Err(CommandValidationError::new("invalid tech id"));
                }
            }
            StandardOrder::Stop { .. } | StandardOrder::HoldPosition { .. } => {}
        }
        Ok(())
    }

    fn apply(&self, command: &StampedCommand<StandardOrder>, world: &mut World) {
        let event = StandardOrderEvent::from(command);
        if let Some(mut inbox) = world.get_resource_mut::<StandardOrderInbox>() {
            inbox.push(event);
        } else {
            let mut inbox = StandardOrderInbox::default();
            inbox.push(event);
            world.insert_resource(inbox);
        }
    }

    fn allow_replace(
        &self,
        existing: &StampedCommand<StandardOrder>,
        incoming: &StampedCommand<StandardOrder>,
    ) -> bool {
        match (&existing.payload, &incoming.payload) {
            (StandardOrder::Move { unit: a, .. }, StandardOrder::Move { unit: b, .. })
                if a == b =>
            {
                true
            }
            (
                StandardOrder::Rally { structure: a, .. },
                StandardOrder::Rally { structure: b, .. },
            ) if a == b => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::system::RunSystemOnce;

    #[test]
    fn move_order_serializes_and_records() {
        let mut registry = crate::OrderRegistry::new();
        registry
            .register(ACTION_MOVE, StandardOrderHandler::default())
            .unwrap();

        let unit = ActorId(42);
        let order = StampedCommand::from_payload(
            0,
            12,
            StandardOrder::Move {
                unit,
                destination: TargetPoint::new(3, -5),
            },
        );

        let mut queue = crate::OrderQueue::<StandardOrder>::new();
        queue.push(&registry, order.clone()).unwrap();

        let mut world = World::new();
        queue.execute(&registry, &mut world).unwrap();

        let mut inbox = world.remove_resource::<StandardOrderInbox>().unwrap();
        let events: Vec<_> = inbox.drain().collect();
        assert_eq!(events.len(), 1);
        let evt = &events[0];
        assert_eq!(evt.player, 0);
        assert_eq!(evt.tick, 12);
        assert_eq!(evt.order, order.payload);
    }

    #[test]
    fn move_replaces_previous_for_same_unit() {
        let handler = StandardOrderHandler::default();
        let unit = ActorId(7);
        let first = StampedCommand::from_payload(
            1,
            20,
            StandardOrder::Move {
                unit,
                destination: TargetPoint::new(1, 1),
            },
        );
        let second = StampedCommand::from_payload(
            1,
            21,
            StandardOrder::Move {
                unit,
                destination: TargetPoint::new(5, 2),
            },
        );
        assert!(handler.allow_replace(&first, &second));
    }

    #[test]
    fn invalid_blueprint_rejected() {
        let handler = StandardOrderHandler::default();
        let command = StampedCommand::from_payload(
            0,
            10,
            StandardOrder::Build {
                actor: ActorId(1),
                blueprint: BuildBlueprintId(0),
            },
        );
        assert!(handler.validate(&command).is_err());
    }

    #[test]
    fn actor_registry_syncs_with_world() {
        let mut world = World::new();
        world.insert_resource(ActorRegistry::default());
        let entity = world
            .spawn(frontide_core::SimIdComponent(frontide_core::SimId(99)))
            .id();

        world.run_system_once(update_actor_registry);

        let registry = world.resource::<ActorRegistry>();
        let actor = ActorId::from(frontide_core::SimId(99));
        assert_eq!(registry.entity(actor), Some(entity));
        assert_eq!(registry.actor(entity), Some(actor));
    }
}

use std::any::TypeId;
use std::collections::HashMap;

use bevy_app::prelude::*;
use bevy_ecs::component::Component;
use bevy_ecs::entity::Entity;
use bevy_ecs::prelude::*;
use bevy_ecs::world::World;
use bincode::{DefaultOptions, Options};
use serde::de::DeserializeOwned;
use serde::Serialize;

/// Stable identifier assigned to snapshotable component types.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SnapshotComponentId(pub u16);

/// Encode function exposed by registered components.
pub type SnapshotEncodeFn = fn(&World, Entity) -> Result<Option<Vec<u8>>, String>;

/// Decode function exposed by registered components.
pub type SnapshotDecodeFn = fn(&mut World, Entity, &[u8]) -> Result<(), String>;

/// Metadata associated with a registered snapshot component.
#[derive(Clone)]
pub struct SnapshotComponentEntry {
    pub id: SnapshotComponentId,
    pub type_id: TypeId,
    pub type_name: &'static str,
    pub encode: SnapshotEncodeFn,
    pub decode: SnapshotDecodeFn,
}

impl SnapshotComponentEntry {
    pub fn encode(&self, world: &World, entity: Entity) -> Result<Option<Vec<u8>>, String> {
        (self.encode)(world, entity)
    }

    pub fn decode(&self, world: &mut World, entity: Entity, bytes: &[u8]) -> Result<(), String> {
        (self.decode)(world, entity, bytes)
    }
}

/// Registry tracking all components that should be included in simulation
/// snapshots. Components must register exactly once to receive a stable ID.
#[derive(Resource, Default)]
pub struct SnapshotComponentRegistry {
    entries: Vec<SnapshotComponentEntry>,
    by_type: HashMap<TypeId, SnapshotComponentId>,
}

impl SnapshotComponentRegistry {
    /// Register a component type, returning its stable snapshot identifier. If
    /// the component was already registered the existing identifier is reused.
    pub fn register<T>(&mut self) -> SnapshotComponentId
    where
        T: SnapshotComponent,
    {
        let type_id = TypeId::of::<T>();
        if let Some(id) = self.by_type.get(&type_id) {
            return *id;
        }
        let id = SnapshotComponentId(
            self.entries
                .len()
                .try_into()
                .expect("snapshot component registry exceeded u16 capacity"),
        );
        let entry = SnapshotComponentEntry {
            id,
            type_id,
            type_name: core::any::type_name::<T>(),
            encode: encode_component::<T>,
            decode: decode_component::<T>,
        };
        self.entries.push(entry);
        self.by_type.insert(type_id, id);
        id
    }

    /// Retrieve metadata for a registered component by identifier.
    pub fn get(&self, id: SnapshotComponentId) -> Option<&SnapshotComponentEntry> {
        self.entries.get(id.0 as usize)
    }

    /// Iterate over all registered entries in registration order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &SnapshotComponentEntry> {
        self.entries.iter()
    }

    /// Look up the snapshot identifier for a given component type.
    pub fn lookup<T>(&self) -> Option<SnapshotComponentId>
    where
        T: SnapshotComponent,
    {
        self.by_type.get(&TypeId::of::<T>()).copied()
    }
}

/// Helper that ensures the registry exists and registers the component type,
/// returning its snapshot identifier.
pub fn register_snapshot_component<T>(app: &mut App) -> SnapshotComponentId
where
    T: SnapshotComponent,
{
    let mut registry = app
        .world_mut()
        .get_resource_or_insert_with(SnapshotComponentRegistry::default);
    registry.register::<T>()
}

/// Components that can participate in deterministic snapshots.
pub trait SnapshotComponent: Component + Serialize + DeserializeOwned {}

impl<T> SnapshotComponent for T where T: Component + Serialize + DeserializeOwned {}

fn encode_component<T>(world: &World, entity: Entity) -> Result<Option<Vec<u8>>, String>
where
    T: SnapshotComponent,
{
    let entity_ref = world
        .get_entity(entity)
        .ok_or_else(|| format!("entity {:?} missing during snapshot", entity))?;
    if let Some(component) = entity_ref.get::<T>() {
        let options = default_bincode();
        options
            .serialize(&*component)
            .map(Some)
            .map_err(|err| err.to_string())
    } else {
        Ok(None)
    }
}

fn decode_component<T>(world: &mut World, entity: Entity, bytes: &[u8]) -> Result<(), String>
where
    T: SnapshotComponent,
{
    let options = default_bincode();
    let value: T = options.deserialize(bytes).map_err(|err| err.to_string())?;
    world.entity_mut(entity).insert((value,));
    Ok(())
}

fn default_bincode() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::component::Component;
    use serde::{Deserialize, Serialize};

    #[derive(Component, Serialize, Deserialize, PartialEq, Debug)]
    struct A(u32);
    #[derive(Component, Serialize, Deserialize, PartialEq, Debug)]
    struct B(bool);

    #[test]
    fn register_assigns_stable_ids() {
        let mut app = App::new();
        let id_a = register_snapshot_component::<A>(&mut app);
        let id_b = register_snapshot_component::<B>(&mut app);
        let id_a2 = register_snapshot_component::<A>(&mut app);
        assert_eq!(id_a, id_a2);
        assert_ne!(id_a, id_b);
        let registry = app
            .world()
            .get_resource::<SnapshotComponentRegistry>()
            .unwrap();
        assert_eq!(registry.iter().len(), 2);
        assert!(registry.lookup::<A>().is_some());
    }
}

use std::any::TypeId;
use std::collections::BTreeMap;

use bevy::prelude::*;
use frontide_orders::{CommandBuffer, CommandPayload, PlayerId, StampedCommand};

/// System set reserved for flushing UI commands into the deterministic command buffer.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UiCommandSet;

/// A queued command originating from the UI layer.
#[derive(Clone)]
pub struct UiCommandEnvelope<T: CommandPayload + Send + Sync + 'static> {
    pub player: PlayerId,
    pub issued_tick: u64,
    pub payload: T,
    pub latency_override: Option<u32>,
}

impl<T: CommandPayload + Send + Sync + 'static> UiCommandEnvelope<T> {
    pub fn with_latency(mut self, latency: u32) -> Self {
        self.latency_override = Some(latency);
        self
    }
}

#[derive(Resource)]
pub struct UiCommandBus<T: CommandPayload + Send + Sync + 'static> {
    queue: Vec<QueuedCommand<T>>,
    sequence: u64,
}

struct QueuedCommand<T: CommandPayload + Send + Sync + 'static> {
    envelope: UiCommandEnvelope<T>,
    sequence: u64,
}

impl<T> Default for UiCommandBus<T>
where
    T: CommandPayload + Send + Sync + 'static,
{
    fn default() -> Self {
        Self {
            queue: Vec::new(),
            sequence: 0,
        }
    }
}

impl<T> UiCommandBus<T>
where
    T: CommandPayload + Send + Sync + 'static,
{
    pub fn push(&mut self, envelope: UiCommandEnvelope<T>) {
        let entry = QueuedCommand {
            envelope,
            sequence: self.sequence,
        };
        self.sequence = self.sequence.wrapping_add(1);
        self.queue.push(entry);
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }

    fn drain_sorted(&mut self) -> impl Iterator<Item = QueuedCommand<T>> + '_ {
        self.queue.sort_by(|a, b| {
            let ak = (a.envelope.issued_tick, a.sequence);
            let bk = (b.envelope.issued_tick, b.sequence);
            ak.cmp(&bk)
        });
        self.queue.drain(..)
    }
}

/// Registry describing installed UI command buses (one per payload type).
#[derive(Resource, Default, Debug)]
pub struct UiCommandRegistry {
    entries: BTreeMap<TypeId, UiCommandMeta>,
}

#[derive(Debug)]
pub struct UiCommandMeta {
    pub type_name: &'static str,
}

/// Extension helpers used by applications to configure a `UiCommandBus`.
pub trait UiCommandAppExt {
    fn init_ui_command_bus<T>(&mut self) -> &mut Self
    where
        T: CommandPayload + Send + Sync + 'static;

    fn install_ui_command_flush<T>(&mut self) -> &mut Self
    where
        T: CommandPayload + Send + Sync + 'static;
}

impl UiCommandAppExt for App {
    fn init_ui_command_bus<T>(&mut self) -> &mut Self
    where
        T: CommandPayload + Send + Sync + 'static,
    {
        if !self.world().contains_resource::<UiCommandRegistry>() {
            self.init_resource::<UiCommandRegistry>();
            self.configure_sets(Update, UiCommandSet);
        }

        if !self.world().contains_resource::<UiCommandBus<T>>() {
            self.world_mut()
                .insert_resource(UiCommandBus::<T>::default());
            self.world_mut()
                .resource_mut::<UiCommandRegistry>()
                .entries
                .entry(TypeId::of::<T>())
                .or_insert(UiCommandMeta {
                    type_name: std::any::type_name::<T>(),
                });
        }

        self
    }

    fn install_ui_command_flush<T>(&mut self) -> &mut Self
    where
        T: CommandPayload + Send + Sync + 'static,
    {
        self.init_ui_command_bus::<T>();
        self.add_systems(Update, flush_ui_commands::<T>.in_set(UiCommandSet));
        self
    }
}

fn flush_ui_commands<T>(mut bus: ResMut<UiCommandBus<T>>, mut buffer: ResMut<CommandBuffer<T>>)
where
    T: CommandPayload + Send + Sync + 'static,
{
    if bus.is_empty() {
        return;
    }

    let latency_default = buffer.latency_ticks();
    for entry in bus.drain_sorted() {
        let target_tick = entry
            .envelope
            .issued_tick
            .saturating_add(entry.envelope.latency_override.unwrap_or(latency_default) as u64);
        let stamped = StampedCommand::from_payload(
            entry.envelope.player,
            target_tick,
            entry.envelope.payload,
        );
        buffer.insert(stamped);
    }
}

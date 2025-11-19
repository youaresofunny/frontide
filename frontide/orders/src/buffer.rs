use bevy_ecs::prelude::*;
use bevy_ecs::world::World;
use bincode::Options;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

pub type PlayerId = u8;
pub type CommandActionId = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CommandOrderKey {
    pub primary: i64,
    pub secondary: i64,
    pub tertiary: i64,
}

impl CommandOrderKey {
    pub fn new(primary: i64, secondary: i64, tertiary: i64) -> Self {
        Self {
            primary,
            secondary,
            tertiary,
        }
    }
}

fn bincode_options() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
}

pub trait CommandPayload: Clone + Serialize + DeserializeOwned {
    fn action_id(&self) -> CommandActionId;
    fn order_key(&self) -> CommandOrderKey;
}

pub trait OrderHandler<T: CommandPayload>: Send + Sync + 'static {
    fn validate(&self, command: &StampedCommand<T>) -> Result<(), CommandValidationError>;
    fn apply(&self, command: &StampedCommand<T>, world: &mut World);
    fn allow_replace(&self, _existing: &StampedCommand<T>, _incoming: &StampedCommand<T>) -> bool {
        false
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct CommandEnvelope {
    pub player: PlayerId,
    pub tick: u64,
    pub action: CommandActionId,
    pub payload: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct StampedCommand<T: CommandPayload> {
    pub player: PlayerId,
    pub tick: u64,
    pub action: CommandActionId,
    pub payload: T,
}

#[derive(Debug)]
pub enum CommandEncodingError {
    Serialize(bincode::Error),
}

impl fmt::Display for CommandEncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandEncodingError::Serialize(err) => {
                write!(f, "failed to serialize command payload: {err}")
            }
        }
    }
}

impl std::error::Error for CommandEncodingError {}

impl From<bincode::Error> for CommandEncodingError {
    fn from(err: bincode::Error) -> Self {
        CommandEncodingError::Serialize(err)
    }
}

#[derive(Debug)]
pub enum CommandIngestError {
    TooEarly {
        tick: u64,
        min_tick: u64,
    },
    Decode(bincode::Error),
    ActionMismatch {
        expected: CommandActionId,
        actual: CommandActionId,
    },
}

impl fmt::Display for CommandIngestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandIngestError::TooEarly { tick, min_tick } => write!(
                f,
                "command for tick {tick} arrived before minimum allowed tick {min_tick}"
            ),
            CommandIngestError::Decode(err) => {
                write!(f, "failed to deserialize command payload: {err}")
            }
            CommandIngestError::ActionMismatch { expected, actual } => write!(
                f,
                "command action mismatch (payload {expected}, envelope {actual})"
            ),
        }
    }
}

impl std::error::Error for CommandIngestError {}

impl From<bincode::Error> for CommandIngestError {
    fn from(err: bincode::Error) -> Self {
        CommandIngestError::Decode(err)
    }
}

#[derive(Debug)]
pub enum CommandValidationError {
    Invalid(String),
}

impl CommandValidationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

impl fmt::Display for CommandValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandValidationError::Invalid(msg) => write!(f, "invalid command: {msg}"),
        }
    }
}

impl std::error::Error for CommandValidationError {}

#[derive(Debug)]
pub enum OrderRegistryError {
    DuplicateAction(CommandActionId),
}

impl fmt::Display for OrderRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrderRegistryError::DuplicateAction(action) => {
                write!(f, "order handler for action {action} already registered")
            }
        }
    }
}

impl std::error::Error for OrderRegistryError {}

#[derive(Debug)]
pub enum OrderQueueError {
    MissingHandler(CommandActionId),
    Validation(CommandValidationError),
}

impl fmt::Display for OrderQueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrderQueueError::MissingHandler(action) => {
                write!(f, "no handler registered for action {action}")
            }
            OrderQueueError::Validation(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for OrderQueueError {}

impl<T> StampedCommand<T>
where
    T: CommandPayload,
{
    pub fn from_payload(player: PlayerId, tick: u64, payload: T) -> Self {
        let action = payload.action_id();
        Self {
            player,
            tick,
            action,
            payload,
        }
    }

    pub fn to_envelope(&self) -> Result<CommandEnvelope, CommandEncodingError> {
        let payload = bincode_options().serialize(&self.payload)?;
        Ok(CommandEnvelope {
            player: self.player,
            tick: self.tick,
            action: self.action,
            payload,
        })
    }

    pub fn from_envelope(envelope: &CommandEnvelope) -> Result<Self, CommandIngestError> {
        let payload: T = bincode_options().deserialize(&envelope.payload)?;
        let expected_action = payload.action_id();
        if expected_action != envelope.action {
            return Err(CommandIngestError::ActionMismatch {
                expected: expected_action,
                actual: envelope.action,
            });
        }

        Ok(Self {
            player: envelope.player,
            tick: envelope.tick,
            action: envelope.action,
            payload,
        })
    }
}

#[derive(Clone)]
struct SequencedCommand<T: CommandPayload> {
    sequence: u64,
    command: StampedCommand<T>,
}

#[derive(Resource)]
pub struct CommandBuffer<T: CommandPayload> {
    frames: BTreeMap<u64, Vec<SequencedCommand<T>>>,
    next_sequence: u64,
    latency_ticks: u32,
}

impl<T> Default for CommandBuffer<T>
where
    T: CommandPayload,
{
    fn default() -> Self {
        Self::new(Self::DEFAULT_LATENCY_TICKS)
    }
}

impl<T> CommandBuffer<T>
where
    T: CommandPayload,
{
    pub const DEFAULT_LATENCY_TICKS: u32 = 2;

    pub fn new(latency_ticks: u32) -> Self {
        Self {
            frames: BTreeMap::new(),
            next_sequence: 0,
            latency_ticks,
        }
    }

    pub fn latency_ticks(&self) -> u32 {
        self.latency_ticks
    }

    pub fn set_latency_ticks(&mut self, latency_ticks: u32) {
        self.latency_ticks = latency_ticks;
    }

    pub fn schedule_local(&mut self, player: PlayerId, current_tick: u64, command: T) -> u64 {
        let target_tick = current_tick.saturating_add(self.latency_ticks as u64);
        let stamped = StampedCommand::from_payload(player, target_tick, command);
        self.insert(stamped);
        target_tick
    }

    pub fn insert(&mut self, stamped: StampedCommand<T>) {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.frames
            .entry(stamped.tick)
            .or_insert_with(Vec::new)
            .push(SequencedCommand {
                sequence,
                command: stamped,
            });
    }

    pub fn drain_tick(&mut self, tick: u64) -> Vec<StampedCommand<T>> {
        let Some(mut commands) = self.frames.remove(&tick) else {
            return Vec::new();
        };

        commands.sort_unstable_by(|a, b| {
            let key_a = (
                a.command.player,
                a.command.action,
                a.command.payload.order_key(),
                a.sequence,
            );
            let key_b = (
                b.command.player,
                b.command.action,
                b.command.payload.order_key(),
                b.sequence,
            );
            key_a.cmp(&key_b)
        });

        commands.into_iter().map(|entry| entry.command).collect()
    }

    pub fn discard_before(&mut self, tick: u64) {
        let stale_ticks: Vec<u64> = self
            .frames
            .keys()
            .copied()
            .take_while(|t| *t < tick)
            .collect();
        for stale in stale_ticks {
            self.frames.remove(&stale);
        }
    }

    pub fn ingest_remote(
        &mut self,
        envelope: CommandEnvelope,
        current_tick: u64,
        min_lead: u32,
    ) -> Result<(), CommandIngestError> {
        let min_tick = current_tick.saturating_add(min_lead as u64);
        if envelope.tick < min_tick {
            return Err(CommandIngestError::TooEarly {
                tick: envelope.tick,
                min_tick,
            });
        }

        let stamped = StampedCommand::<T>::from_envelope(&envelope)?;
        self.insert(stamped);
        Ok(())
    }
}

pub struct OrderRegistry<T: CommandPayload> {
    handlers: HashMap<CommandActionId, Box<dyn OrderHandler<T>>>,
}

impl<T: CommandPayload> OrderRegistry<T> {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }

    pub fn register(
        &mut self,
        action: CommandActionId,
        handler: impl OrderHandler<T>,
    ) -> Result<(), OrderRegistryError> {
        if self.handlers.contains_key(&action) {
            return Err(OrderRegistryError::DuplicateAction(action));
        }
        self.handlers.insert(action, Box::new(handler));
        Ok(())
    }

    fn handler(&self, action: CommandActionId) -> Result<&dyn OrderHandler<T>, OrderQueueError> {
        self.handlers
            .get(&action)
            .map(|boxed| boxed.as_ref())
            .ok_or(OrderQueueError::MissingHandler(action))
    }
}

#[derive(Component, Resource)]
pub struct OrderQueue<T: CommandPayload> {
    commands: Vec<StampedCommand<T>>,
}

impl<T: CommandPayload + 'static> OrderQueue<T> {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
        }
    }

    pub fn push(
        &mut self,
        registry: &OrderRegistry<T>,
        command: StampedCommand<T>,
    ) -> Result<(), OrderQueueError> {
        let handler = registry.handler(command.action)?;
        handler
            .validate(&command)
            .map_err(OrderQueueError::Validation)?;

        if let Some(existing) = self.commands.last_mut() {
            if handler.allow_replace(existing, &command) {
                *existing = command;
                return Ok(());
            }
        }

        self.commands.push(command);
        Ok(())
    }

    pub fn execute(
        &mut self,
        registry: &OrderRegistry<T>,
        world: &mut World,
    ) -> Result<(), OrderQueueError> {
        let commands: Vec<_> = self.commands.drain(..).collect();
        for command in commands {
            let handler = registry.handler(command.action)?;
            handler.apply(&command, world);
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }
}

impl<T: CommandPayload + 'static> Default for OrderQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
    enum TestCommand {
        A,
        Move(i32, i32),
        B,
    }

    impl CommandPayload for TestCommand {
        fn action_id(&self) -> CommandActionId {
            match self {
                TestCommand::A => 10,
                TestCommand::Move(..) => 20,
                TestCommand::B => 30,
            }
        }

        fn order_key(&self) -> CommandOrderKey {
            match self {
                TestCommand::A => CommandOrderKey::new(0, 0, 0),
                TestCommand::Move(x, y) => CommandOrderKey::new(*x as i64, *y as i64, 0),
                TestCommand::B => CommandOrderKey::new(0, 0, 0),
            }
        }
    }

    #[test]
    fn inserts_and_drains_in_order() {
        let mut buffer = CommandBuffer::<TestCommand>::new(0);
        buffer.insert(StampedCommand::from_payload(1, 5, TestCommand::B));
        buffer.insert(StampedCommand::from_payload(0, 5, TestCommand::Move(2, 3)));
        buffer.insert(StampedCommand::from_payload(0, 5, TestCommand::A));

        let drained = buffer.drain_tick(5);
        assert_eq!(drained.len(), 3);
        assert_eq!(drained[0].player, 0);
        assert_eq!(drained[0].payload, TestCommand::A);
        assert_eq!(drained[1].payload, TestCommand::Move(2, 3));
        assert_eq!(drained[2].player, 1);
    }

    #[test]
    fn discard_before_clears_old_frames() {
        let mut buffer = CommandBuffer::<TestCommand>::new(0);
        buffer.insert(StampedCommand::from_payload(0, 1, TestCommand::A));
        buffer.insert(StampedCommand::from_payload(0, 2, TestCommand::B));
        buffer.discard_before(2);
        assert!(buffer.drain_tick(1).is_empty());
        assert_eq!(buffer.drain_tick(2).len(), 1);
    }

    #[test]
    fn latency_buffer_delays_commands() {
        let mut buffer = CommandBuffer::<TestCommand>::new(2);
        let target = buffer.schedule_local(0, 5, TestCommand::A);
        assert_eq!(target, 7);
        assert!(buffer.drain_tick(5).is_empty());
        assert_eq!(buffer.drain_tick(7).len(), 1);
    }

    #[test]
    fn envelope_roundtrip_preserves_payload() {
        let stamped = StampedCommand::from_payload(1, 12, TestCommand::Move(3, 4));
        let envelope = stamped.to_envelope().expect("serialize");
        let decoded = StampedCommand::<TestCommand>::from_envelope(&envelope).expect("decode");
        assert_eq!(decoded.player, stamped.player);
        assert_eq!(decoded.tick, stamped.tick);
        assert_eq!(decoded.payload, stamped.payload);
    }

    #[test]
    fn ingest_remote_rejects_early_commands() {
        let stamped = StampedCommand::from_payload(0, 5, TestCommand::A);
        let envelope = stamped.to_envelope().unwrap();
        let mut buffer = CommandBuffer::<TestCommand>::new(0);
        let err = buffer
            .ingest_remote(envelope, 6, 1)
            .expect_err("should be too early");
        assert!(matches!(err, CommandIngestError::TooEarly { .. }));
    }

    struct ReplaceHandler;

    impl OrderHandler<TestCommand> for ReplaceHandler {
        fn validate(
            &self,
            command: &StampedCommand<TestCommand>,
        ) -> Result<(), CommandValidationError> {
            match &command.payload {
                TestCommand::Move(_, _) | TestCommand::A | TestCommand::B => Ok(()),
            }
        }

        fn apply(&self, _command: &StampedCommand<TestCommand>, _world: &mut World) {}

        fn allow_replace(
            &self,
            existing: &StampedCommand<TestCommand>,
            incoming: &StampedCommand<TestCommand>,
        ) -> bool {
            matches!(
                (&existing.payload, &incoming.payload),
                (TestCommand::Move(..), TestCommand::Move(..))
            )
        }
    }

    #[derive(Resource, Default, Clone)]
    struct AppliedCommand(Option<TestCommand>);

    struct RecordingHandler;

    impl OrderHandler<TestCommand> for RecordingHandler {
        fn validate(
            &self,
            command: &StampedCommand<TestCommand>,
        ) -> Result<(), CommandValidationError> {
            if matches!(command.payload, TestCommand::A | TestCommand::B) {
                Ok(())
            } else {
                Err(CommandValidationError::new("only A/B allowed"))
            }
        }

        fn apply(&self, command: &StampedCommand<TestCommand>, world: &mut World) {
            if let Some(mut res) = world.get_resource_mut::<AppliedCommand>() {
                res.0 = Some(command.payload.clone());
            } else {
                world.insert_resource(AppliedCommand(Some(command.payload.clone())));
            }
        }
    }

    #[test]
    fn order_queue_replaces_when_allowed() {
        let mut registry = OrderRegistry::new();
        registry.register(20, ReplaceHandler).unwrap();

        let mut queue = OrderQueue::<TestCommand>::new();
        queue
            .push(
                &registry,
                StampedCommand::from_payload(0, 1, TestCommand::Move(1, 1)),
            )
            .unwrap();
        queue
            .push(
                &registry,
                StampedCommand::from_payload(0, 2, TestCommand::Move(2, 2)),
            )
            .unwrap();
        assert_eq!(queue.commands.len(), 1);
        assert_eq!(queue.commands[0].payload, TestCommand::Move(2, 2));
    }

    #[test]
    fn order_queue_stacks_when_replacement_not_allowed() {
        let mut registry = OrderRegistry::new();
        registry.register(10, RecordingHandler).unwrap();
        registry.register(30, RecordingHandler).unwrap();

        let mut queue = OrderQueue::<TestCommand>::new();
        queue
            .push(
                &registry,
                StampedCommand::from_payload(0, 1, TestCommand::A),
            )
            .unwrap();
        queue
            .push(
                &registry,
                StampedCommand::from_payload(0, 2, TestCommand::B),
            )
            .unwrap();
        assert_eq!(queue.commands.len(), 2);
    }

    #[test]
    fn order_queue_execute_applies_handlers() {
        let mut registry = OrderRegistry::new();
        registry.register(10, RecordingHandler).unwrap();

        let mut queue = OrderQueue::<TestCommand>::new();
        queue
            .push(
                &registry,
                StampedCommand::from_payload(0, 1, TestCommand::A),
            )
            .unwrap();

        let mut world = World::default();
        queue.execute(&registry, &mut world).unwrap();

        let recorded = world.resource::<AppliedCommand>();
        assert_eq!(recorded.0, Some(TestCommand::A));
    }

    #[test]
    fn large_batch_is_ordered_deterministically() {
        let mut buffer = CommandBuffer::<TestCommand>::new(0);

        for i in (0..1000).rev() {
            let payload = match i % 3 {
                0 => TestCommand::Move(i as i32, (1000 - i) as i32),
                1 => TestCommand::A,
                _ => TestCommand::B,
            };
            buffer.insert(StampedCommand::from_payload((i % 4) as u8, 42, payload));
        }

        let first = buffer.drain_tick(42);
        assert_eq!(first.len(), 1000);

        for (idx, cmd) in first.windows(2).enumerate() {
            let a = (&cmd[0].player, &cmd[0].action, cmd[0].payload.order_key());
            let b = (&cmd[1].player, &cmd[1].action, cmd[1].payload.order_key());
            assert!(
                a <= b,
                "commands not sorted at index {idx}: {:?} vs {:?}",
                cmd[0].payload,
                cmd[1].payload
            );
        }

        // Reinsert the same commands and verify the ordering matches exactly.
        for cmd in &first {
            buffer.insert(cmd.clone());
        }
        let second = buffer.drain_tick(42);
        assert_eq!(first, second);
    }
}

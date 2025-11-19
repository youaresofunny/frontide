//! Deterministic simulation inspector with file-backed channels.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use frontide_core::{FixedCoreSet, FixedSimSchedule, SimTick};
use png::Encoder;
use serde::{Deserialize, Serialize};
use serde_json::{self, json, Value};
use thiserror::Error;

/// Metadata describing the last capture for a channel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectorMeta {
    pub tick: SimTick,
    pub artifact_path: Option<String>,
}

/// Error type for inspector operations.
#[derive(Debug, Error)]
pub enum InspectorError {
    #[error("inspector channel `{0}` is not registered")]
    UnknownChannel(String),
    #[error("inspector IO error: {0}")]
    Io(String),
    #[error("inspector capture failed: {0}")]
    Capture(String),
    #[error("inspector serialization error: {0}")]
    Serde(String),
}

impl From<std::io::Error> for InspectorError {
    fn from(err: std::io::Error) -> Self {
        InspectorError::Io(err.to_string())
    }
}

impl From<serde_json::Error> for InspectorError {
    fn from(err: serde_json::Error) -> Self {
        InspectorError::Serde(err.to_string())
    }
}

/// Capture result produced by a channel.
pub struct InspectorCapture {
    pub metadata: Value,
    pub artifact: Option<InspectorArtifact>,
}

/// Binary artifact stored alongside the JSON metadata (e.g., a raster PNG).
pub struct InspectorArtifact {
    pub extension: &'static str,
    pub bytes: Vec<u8>,
}

/// Trait implemented by inspector channels.
trait InspectorChannel: Send + Sync {
    fn name(&self) -> &str;
    fn interval(&self) -> Option<u16>;
    fn capture(&self, world: &World, tick: SimTick) -> Result<InspectorCapture, InspectorError>;
}

struct ChannelEntry {
    channel: Box<dyn InspectorChannel>,
    history: Vec<InspectorMeta>,
    last_capture: Option<SimTick>,
}

impl ChannelEntry {
    fn new(channel: Box<dyn InspectorChannel>) -> Self {
        Self {
            channel,
            history: Vec::new(),
            last_capture: None,
        }
    }

    fn is_due(&self, tick: SimTick) -> bool {
        match self.channel.interval() {
            None => false,
            Some(interval) => match self.last_capture {
                None => true,
                Some(last) => tick.0.saturating_sub(last.0) >= interval as u64,
            },
        }
    }

    fn record_capture(
        &mut self,
        tick: SimTick,
        capture: InspectorCapture,
        root: &Path,
    ) -> Result<(), InspectorError> {
        let channel_name = sanitize_name(self.channel.name());
        let tick_dir = root.join(format!("tick_{:010}", tick.0));
        fs::create_dir_all(&tick_dir)?;

        let mut metadata = capture.metadata;
        metadata["tick"] = json!(tick.0);
        metadata["channel"] = json!(self.channel.name());

        let artifact_rel = if let Some(artifact) = capture.artifact {
            let artifact_path =
                tick_dir.join(format!("channel_{channel_name}.{}", artifact.extension));
            fs::write(&artifact_path, artifact.bytes)?;
            Some(
                artifact_path
                    .strip_prefix(root)
                    .unwrap_or(&artifact_path)
                    .display()
                    .to_string(),
            )
        } else {
            None
        };

        let json_path = tick_dir.join(format!("channel_{channel_name}.json"));
        fs::write(&json_path, serde_json::to_vec_pretty(&metadata)?)?;

        let meta = InspectorMeta {
            tick,
            artifact_path: artifact_rel,
        };
        self.history.push(meta.clone());
        if self.history.len() > 64 {
            let overflow = self.history.len() - 64;
            self.history.drain(0..overflow);
        }
        self.last_capture = Some(tick);
        Ok(())
    }
}

/// Resource tracking registered channels.
#[derive(Resource, Default)]
pub struct InspectorRegistry {
    channels: BTreeMap<String, ChannelEntry>,
}

/// Inspector configuration (output directories, defaults).
#[derive(Resource, Clone)]
pub struct InspectorSettings {
    pub output_root: PathBuf,
}

impl Default for InspectorSettings {
    fn default() -> Self {
        Self {
            output_root: default_output_root(),
        }
    }
}

/// Plugin installing the registry and cadence runner.
pub struct InspectorPlugin;

impl Plugin for InspectorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InspectorRegistry>()
            .init_resource::<InspectorSettings>()
            .add_systems(
                FixedSimSchedule,
                run_inspector_cadence.in_set(FixedCoreSet::InspectorCapture),
            );
    }
}

/// Registers the default stats channel (entity counts, archetypes).
pub fn register_stats_channel(
    world: &mut World,
    name: impl Into<String>,
    every_n_ticks: u16,
) -> Result<(), InspectorError> {
    let channel = StatsChannel::new(name.into(), every_n_ticks.max(1));
    register_channel(world, Box::new(channel))?;
    Ok(())
}

/// Registers a grid channel backed by the provided capture closure.
pub fn register_grid_channel<F>(
    world: &mut World,
    name: impl Into<String>,
    every_n_ticks: u16,
    provider: F,
) -> Result<(), InspectorError>
where
    F: Fn(&World) -> GridCaptureFrame + Send + Sync + 'static,
{
    let channel = GridChannel::new(name.into(), every_n_ticks.max(1), provider);
    register_channel(world, Box::new(channel))?;
    Ok(())
}

/// Registers a unit-channel that dumps JSON for a selected entity.
pub fn register_unit_channel<F>(
    world: &mut World,
    name: impl Into<String>,
    provider: F,
) -> Result<UnitChannelHandle, InspectorError>
where
    F: Fn(&World, Option<u64>) -> Value + Send + Sync + 'static,
{
    let channel = UnitChannel::new(name.into(), provider);
    let handle = channel.handle();
    register_channel(world, Box::new(channel))?;
    Ok(handle)
}

fn register_channel(
    world: &mut World,
    channel: Box<dyn InspectorChannel>,
) -> Result<(), InspectorError> {
    let mut registry = world.get_resource_or_insert_with(InspectorRegistry::default);
    registry
        .channels
        .insert(channel.name().to_string(), ChannelEntry::new(channel));
    Ok(())
}

/// Capture a channel immediately, ignoring its cadence.
pub fn inspector_capture_now(world: &mut World, name: &str) -> Result<(), InspectorError> {
    let tick = *world.resource::<SimTick>();
    capture_channel(world, name, tick, false)
}

/// Retrieve metadata about the last capture.
pub fn inspector_last_capture_meta(world: &World, name: &str) -> Option<InspectorMeta> {
    world
        .get_resource::<InspectorRegistry>()
        .and_then(|registry| registry.channels.get(name))
        .and_then(|entry| entry.history.last().cloned())
}

/// Retrieve a copy of the capture history for a channel.
pub fn inspector_channel_history(world: &World, name: &str) -> Option<Vec<InspectorMeta>> {
    world
        .get_resource::<InspectorRegistry>()
        .and_then(|registry| registry.channels.get(name))
        .map(|entry| entry.history.clone())
}

/// Overrides the output directory used by the inspector.
pub fn inspector_set_output_root(world: &mut World, dir: impl Into<PathBuf>) {
    let mut settings = world.get_resource_or_insert_with(InspectorSettings::default);
    settings.output_root = dir.into();
}

fn run_inspector_cadence(world: &mut World) {
    let tick = *world.resource::<SimTick>();
    let due_names: Vec<String> = world
        .resource::<InspectorRegistry>()
        .channels
        .iter()
        .filter_map(|(name, entry)| {
            if entry.is_due(tick) {
                Some(name.clone())
            } else {
                None
            }
        })
        .collect();
    for name in due_names {
        let _ = capture_channel(world, &name, tick, true);
    }
}

fn capture_channel(
    world: &mut World,
    name: &str,
    tick: SimTick,
    enforce_cadence: bool,
) -> Result<(), InspectorError> {
    let output_root = world
        .get_resource::<InspectorSettings>()
        .map(|settings| settings.output_root.clone())
        .unwrap_or_else(default_output_root);
    world.resource_scope(|world, mut registry: Mut<InspectorRegistry>| {
        let entry = registry
            .channels
            .get_mut(name)
            .ok_or_else(|| InspectorError::UnknownChannel(name.to_string()))?;
        if enforce_cadence && !entry.is_due(tick) {
            return Ok(());
        }
        let capture = entry.channel.capture(world, tick)?;
        entry.record_capture(tick, capture, &output_root)?;
        Ok(())
    })
}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn default_output_root() -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let stamp = format!("{}", now.as_secs());
    PathBuf::from("runs").join(stamp)
}

/// Stats channel producing simple entity/component counts.
struct StatsChannel {
    name: String,
    cadence: u16,
}

impl StatsChannel {
    fn new(name: String, cadence: u16) -> Self {
        Self { name, cadence }
    }
}

impl InspectorChannel for StatsChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn interval(&self) -> Option<u16> {
        Some(self.cadence)
    }

    fn capture(&self, world: &World, tick: SimTick) -> Result<InspectorCapture, InspectorError> {
        let entity_count = world.entities().len();
        let archetype_count = world.archetypes().len();
        let component_types = world.components().len();
        let metadata = json!({
            "tick": tick.0,
            "entity_count": entity_count,
            "archetypes": archetype_count,
            "component_types": component_types,
        });
        Ok(InspectorCapture {
            metadata,
            artifact: None,
        })
    }
}

/// Frame of raster data captured by a grid channel.
pub struct GridCaptureFrame {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

struct GridChannel<F>
where
    F: Fn(&World) -> GridCaptureFrame + Send + Sync + 'static,
{
    name: String,
    cadence: u16,
    provider: F,
}

impl<F> GridChannel<F>
where
    F: Fn(&World) -> GridCaptureFrame + Send + Sync + 'static,
{
    fn new(name: String, cadence: u16, provider: F) -> Self {
        Self {
            name,
            cadence,
            provider,
        }
    }
}

impl<F> InspectorChannel for GridChannel<F>
where
    F: Fn(&World) -> GridCaptureFrame + Send + Sync + 'static,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn interval(&self) -> Option<u16> {
        Some(self.cadence)
    }

    fn capture(&self, world: &World, _tick: SimTick) -> Result<InspectorCapture, InspectorError> {
        let frame = (self.provider)(world);
        if frame.values.len() != (frame.width * frame.height) as usize {
            return Err(InspectorError::Capture(format!(
                "grid values length {} does not match {}x{}",
                frame.values.len(),
                frame.width,
                frame.height
            )));
        }
        let mut buffer = Vec::new();
        {
            let mut encoder = Encoder::new(&mut buffer, frame.width, frame.height);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|err| {
                InspectorError::Capture(format!("failed to write png header: {err}"))
            })?;
            let mut data = Vec::with_capacity(frame.values.len());
            for value in frame.values {
                let clamped = value.clamp(0.0, 1.0);
                data.push((clamped * 255.0).round() as u8);
            }
            writer.write_image_data(&data).map_err(|err| {
                InspectorError::Capture(format!("failed to write png data: {err}"))
            })?;
        }
        let metadata = json!({
            "width": frame.width,
            "height": frame.height,
        });
        Ok(InspectorCapture {
            metadata,
            artifact: Some(InspectorArtifact {
                extension: "png",
                bytes: buffer,
            }),
        })
    }
}

struct UnitChannel<F>
where
    F: Fn(&World, Option<u64>) -> Value + Send + Sync + 'static,
{
    name: String,
    target: Arc<Mutex<Option<u64>>>,
    provider: F,
}

impl<F> UnitChannel<F>
where
    F: Fn(&World, Option<u64>) -> Value + Send + Sync + 'static,
{
    fn new(name: String, provider: F) -> Self {
        Self {
            name,
            target: Arc::new(Mutex::new(None)),
            provider,
        }
    }

    fn handle(&self) -> UnitChannelHandle {
        UnitChannelHandle {
            target: self.target.clone(),
        }
    }
}

impl<F> InspectorChannel for UnitChannel<F>
where
    F: Fn(&World, Option<u64>) -> Value + Send + Sync + 'static,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn interval(&self) -> Option<u16> {
        None
    }

    fn capture(&self, world: &World, tick: SimTick) -> Result<InspectorCapture, InspectorError> {
        let target = *self
            .target
            .lock()
            .map_err(|err| InspectorError::Capture(format!("unit channel lock poisoned: {err}")))?;
        let payload = (self.provider)(world, target);
        let metadata = json!({
            "tick": tick.0,
            "target": target,
            "payload": payload,
        });
        Ok(InspectorCapture {
            metadata,
            artifact: None,
        })
    }
}

/// Handle allowing callers to update the unit target entity.
#[derive(Clone)]
pub struct UnitChannelHandle {
    target: Arc<Mutex<Option<u64>>>,
}

impl UnitChannelHandle {
    pub fn set_target(&self, sim_id: Option<u64>) {
        if let Ok(mut guard) = self.target.lock() {
            *guard = sim_id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontide_core::{FixedSimPlugin, FixedSimSchedule};
    use tempfile::tempdir;

    #[test]
    fn stats_channel_writes_metadata() {
        let mut app = App::new();
        app.insert_resource(SimTick(5));
        app.add_plugins(InspectorPlugin);
        inspector_set_output_root(
            &mut app.world_mut(),
            tempdir().unwrap().path().to_path_buf(),
        );
        register_stats_channel(&mut app.world_mut(), "stats", 1).unwrap();
        inspector_capture_now(&mut app.world_mut(), "stats").unwrap();
        let meta = inspector_last_capture_meta(app.world(), "stats").unwrap();
        assert_eq!(meta.tick, SimTick(5));
    }

    #[test]
    fn grid_channel_produces_png() {
        let mut app = App::new();
        app.insert_resource(SimTick(3));
        app.add_plugins(InspectorPlugin);
        inspector_set_output_root(
            &mut app.world_mut(),
            tempdir().unwrap().path().to_path_buf(),
        );
        register_grid_channel(&mut app.world_mut(), "grid", 1, |_world| GridCaptureFrame {
            width: 2,
            height: 2,
            values: vec![0.0, 0.5, 1.0, 0.25],
        })
        .unwrap();
        inspector_capture_now(&mut app.world_mut(), "grid").unwrap();
        let history = inspector_channel_history(app.world(), "grid").unwrap();
        assert_eq!(history.len(), 1);
        assert!(history[0].artifact_path.is_some());
    }

    #[test]
    fn unit_channel_updates_target() {
        let mut app = App::new();
        app.insert_resource(SimTick(7));
        app.add_plugins(InspectorPlugin);
        inspector_set_output_root(
            &mut app.world_mut(),
            tempdir().unwrap().path().to_path_buf(),
        );
        let handle = register_unit_channel(
            &mut app.world_mut(),
            "unit",
            |_world, target| json!({ "target": target }),
        )
        .unwrap();
        handle.set_target(Some(42));
        inspector_capture_now(&mut app.world_mut(), "unit").unwrap();
        let history = inspector_channel_history(app.world(), "unit").unwrap();
        assert_eq!(history.len(), 1);
    }

    #[test]
    fn cadence_captures_on_schedule() {
        let mut app = App::new();
        app.add_plugins((FixedSimPlugin::default(), InspectorPlugin));
        inspector_set_output_root(
            &mut app.world_mut(),
            tempdir().unwrap().path().to_path_buf(),
        );
        register_stats_channel(&mut app.world_mut(), "stats", 1).unwrap();
        for _ in 0..5 {
            app.world_mut().run_schedule(FixedSimSchedule);
        }
        let history = inspector_channel_history(app.world(), "stats").unwrap();
        assert!(!history.is_empty());
    }
}

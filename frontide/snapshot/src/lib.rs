use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::TryInto;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use bevy_app::prelude::*;
use bevy_ecs::component::{ComponentId, Components, StorageType};
use bevy_ecs::prelude::*;
use bevy_ecs::world::World;
use crc32fast::Hasher;
use frontide_core::{
    rng::RngSeed, DeterministicRng, SimId, SimIdAllocator, SimIdComponent, SimTick,
    SnapshotComponentEntry, SnapshotComponentId, SnapshotComponentRegistry,
};
use thiserror::Error;
use zstd::bulk::{compress as zstd_compress, decompress as zstd_decompress};

const SNAPSHOT_MAGIC: &[u8; 4] = b"SNAP";
const SNAPSHOT_VERSION: u16 = 1;
const SNAPSHOT_ARCHIVE_MAGIC: &[u8; 4] = b"FSNP";
const SNAPSHOT_ARCHIVE_VERSION: u16 = 1;
const SNAPSHOT_ARCHIVE_HEADER_SIZE: usize = 48;

/// Metadata returned alongside snapshot payloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub tick: SimTick,
    pub map_crc: u32,
    pub seed: u64,
    pub component_crc: u32,
}

/// Compression strategy used when persisting snapshot archives.
#[derive(Clone, Copy, Debug)]
pub enum SnapshotCompression {
    /// Store the raw snapshot bytes without compression.
    None,
    /// Apply zstd compression at the provided level (0 = auto).
    Zstd { level: i32 },
}

/// Compression method recorded inside snapshot archives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotCompressionKind {
    /// Raw bytes (no compression).
    None,
    /// zstd-compressed payload.
    Zstd,
}

impl SnapshotCompressionKind {
    fn to_code(self) -> u8 {
        match self {
            SnapshotCompressionKind::None => 0,
            SnapshotCompressionKind::Zstd => 1,
        }
    }

    fn from_code(code: u8) -> Result<Self, SnapshotIoError> {
        match code {
            0 => Ok(SnapshotCompressionKind::None),
            1 => Ok(SnapshotCompressionKind::Zstd),
            other => Err(SnapshotIoError::InvalidArchive(format!(
                "unknown compression code {other}"
            ))),
        }
    }
}

/// Metadata written alongside persisted snapshot archives.
#[derive(Clone, Copy, Debug)]
pub struct SnapshotArchiveHeader {
    /// Compression applied to the payload.
    pub compression: SnapshotCompressionKind,
    /// Metadata returned by the snapshot runtime.
    pub meta: SnapshotMeta,
    /// Length of the payload after decompression.
    pub uncompressed_len: u64,
    /// Length of the stored payload.
    pub compressed_len: u64,
}

/// Errors that can occur while saving or loading snapshot archives.
#[derive(Debug, Error)]
pub enum SnapshotIoError {
    #[error("snapshot I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid snapshot archive: {0}")]
    InvalidArchive(String),
    #[error("compression error: {0}")]
    Compression(String),
    #[error("snapshot upgrade failed: {0}")]
    Upgrade(String),
    #[error(transparent)]
    Snapshot(#[from] SnapshotError),
}

/// Upgrade hook used while loading persisted snapshots.
pub type SnapshotUpgradeFn<'a> =
    dyn FnMut(&SnapshotArchiveHeader, &mut Vec<u8>) -> Result<(), String> + 'a;

/// Errors that can occur while serialising or loading a snapshot.
#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("snapshot component registry not initialised")]
    RegistryMissing,
    #[error("snapshot component `{type_name}` not registered in world components")]
    ComponentNotRegistered { type_name: String },
    #[error("snapshot component `{type_name}` failed to serialise: {reason}")]
    ComponentSerialize { type_name: String, reason: String },
    #[error("snapshot component `{type_name}` failed to deserialise: {reason}")]
    ComponentDeserialize { type_name: String, reason: String },
    #[error("snapshot magic mismatch")]
    BadMagic,
    #[error("unsupported snapshot version {found}")]
    UnsupportedVersion { found: u16 },
    #[error("component CRC mismatch (local={local}, snapshot={remote})")]
    ComponentCrcMismatch { local: u32, remote: u32 },
    #[error("component table count mismatch (local={local}, snapshot={remote})")]
    ComponentCountMismatch { local: usize, remote: usize },
    #[error(
        "component `{type_name}` layout mismatch for {field}: expected {expected}, found {found}"
    )]
    ComponentLayoutMismatch {
        type_name: String,
        field: &'static str,
        expected: u32,
        found: u32,
    },
    #[error("component `{type_name}` index mismatch (expected {expected}, found {found})")]
    ComponentIndexMismatch {
        type_name: String,
        expected: u16,
        found: u16,
    },
    #[error("component type name `{type_name}` exceeds supported length")]
    TypeNameTooLong { type_name: String },
    #[error("snapshot truncated")]
    Truncated,
    #[error("snapshot contains trailing bytes")]
    TrailingBytes,
    #[error("failed to decode snapshot string: {reason}")]
    Utf8 { reason: String },
}

/// Structural diff between two snapshots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Whether any difference was detected.
    pub changed: bool,
    /// Metadata delta (ticks, seeds, CRCs, component table).
    pub meta: SnapshotMetaDiff,
    /// Entities present only in snapshot `b`.
    pub added_entities: Vec<u64>,
    /// Entities present only in snapshot `a`.
    pub removed_entities: Vec<u64>,
    /// Entities whose component blobs differ between snapshots.
    pub entity_diffs: Vec<EntityDiff>,
    /// Human-readable component names keyed by snapshot component ID.
    pub component_names: HashMap<SnapshotComponentId, String>,
    /// Errors encountered while parsing either snapshot. Non-empty implies `changed = true`.
    pub errors: Vec<String>,
}

impl SnapshotDiff {
    fn mark_changed_if(&mut self, condition: bool) {
        if condition {
            self.changed = true;
        }
    }
}

/// Metadata comparisons captured during snapshot differencing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotMetaDiff {
    pub tick_a: u64,
    pub tick_b: u64,
    pub seed_a: u64,
    pub seed_b: u64,
    pub map_crc_a: u32,
    pub map_crc_b: u32,
    pub component_crc_a: u32,
    pub component_crc_b: u32,
    pub component_table_changed: bool,
}

impl SnapshotMetaDiff {
    fn has_changes(&self) -> bool {
        self.tick_a != self.tick_b
            || self.seed_a != self.seed_b
            || self.map_crc_a != self.map_crc_b
            || self.component_crc_a != self.component_crc_b
            || self.component_table_changed
    }
}

/// Per-entity component differences.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntityDiff {
    pub sim_id: u64,
    pub added_components: Vec<SnapshotComponentId>,
    pub removed_components: Vec<SnapshotComponentId>,
    pub changed_components: Vec<SnapshotComponentId>,
}

/// Buffer used by the snapshot layer. The arena allows reuse when taking
/// consecutive snapshots.
#[derive(Resource, Default)]
pub struct SnapshotArena {
    buffer: Vec<u8>,
}

/// Metadata surfaced by the host application (map CRC, etc.).
#[derive(Resource, Clone, Copy, Default)]
pub struct SnapshotMetadata {
    pub map_crc: u32,
}

/// Plugin that initialises snapshot resources.
pub struct SnapshotPlugin;

impl Plugin for SnapshotPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SnapshotArena>()
            .init_resource::<SnapshotMetadata>();
    }
}

/// Capture a deterministic snapshot of the world.
pub fn take_snapshot(world: &mut World) -> Result<(SnapshotMeta, Vec<u8>), SnapshotError> {
    let tick = *world.resource::<SimTick>();
    let seed = world
        .get_resource::<RngSeed>()
        .copied()
        .unwrap_or_default()
        .0;
    let map_crc = world
        .get_resource::<SnapshotMetadata>()
        .copied()
        .unwrap_or_default()
        .map_crc;

    let entries: Vec<_> = {
        let registry = world
            .get_resource::<SnapshotComponentRegistry>()
            .ok_or(SnapshotError::RegistryMissing)?;
        registry.iter().cloned().collect()
    };

    let components = world.components();
    let resolved = resolve_components(&entries, &components)?;
    let component_crc = compute_component_crc(&resolved);

    let mut entity_records = gather_entities(world, &resolved)?;

    entity_records.sort_by_key(|record| record.sim_id);

    let mut writer = SnapshotWriter::new();
    writer.write_bytes(SNAPSHOT_MAGIC);
    writer.write_u16(SNAPSHOT_VERSION);
    writer.write_u64(seed);
    writer.write_u32(map_crc);
    writer.write_u32(component_crc);
    writer.write_u64(tick.0);

    writer.write_u16(u16::try_from(resolved.len()).map_err(|_| {
        SnapshotError::ComponentCountMismatch {
            local: resolved.len(),
            remote: usize::MAX,
        }
    })?);

    for component in &resolved {
        let type_name = component.entry.type_name.as_bytes();
        let name_len =
            u16::try_from(type_name.len()).map_err(|_| SnapshotError::TypeNameTooLong {
                type_name: component.entry.type_name.to_string(),
            })?;

        writer.write_u16(component.entry.id.0);
        writer.write_u16(name_len);
        writer.write_bytes(type_name);
        writer.write_u32(component.layout_size);
        writer.write_u32(component.layout_align);
        writer.write_u8(storage_type_code(component.storage_type));
    }

    writer.write_u32(u32::try_from(entity_records.len()).map_err(|_| SnapshotError::Truncated)?);

    for record in &entity_records {
        writer.write_u64(record.sim_id);
        writer.write_u16(u16::try_from(record.components.len()).map_err(|_| {
            SnapshotError::ComponentCountMismatch {
                local: record.components.len(),
                remote: usize::MAX,
            }
        })?);
        for blob in &record.components {
            writer.write_u16(blob.component_id.0);
            writer
                .write_u32(u32::try_from(blob.bytes.len()).map_err(|_| SnapshotError::Truncated)?);
            writer.write_bytes(&blob.bytes);
        }
    }

    let mut arena = world
        .get_resource_mut::<SnapshotArena>()
        .expect("snapshot arena initialised by plugin");
    let mut output = writer.into_inner();
    arena.buffer.clear();
    arena.buffer.append(&mut output);
    let bytes = arena.buffer.clone();

    Ok((
        SnapshotMeta {
            tick,
            map_crc,
            seed,
            component_crc,
        },
        bytes,
    ))
}

/// Validate a snapshot payload against the current world definitions.
pub fn load_snapshot(world: &mut World, bytes: &[u8]) -> Result<SnapshotMeta, SnapshotError> {
    let entries: Vec<_> = {
        let registry = world
            .get_resource::<SnapshotComponentRegistry>()
            .ok_or(SnapshotError::RegistryMissing)?;
        registry.iter().cloned().collect()
    };

    let components = world.components();
    let resolved = resolve_components(&entries, &components)?;
    let local_crc = compute_component_crc(&resolved);

    let mut reader = SnapshotReader::new(bytes);
    let header = reader.read_header()?;
    if header.component_crc != local_crc {
        return Err(SnapshotError::ComponentCrcMismatch {
            local: local_crc,
            remote: header.component_crc,
        });
    }

    let component_count = reader.read_u16()? as usize;
    if component_count != resolved.len() {
        return Err(SnapshotError::ComponentCountMismatch {
            local: resolved.len(),
            remote: component_count,
        });
    }

    for component in &resolved {
        let id = reader.read_u16()?;
        if id != component.entry.id.0 {
            return Err(SnapshotError::ComponentIndexMismatch {
                type_name: component.entry.type_name.to_string(),
                expected: component.entry.id.0,
                found: id,
            });
        }
        let name_len = reader.read_u16()? as usize;
        let type_name_bytes = reader.read_bytes(name_len)?;
        let type_name =
            std::str::from_utf8(type_name_bytes).map_err(|err| SnapshotError::Utf8 {
                reason: err.to_string(),
            })?;
        if type_name != component.entry.type_name {
            return Err(SnapshotError::ComponentLayoutMismatch {
                type_name: component.entry.type_name.to_string(),
                field: "type_name",
                expected: component.entry.type_name.len() as u32,
                found: type_name_bytes.len() as u32,
            });
        }
        let layout_size = reader.read_u32()?;
        if layout_size != component.layout_size {
            return Err(SnapshotError::ComponentLayoutMismatch {
                type_name: component.entry.type_name.to_string(),
                field: "size",
                expected: component.layout_size,
                found: layout_size,
            });
        }
        let layout_align = reader.read_u32()?;
        if layout_align != component.layout_align {
            return Err(SnapshotError::ComponentLayoutMismatch {
                type_name: component.entry.type_name.to_string(),
                field: "align",
                expected: component.layout_align,
                found: layout_align,
            });
        }
        let storage = reader.read_u8()?;
        if storage != storage_type_code(component.storage_type) {
            return Err(SnapshotError::ComponentLayoutMismatch {
                type_name: component.entry.type_name.to_string(),
                field: "storage_type",
                expected: storage_type_code(component.storage_type) as u32,
                found: storage as u32,
            });
        }
    }

    let component_lookup: HashMap<SnapshotComponentId, SnapshotComponentEntry> = resolved
        .iter()
        .map(|component| (component.entry.id, component.entry.clone()))
        .collect();

    let entity_count = reader.read_u32()? as usize;
    let mut entities = Vec::with_capacity(entity_count);
    for _ in 0..entity_count {
        let sim_id = reader.read_u64()?;
        let component_len = reader.read_u16()? as usize;
        let mut components_vec = Vec::with_capacity(component_len);
        for _ in 0..component_len {
            let component_id = SnapshotComponentId(reader.read_u16()?);
            let payload_len = reader.read_u32()? as usize;
            let payload = reader.read_bytes(payload_len)?.to_vec();
            components_vec.push(ComponentBlob {
                component_id,
                bytes: payload,
            });
        }
        entities.push(EntityRecord {
            sim_id,
            components: components_vec,
        });
    }

    if reader.remaining() != 0 {
        return Err(SnapshotError::TrailingBytes);
    }

    world.clear_entities();

    let mut next_sim_id = 0u64;
    for record in &entities {
        next_sim_id = next_sim_id.max(record.sim_id.saturating_add(1));
        let entity = world.spawn_empty().id();
        world
            .entity_mut(entity)
            .insert((SimIdComponent(SimId(record.sim_id)),));
        for component in &record.components {
            let entry = component_lookup
                .get(&component.component_id)
                .ok_or_else(|| SnapshotError::ComponentNotRegistered {
                    type_name: format!("component_id {}", component.component_id.0),
                })?;
            (entry.decode)(world, entity, &component.bytes).map_err(|reason| {
                SnapshotError::ComponentDeserialize {
                    type_name: entry.type_name.to_string(),
                    reason,
                }
            })?;
        }
    }

    update_world_metadata(world, header, next_sim_id);

    Ok(SnapshotMeta {
        tick: SimTick(header.tick),
        map_crc: header.map_crc,
        seed: header.seed,
        component_crc: header.component_crc,
    })
}

/// Captures a snapshot of the provided world and writes it to disk, optionally compressing
/// the payload. Returns the captured metadata on success.
pub fn save_snapshot_to_file(
    world: &mut World,
    path: impl AsRef<Path>,
    compression: SnapshotCompression,
) -> Result<SnapshotMeta, SnapshotIoError> {
    let (meta, bytes) = take_snapshot(world)?;
    let (payload, kind) = match compression {
        SnapshotCompression::None => (bytes.clone(), SnapshotCompressionKind::None),
        SnapshotCompression::Zstd { level } => {
            let compressed = zstd_compress(&bytes, level).map_err(|err| {
                SnapshotIoError::Compression(format!("failed to compress snapshot: {err}"))
            })?;
            (compressed, SnapshotCompressionKind::Zstd)
        }
    };
    let header = SnapshotArchiveHeader {
        compression: kind,
        meta,
        uncompressed_len: bytes.len() as u64,
        compressed_len: payload.len() as u64,
    };
    write_archive(path.as_ref(), &header, &payload)?;
    Ok(meta)
}

/// Loads a snapshot archive from disk, applying an optional upgrade hook before the bytes are
/// deserialised into the provided world.
pub fn load_snapshot_from_file<F>(
    world: &mut World,
    path: impl AsRef<Path>,
    mut upgrade: Option<F>,
) -> Result<SnapshotMeta, SnapshotIoError>
where
    F: FnMut(&SnapshotArchiveHeader, &mut Vec<u8>) -> Result<(), String>,
{
    let (header, mut payload) = read_snapshot_bytes(path)?;
    if let Some(upgrader) = upgrade.as_mut() {
        upgrader(&header, &mut payload).map_err(|err| SnapshotIoError::Upgrade(err.to_string()))?;
    }
    load_snapshot(world, &payload).map_err(SnapshotIoError::from)
}

/// Reads a snapshot archive from disk and returns the header plus decompressed payload bytes.
pub fn read_snapshot_bytes(
    path: impl AsRef<Path>,
) -> Result<(SnapshotArchiveHeader, Vec<u8>), SnapshotIoError> {
    read_archive(path.as_ref())
}

/// Produce a structural diff between two snapshot blobs.
pub fn diff_snapshots(a: &[u8], b: &[u8]) -> SnapshotDiff {
    let mut diff = SnapshotDiff::default();

    let parsed_a = match parse_snapshot(a) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            diff.errors.push(format!("snapshot A: {err}"));
            diff.changed = true;
            return diff;
        }
    };

    let parsed_b = match parse_snapshot(b) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            diff.errors.push(format!("snapshot B: {err}"));
            diff.changed = true;
            return diff;
        }
    };

    diff.meta.tick_a = parsed_a.header.tick;
    diff.meta.tick_b = parsed_b.header.tick;
    diff.meta.seed_a = parsed_a.header.seed;
    diff.meta.seed_b = parsed_b.header.seed;
    diff.meta.map_crc_a = parsed_a.header.map_crc;
    diff.meta.map_crc_b = parsed_b.header.map_crc;
    diff.meta.component_crc_a = parsed_a.header.component_crc;
    diff.meta.component_crc_b = parsed_b.header.component_crc;
    diff.meta.component_table_changed = component_table_signature(&parsed_a.components)
        != component_table_signature(&parsed_b.components);

    diff.mark_changed_if(diff.meta.has_changes());

    diff.component_names = collect_component_names(&parsed_a.components, &parsed_b.components);

    let map_a = entity_component_map(&parsed_a.entities);
    let map_b = entity_component_map(&parsed_b.entities);

    let keys_a: BTreeSet<_> = map_a.keys().copied().collect();
    let keys_b: BTreeSet<_> = map_b.keys().copied().collect();

    diff.added_entities = keys_b.difference(&keys_a).copied().collect();
    diff.removed_entities = keys_a.difference(&keys_b).copied().collect();

    for sim_id in keys_a.intersection(&keys_b) {
        let comps_a = &map_a[sim_id];
        let comps_b = &map_b[sim_id];
        let mut entity_diff = EntityDiff {
            sim_id: *sim_id,
            added_components: Vec::new(),
            removed_components: Vec::new(),
            changed_components: Vec::new(),
        };

        for component_id in comps_b.keys() {
            if !comps_a.contains_key(component_id) {
                entity_diff.added_components.push(*component_id);
            }
        }
        for component_id in comps_a.keys() {
            if !comps_b.contains_key(component_id) {
                entity_diff.removed_components.push(*component_id);
            }
        }
        for (component_id, bytes_b) in comps_b {
            if let Some(bytes_a) = comps_a.get(component_id) {
                if bytes_a != bytes_b {
                    entity_diff.changed_components.push(*component_id);
                }
            }
        }

        if !entity_diff.added_components.is_empty()
            || !entity_diff.removed_components.is_empty()
            || !entity_diff.changed_components.is_empty()
        {
            diff.entity_diffs.push(entity_diff);
        }
    }

    diff.mark_changed_if(!diff.added_entities.is_empty());
    diff.mark_changed_if(!diff.removed_entities.is_empty());
    diff.mark_changed_if(!diff.entity_diffs.is_empty());

    diff
}

fn update_world_metadata(world: &mut World, header: SnapshotHeader, next_sim_id: u64) {
    if let Some(mut tick_res) = world.get_resource_mut::<SimTick>() {
        *tick_res = SimTick(header.tick);
    } else {
        world.insert_resource(SimTick(header.tick));
    }

    if let Some(mut seed_res) = world.get_resource_mut::<RngSeed>() {
        *seed_res = RngSeed(header.seed);
    } else {
        world.insert_resource(RngSeed(header.seed));
    }

    if let Some(mut rng) = world.get_resource_mut::<DeterministicRng>() {
        rng.reseed(header.seed);
    }

    if let Some(mut meta) = world.get_resource_mut::<SnapshotMetadata>() {
        meta.map_crc = header.map_crc;
    } else {
        world.insert_resource(SnapshotMetadata {
            map_crc: header.map_crc,
        });
    }

    if let Some(allocator) = world.get_resource::<SimIdAllocator>() {
        allocator.set_next(next_sim_id);
    }
}

/// Upgrades an older snapshot payload in-place to the current format (no-op for v1).
pub fn upgrade_snapshot_in_place(bytes: &mut [u8]) -> Result<(), SnapshotError> {
    parse_snapshot(bytes)?;
    Ok(())
}

struct ResolvedComponent {
    entry: SnapshotComponentEntry,
    _component_id: ComponentId,
    layout_size: u32,
    layout_align: u32,
    storage_type: StorageType,
}

#[derive(Clone)]
struct ComponentBlob {
    component_id: SnapshotComponentId,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct EntityRecord {
    sim_id: u64,
    components: Vec<ComponentBlob>,
}

#[derive(Clone, Copy)]
struct SnapshotHeader {
    seed: u64,
    map_crc: u32,
    component_crc: u32,
    tick: u64,
}

fn collect_component_names(
    a: &[ParsedComponent],
    b: &[ParsedComponent],
) -> HashMap<SnapshotComponentId, String> {
    let mut map = HashMap::new();
    for component in a {
        map.entry(component.id)
            .or_insert_with(|| component.type_name.clone());
    }
    for component in b {
        map.entry(component.id)
            .or_insert_with(|| component.type_name.clone());
    }
    map
}

fn component_table_signature(components: &[ParsedComponent]) -> Vec<(u16, u32, u32, u8, String)> {
    let mut data: Vec<_> = components
        .iter()
        .map(|component| {
            (
                component.id.0,
                component.layout_size,
                component.layout_align,
                component.storage_type,
                component.type_name.clone(),
            )
        })
        .collect();
    data.sort_by_key(|entry| entry.0);
    data
}

fn entity_component_map(
    records: &[EntityRecord],
) -> BTreeMap<u64, BTreeMap<SnapshotComponentId, Vec<u8>>> {
    let mut entities = BTreeMap::new();
    for record in records {
        let mut components = BTreeMap::new();
        for blob in &record.components {
            components.insert(blob.component_id, blob.bytes.clone());
        }
        entities.insert(record.sim_id, components);
    }
    entities
}

fn write_archive(
    path: &Path,
    header: &SnapshotArchiveHeader,
    payload: &[u8],
) -> Result<(), SnapshotIoError> {
    let mut file = File::create(path)?;
    file.write_all(SNAPSHOT_ARCHIVE_MAGIC)?;
    file.write_all(&SNAPSHOT_ARCHIVE_VERSION.to_le_bytes())?;
    file.write_all(&[header.compression.to_code()])?;
    file.write_all(&[0])?;
    file.write_all(&header.uncompressed_len.to_le_bytes())?;
    file.write_all(&header.compressed_len.to_le_bytes())?;
    file.write_all(&header.meta.tick.0.to_le_bytes())?;
    file.write_all(&header.meta.map_crc.to_le_bytes())?;
    file.write_all(&header.meta.seed.to_le_bytes())?;
    file.write_all(&header.meta.component_crc.to_le_bytes())?;
    file.write_all(payload)?;
    Ok(())
}

fn read_archive(path: &Path) -> Result<(SnapshotArchiveHeader, Vec<u8>), SnapshotIoError> {
    let mut file = File::open(path)?;
    let mut header_bytes = [0u8; SNAPSHOT_ARCHIVE_HEADER_SIZE];
    file.read_exact(&mut header_bytes)?;
    if header_bytes[..4] != SNAPSHOT_ARCHIVE_MAGIC[..] {
        return Err(SnapshotIoError::InvalidArchive(
            "snapshot archive magic mismatch".into(),
        ));
    }
    let version = u16::from_le_bytes(header_bytes[4..6].try_into().unwrap());
    if version != SNAPSHOT_ARCHIVE_VERSION {
        return Err(SnapshotIoError::InvalidArchive(format!(
            "unsupported snapshot archive version {version}"
        )));
    }
    let compression = SnapshotCompressionKind::from_code(header_bytes[6])?;
    let uncompressed_len = u64::from_le_bytes(header_bytes[8..16].try_into().expect("u64 bytes"));
    let compressed_len = u64::from_le_bytes(header_bytes[16..24].try_into().expect("u64 bytes"));
    let tick = u64::from_le_bytes(header_bytes[24..32].try_into().expect("u64 bytes"));
    let map_crc = u32::from_le_bytes(header_bytes[32..36].try_into().expect("u32 bytes"));
    let seed = u64::from_le_bytes(header_bytes[36..44].try_into().expect("u64 bytes"));
    let component_crc = u32::from_le_bytes(header_bytes[44..48].try_into().expect("u32 bytes"));
    let mut payload = vec![0u8; compressed_len as usize];
    file.read_exact(&mut payload)?;
    let payload = match compression {
        SnapshotCompressionKind::None => payload,
        SnapshotCompressionKind::Zstd => zstd_decompress(&payload, uncompressed_len as usize)
            .map_err(|err| SnapshotIoError::Compression(err.to_string()))?,
    };
    if payload.len() as u64 != uncompressed_len {
        return Err(SnapshotIoError::InvalidArchive(format!(
            "payload length mismatch (expected {}, found {})",
            uncompressed_len,
            payload.len()
        )));
    }
    let header = SnapshotArchiveHeader {
        compression,
        meta: SnapshotMeta {
            tick: SimTick(tick),
            map_crc,
            seed,
            component_crc,
        },
        uncompressed_len,
        compressed_len,
    };
    Ok((header, payload))
}

struct ParsedSnapshot {
    header: SnapshotHeader,
    components: Vec<ParsedComponent>,
    entities: Vec<EntityRecord>,
}

struct ParsedComponent {
    id: SnapshotComponentId,
    type_name: String,
    layout_size: u32,
    layout_align: u32,
    storage_type: u8,
}

fn parse_snapshot(bytes: &[u8]) -> Result<ParsedSnapshot, SnapshotError> {
    let mut reader = SnapshotReader::new(bytes);
    let header = reader.read_header()?;
    let component_count = reader.read_u16()? as usize;
    let mut components = Vec::with_capacity(component_count);
    for _ in 0..component_count {
        let id = SnapshotComponentId(reader.read_u16()?);
        let name_len = reader.read_u16()? as usize;
        let name_bytes = reader.read_bytes(name_len)?;
        let type_name = std::str::from_utf8(name_bytes).map_err(|err| SnapshotError::Utf8 {
            reason: err.to_string(),
        })?;
        let layout_size = reader.read_u32()?;
        let layout_align = reader.read_u32()?;
        let storage_type = reader.read_u8()?;
        components.push(ParsedComponent {
            id,
            type_name: type_name.to_string(),
            layout_size,
            layout_align,
            storage_type,
        });
    }

    let entity_count = reader.read_u32()? as usize;
    let mut entities = Vec::with_capacity(entity_count);
    for _ in 0..entity_count {
        let sim_id = reader.read_u64()?;
        let component_len = reader.read_u16()? as usize;
        let mut components_vec = Vec::with_capacity(component_len);
        for _ in 0..component_len {
            let component_id = SnapshotComponentId(reader.read_u16()?);
            let payload_len = reader.read_u32()? as usize;
            let payload = reader.read_bytes(payload_len)?.to_vec();
            components_vec.push(ComponentBlob {
                component_id,
                bytes: payload,
            });
        }
        entities.push(EntityRecord {
            sim_id,
            components: components_vec,
        });
    }

    if reader.remaining() != 0 {
        return Err(SnapshotError::TrailingBytes);
    }

    Ok(ParsedSnapshot {
        header,
        components,
        entities,
    })
}

struct SnapshotWriter {
    bytes: Vec<u8>,
}

impl SnapshotWriter {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn write_bytes(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }

    fn write_u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn write_u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn into_inner(self) -> Vec<u8> {
        self.bytes
    }
}

struct SnapshotReader<'a> {
    bytes: &'a [u8],
    cursor: usize,
}

impl<'a> SnapshotReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, cursor: 0 }
    }

    fn read_header(&mut self) -> Result<SnapshotHeader, SnapshotError> {
        let magic = self.read_array::<4>()?;
        if magic != *SNAPSHOT_MAGIC {
            return Err(SnapshotError::BadMagic);
        }
        let version = self.read_u16()?;
        if version != SNAPSHOT_VERSION {
            return Err(SnapshotError::UnsupportedVersion { found: version });
        }
        let seed = self.read_u64()?;
        let map_crc = self.read_u32()?;
        let component_crc = self.read_u32()?;
        let tick = self.read_u64()?;
        Ok(SnapshotHeader {
            seed,
            map_crc,
            component_crc,
            tick,
        })
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], SnapshotError> {
        if self.cursor + N > self.bytes.len() {
            return Err(SnapshotError::Truncated);
        }
        let slice = &self.bytes[self.cursor..self.cursor + N];
        self.cursor += N;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], SnapshotError> {
        if self.cursor + len > self.bytes.len() {
            return Err(SnapshotError::Truncated);
        }
        let slice = &self.bytes[self.cursor..self.cursor + len];
        self.cursor += len;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, SnapshotError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, SnapshotError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, SnapshotError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, SnapshotError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.cursor
    }
}

fn resolve_components(
    entries: &[SnapshotComponentEntry],
    components: &Components,
) -> Result<Vec<ResolvedComponent>, SnapshotError> {
    let mut resolved = Vec::with_capacity(entries.len());
    for entry in entries {
        let component_id = components.get_id(entry.type_id).ok_or_else(|| {
            SnapshotError::ComponentNotRegistered {
                type_name: entry.type_name.to_string(),
            }
        })?;
        let info = components.get_info(component_id).ok_or_else(|| {
            SnapshotError::ComponentNotRegistered {
                type_name: entry.type_name.to_string(),
            }
        })?;
        let layout = info.layout();
        let layout_size =
            u32::try_from(layout.size()).map_err(|_| SnapshotError::ComponentLayoutMismatch {
                type_name: entry.type_name.to_string(),
                field: "size",
                expected: u32::MAX,
                found: u32::MAX,
            })?;
        let layout_align =
            u32::try_from(layout.align()).map_err(|_| SnapshotError::ComponentLayoutMismatch {
                type_name: entry.type_name.to_string(),
                field: "align",
                expected: u32::MAX,
                found: u32::MAX,
            })?;
        resolved.push(ResolvedComponent {
            entry: entry.clone(),
            _component_id: component_id,
            layout_size,
            layout_align,
            storage_type: info.storage_type(),
        });
    }
    Ok(resolved)
}

fn gather_entities(
    world: &mut World,
    components: &[ResolvedComponent],
) -> Result<Vec<EntityRecord>, SnapshotError> {
    let mut query = world.query::<(Entity, &SimIdComponent)>();
    let mut records = Vec::new();
    for (entity, sim_id) in query.iter(world) {
        let mut blobs = Vec::new();
        for component in components {
            match (component.entry.encode)(world, entity) {
                Ok(Some(bytes)) => blobs.push(ComponentBlob {
                    component_id: component.entry.id,
                    bytes,
                }),
                Ok(None) => {}
                Err(reason) => {
                    return Err(SnapshotError::ComponentSerialize {
                        type_name: component.entry.type_name.to_string(),
                        reason,
                    })
                }
            }
        }
        records.push(EntityRecord {
            sim_id: sim_id.0 .0,
            components: blobs,
        });
    }
    Ok(records)
}

fn compute_component_crc(components: &[ResolvedComponent]) -> u32 {
    let mut hasher = Hasher::new();
    for component in components {
        hasher.update(&component.entry.id.0.to_le_bytes());
        hasher.update(&component.layout_size.to_le_bytes());
        hasher.update(&component.layout_align.to_le_bytes());
        hasher.update(&[storage_type_code(component.storage_type)]);
        hasher.update(component.entry.type_name.as_bytes());
    }
    hasher.finalize()
}

fn storage_type_code(storage: StorageType) -> u8 {
    match storage {
        StorageType::Table => 0,
        StorageType::SparseSet => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::component::Component;
    use frontide_core::{
        register_snapshot_component, rng::RngSeed, SimId, SimIdAllocator, SimIdComponent, SimTick,
    };
    use serde::{Deserialize, Serialize};
    use tempfile::NamedTempFile;

    #[derive(Component, Serialize, Deserialize, Debug, PartialEq)]
    struct TestComponent {
        value: u32,
    }

    #[test]
    fn snapshot_roundtrip_validates_header() {
        let mut app = App::new();
        app.insert_resource(SimTick(12));
        app.insert_resource(RngSeed(42));
        app.insert_resource(SnapshotMetadata {
            map_crc: 0xDEADBEEF,
        });
        app.add_plugins(SnapshotPlugin);
        register_snapshot_component::<TestComponent>(&mut app);

        let mut world = app.world_mut();
        world
            .spawn(TestComponent { value: 99 })
            .insert(SimIdComponent(SimId(5)));

        let (meta, bytes) = take_snapshot(&mut world).expect("snapshot");
        assert_eq!(meta.tick, SimTick(12));
        assert_eq!(meta.map_crc, 0xDEADBEEF);
        assert_eq!(meta.seed, 42);

        world.clear_entities();

        let loaded = load_snapshot(&mut world, &bytes).expect("load snapshot");
        assert_eq!(loaded.component_crc, meta.component_crc);
        assert_eq!(loaded.map_crc, meta.map_crc);
        assert_eq!(loaded.seed, meta.seed);
        assert_eq!(loaded.tick, meta.tick);

        let mut query = world.query::<(&SimIdComponent, &TestComponent)>();
        let mut results: Vec<_> = query.iter(&world).collect();
        assert_eq!(results.len(), 1);
        let (sim_id, component) = results.pop().unwrap();
        assert_eq!(sim_id.0, SimId(5));
        assert_eq!(component.value, 99);

        assert_eq!(*world.resource::<SimTick>(), loaded.tick);
        assert_eq!(world.resource::<RngSeed>().0, loaded.seed);
        assert_eq!(world.resource::<SnapshotMetadata>().map_crc, loaded.map_crc);
    }

    #[derive(Component, Serialize, Deserialize, Debug, PartialEq)]
    struct DiffFoo(u32);

    #[derive(Component, Serialize, Deserialize, Debug, PartialEq)]
    struct DiffBar(bool);

    fn boot_diff_app() -> App {
        let mut app = App::new();
        app.add_plugins(SnapshotPlugin);
        register_snapshot_component::<DiffFoo>(&mut app);
        register_snapshot_component::<DiffBar>(&mut app);
        {
            let world = app.world_mut();
            world.insert_resource(SimTick(0));
            world.insert_resource(RngSeed(123));
            world.insert_resource(SimIdAllocator::default());
            world.insert_resource(SnapshotMetadata::default());
            world.spawn(DiffFoo(0)).despawn();
            world.spawn(DiffBar(false)).despawn();
        }
        app
    }

    #[test]
    fn diff_reports_component_changes() {
        let mut app = boot_diff_app();
        let entity = {
            let world = app.world_mut();
            world.spawn((SimIdComponent(SimId(10)), DiffFoo(1u32))).id()
        };
        let (_, snap_a) = take_snapshot(app.world_mut()).expect("snapshot a");

        {
            let world = app.world_mut();
            world.entity_mut(entity).insert(DiffFoo(9));
            *world.resource_mut::<SimTick>() = SimTick(5);
        }
        let (_, snap_b) = take_snapshot(app.world_mut()).expect("snapshot b");

        let diff = diff_snapshots(&snap_a, &snap_b);
        assert!(diff.changed);
        assert_eq!(diff.added_entities.len(), 0);
        assert_eq!(diff.removed_entities.len(), 0);
        assert_eq!(diff.entity_diffs.len(), 1);

        let registry = app
            .world()
            .get_resource::<SnapshotComponentRegistry>()
            .unwrap();
        let foo_id = registry.lookup::<DiffFoo>().unwrap();

        assert_eq!(diff.entity_diffs[0].changed_components, vec![foo_id]);
        assert!(diff.meta.has_changes());
    }

    #[test]
    fn upgrade_snapshot_rejects_invalid_header() {
        let mut app = boot_diff_app();
        {
            let world = app.world_mut();
            world.spawn((SimIdComponent(SimId(2)), DiffBar(true)));
        }
        let (_, mut bytes) = take_snapshot(app.world_mut()).expect("snapshot");
        upgrade_snapshot_in_place(&mut bytes).expect("valid snapshot");

        bytes[4] = 0xFF;
        bytes[5] = 0x7F;
        assert!(upgrade_snapshot_in_place(&mut bytes).is_err());
    }

    #[test]
    fn snapshot_archive_roundtrip_without_compression() {
        let mut app = App::new();
        app.insert_resource(SimTick(9));
        app.insert_resource(RngSeed(7));
        app.add_plugins(SnapshotPlugin);
        register_snapshot_component::<DiffFoo>(&mut app);
        {
            let world = app.world_mut();
            world.insert_resource(SnapshotMetadata::default());
            let _ = world.spawn((SimIdComponent(SimId(1)), DiffFoo(42))).id();
        }

        let temp = NamedTempFile::new().expect("temp file");
        save_snapshot_to_file(app.world_mut(), temp.path(), SnapshotCompression::None)
            .expect("save snapshot");

        {
            let world = app.world_mut();
            let mut query = world.query::<&mut DiffFoo>();
            for mut foo in query.iter_mut(world) {
                foo.0 = 0;
            }
        }

        load_snapshot_from_file(
            app.world_mut(),
            temp.path(),
            None::<fn(&SnapshotArchiveHeader, &mut Vec<u8>) -> Result<(), String>>,
        )
        .expect("load snapshot");

        let world = app.world_mut();
        let mut query = world.query::<&DiffFoo>();
        let foo = query.single(&world);
        assert_eq!(foo.0, 42);
    }

    #[test]
    fn snapshot_archive_roundtrip_with_zstd() {
        let mut app = boot_diff_app();
        {
            let world = app.world_mut();
            let _ = world.spawn((SimIdComponent(SimId(3)), DiffBar(true))).id();
        }
        let temp = NamedTempFile::new().expect("temp file");
        save_snapshot_to_file(
            app.world_mut(),
            temp.path(),
            SnapshotCompression::Zstd { level: 0 },
        )
        .expect("saved snapshot");
        {
            let world = app.world_mut();
            world.clear_entities();
        }
        load_snapshot_from_file(
            app.world_mut(),
            temp.path(),
            None::<fn(&SnapshotArchiveHeader, &mut Vec<u8>) -> Result<(), String>>,
        )
        .expect("load snapshot");

        let world = app.world_mut();
        let mut query = world.query::<&DiffBar>();
        let bar = query.single(&world);
        assert!(bar.0);
    }

    #[test]
    fn snapshot_upgrade_hook_invoked() {
        let mut app = boot_diff_app();
        {
            let world = app.world_mut();
            let _ = world.spawn((SimIdComponent(SimId(11)), DiffFoo(16))).id();
        }
        let temp = NamedTempFile::new().expect("temp file");
        save_snapshot_to_file(
            app.world_mut(),
            temp.path(),
            SnapshotCompression::Zstd { level: 3 },
        )
        .expect("saved snapshot");

        let mut invoked = false;
        {
            let mut upgrade = |header: &SnapshotArchiveHeader, _bytes: &mut Vec<u8>| {
                invoked = true;
                assert_eq!(header.meta.tick, SimTick(0));
                Ok(())
            };
            load_snapshot_from_file(app.world_mut(), temp.path(), Some(&mut upgrade))
                .expect("load snapshot with upgrade");
        }
        assert!(invoked);
    }

    #[test]
    fn read_snapshot_bytes_exposes_header() {
        let mut app = boot_diff_app();
        {
            let world = app.world_mut();
            let _ = world.spawn((SimIdComponent(SimId(7)), DiffFoo(64))).id();
        }
        let temp = NamedTempFile::new().expect("temp file");
        let meta = save_snapshot_to_file(
            app.world_mut(),
            temp.path(),
            SnapshotCompression::Zstd { level: 5 },
        )
        .expect("saved snapshot");
        let (header, bytes) =
            read_snapshot_bytes(temp.path()).expect("read snapshot archive bytes");
        assert_eq!(header.meta.tick, meta.tick);
        assert!(!bytes.is_empty());
    }
}

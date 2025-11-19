use bevy_ecs::entity::Entity;
use bevy_ecs::world::World;

/// Deterministic writer that serialises primitive values into a `blake3` hasher.
pub struct SnapshotHasher {
    hasher: blake3::Hasher,
}

impl SnapshotHasher {
    /// Create a new snapshot hasher.
    pub fn new() -> Self {
        Self {
            hasher: blake3::Hasher::new(),
        }
    }

    /// Append raw bytes into the hash.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
    }

    /// Append a boolean (as 0/1 byte).
    pub fn write_bool(&mut self, value: bool) {
        self.write_u8(value as u8);
    }

    /// Append an `u8` value.
    pub fn write_u8(&mut self, value: u8) {
        self.hasher.update(&[value]);
    }

    /// Append an `i8` value.
    pub fn write_i8(&mut self, value: i8) {
        self.write_u8(value as u8);
    }

    /// Append an `u16` value in little-endian order.
    pub fn write_u16(&mut self, value: u16) {
        self.hasher.update(&value.to_le_bytes());
    }

    /// Append an `i16` value in little-endian order.
    pub fn write_i16(&mut self, value: i16) {
        self.hasher.update(&value.to_le_bytes());
    }

    /// Append an `u32` value in little-endian order.
    pub fn write_u32(&mut self, value: u32) {
        self.hasher.update(&value.to_le_bytes());
    }

    /// Append an `i32` value in little-endian order.
    pub fn write_i32(&mut self, value: i32) {
        self.hasher.update(&value.to_le_bytes());
    }

    /// Append an `u64` value in little-endian order.
    pub fn write_u64(&mut self, value: u64) {
        self.hasher.update(&value.to_le_bytes());
    }

    /// Append an `i64` value in little-endian order.
    pub fn write_i64(&mut self, value: i64) {
        self.hasher.update(&value.to_le_bytes());
    }

    /// Append an `f32` value using its IEEE754 representation.
    pub fn write_f32(&mut self, value: f32) {
        self.write_u32(value.to_bits());
    }

    /// Append an `f64` value using its IEEE754 representation.
    pub fn write_f64(&mut self, value: f64) {
        self.write_u64(value.to_bits());
    }

    /// Append the canonical representation of an `Entity`.
    pub fn write_entity(&mut self, entity: Entity) {
        self.write_u32(entity.index());
        self.write_u32(entity.generation());
    }

    /// Append an optional value, writing a presence flag before invoking the callback.
    pub fn write_option<T>(&mut self, value: Option<T>, mut f: impl FnMut(&mut Self, T))
    where
        T: Copy,
    {
        match value {
            Some(inner) => {
                self.write_bool(true);
                f(self, inner);
            }
            None => self.write_bool(false),
        }
    }

    /// Finalise the hasher and return the `blake3` hash.
    pub fn finish(self) -> blake3::Hash {
        self.hasher.finalize()
    }

    /// Finalise the hasher and return the lower 64 bits as a convenience checksum.
    pub fn finish_u64(self) -> u64 {
        let hash = self.finish();
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&hash.as_bytes()[..8]);
        u64::from_le_bytes(bytes)
    }
}

impl Default for SnapshotHasher {
    fn default() -> Self {
        Self::new()
    }
}

/// Helper to hash arbitrary data using a closure.
pub fn hash_with<F>(callback: F) -> blake3::Hash
where
    F: FnOnce(&mut SnapshotHasher),
{
    let mut hasher = SnapshotHasher::new();
    callback(&mut hasher);
    hasher.finish()
}

/// Helper to hash arbitrary data into a `u64` checksum via a closure.
pub fn hash_with_u64<F>(callback: F) -> u64
where
    F: FnOnce(&mut SnapshotHasher),
{
    let mut hasher = SnapshotHasher::new();
    callback(&mut hasher);
    hasher.finish_u64()
}

/// Convenience trait for adding snapshot information directly from a `World`.
pub trait WorldSnapshotFn: Send + Sync + 'static {
    fn write_snapshot(&self, world: &World, hasher: &mut SnapshotHasher);
}

impl<F> WorldSnapshotFn for F
where
    F: Fn(&World, &mut SnapshotHasher) + Send + Sync + 'static,
{
    fn write_snapshot(&self, world: &World, hasher: &mut SnapshotHasher) {
        (self)(world, hasher);
    }
}

/// Registry that can aggregate multiple snapshot writers before producing a final hash.
#[derive(Default)]
pub struct SnapshotRegistry {
    writers: Vec<Box<dyn WorldSnapshotFn>>,
}

impl SnapshotRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new snapshot writer.
    pub fn register<F>(&mut self, writer: F)
    where
        F: WorldSnapshotFn,
    {
        self.writers.push(Box::new(writer));
    }

    /// Hash the provided world using all registered writers.
    pub fn hash(&self, world: &World) -> blake3::Hash {
        hash_with(|hasher| {
            for writer in &self.writers {
                writer.write_snapshot(world, hasher);
            }
        })
    }

    /// Hash the provided world, returning the lower 64 bits of the digest.
    pub fn hash_u64(&self, world: &World) -> u64 {
        hash_with_u64(|hasher| {
            for writer in &self.writers {
                writer.write_snapshot(world, hasher);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_with_closure_is_deterministic() {
        let hash_a = hash_with(|hasher| {
            hasher.write_u32(42);
            hasher.write_bool(true);
            hasher.write_f32(3.14159);
        });
        let hash_b = hash_with(|hasher| {
            hasher.write_u32(42);
            hasher.write_bool(true);
            hasher.write_f32(3.14159);
        });
        assert_eq!(hash_a, hash_b);
    }

    #[test]
    fn registry_combines_writers() {
        let mut registry = SnapshotRegistry::new();
        registry.register(|_world: &World, hasher: &mut SnapshotHasher| {
            hasher.write_u32(1);
        });
        registry.register(|_world: &World, hasher: &mut SnapshotHasher| {
            hasher.write_u32(2);
        });

        let world = World::default();
        let hash = registry.hash(&world);
        let expected = hash_with(|hasher| {
            hasher.write_u32(1);
            hasher.write_u32(2);
        });
        assert_eq!(hash, expected);
    }
}

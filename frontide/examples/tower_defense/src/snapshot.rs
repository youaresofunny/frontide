use bevy::prelude::App;
use frontide_combat::{Health, WeaponSpec, WeaponState};
use frontide_core::register_snapshot_component;

use crate::components::{Creep, Position, Tower};

/// Registers all components that must appear in deterministic world snapshots.
pub(crate) fn register_snapshot_components(app: &mut App) {
    register_snapshot_component::<Position>(app);
    register_snapshot_component::<Health>(app);
    register_snapshot_component::<Creep>(app);
    register_snapshot_component::<Tower>(app);
    register_snapshot_component::<WeaponSpec>(app);
    register_snapshot_component::<WeaponState>(app);
}

use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use frontide_core::rng::DeterministicRng;
use frontide_core::{rng::RngStreamId, SimNum};

/// Systems in the combat pipeline should live in these sets to guarantee a
/// deterministic order relative to the rest of the fixed simulation schedule.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombatSet {
    ResolveWeapons,
    ApplyDamage,
}

/// Plugin that prepares combat resources used by downstream systems. Consumers
/// still need to register their own systems into the `CombatSet`s above.
#[derive(Default)]
pub struct CombatPlugin;

impl Plugin for CombatPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<DamageQueue>() {
            app.insert_resource(DamageQueue::default());
        }
        if !app.world().contains_resource::<ActiveProjectiles>() {
            app.insert_resource(ActiveProjectiles::default());
        }
    }
}

/// Different projectile representations supported by the combat runtime.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectileKind {
    /// Instant raycast / hitscan weapon. No projectile entity is spawned.
    Ray,
    /// Ballistic projectile flying at the provided `speed` with an optional
    /// `arc` factor controlling gravity-like curvature.
    Ballistic { speed: SimNum, arc: SimNum },
    /// Sustained beam lasting for `duration` ticks. Damage is applied every
    /// tick while the beam is active.
    Beam { duration: u32 },
}

impl ProjectileKind {
    pub fn is_instant(&self) -> bool {
        matches!(self, Self::Ray)
    }
}

/// Damage archetypes exposed by engine consumers. Additional variants can be
/// added as we extend the combat pipeline.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageType {
    Kinetic,
    Energy,
    True,
}

/// Secondary status effects that can accompany a damage event.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusEffect {
    DamageOverTime { amount_per_tick: i32, duration: u32 },
}

/// Result of resolving damage against a single target.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageEvent {
    pub source: Entity,
    pub target: Entity,
    pub amount: i32,
    pub damage_type: DamageType,
    pub splash_radius: Option<SimNum>,
    pub pierce: u32,
    pub status: Option<StatusEffect>,
}

impl DamageEvent {
    pub fn new(
        source: Entity,
        target: Entity,
        amount: i32,
        damage_type: DamageType,
        splash_radius: Option<SimNum>,
        pierce: u32,
        status: Option<StatusEffect>,
    ) -> Self {
        Self {
            source,
            target,
            amount,
            damage_type,
            splash_radius,
            pierce,
            status,
        }
    }
}

/// Shared queue used by weapon resolution systems to emit damage events before
/// the application stage consumes them.
#[derive(Resource, Default, Debug)]
pub struct DamageQueue {
    events: Vec<DamageEvent>,
}

impl DamageQueue {
    pub fn push(&mut self, event: DamageEvent) {
        self.events.push(event);
    }

    pub fn extend<I: IntoIterator<Item = DamageEvent>>(&mut self, iter: I) {
        self.events.extend(iter);
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn drain(&mut self) -> impl Iterator<Item = DamageEvent> + '_ {
        self.events.drain(..)
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }
}

/// Damage profile attached to a weapon. Returns the amount of damage to apply
/// and the resulting [`DamageType`] when a hit is confirmed.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DamageModel {
    /// Flat damage against a single target with deterministic RNG rolls for hit
    /// and crit checks. All rolls happen on the configured [`RngStreamId`].
    Direct {
        amount: i32,
        hit_chance: u8,
        crit_chance: u8,
        crit_bonus: i32,
        damage_type: DamageType,
        splash_radius: Option<SimNum>,
        pierce: u32,
        status: Option<StatusEffect>,
    },
}

impl DamageModel {
    pub fn resolve(&self, rng: &mut DeterministicRng, stream: RngStreamId) -> Option<DamageSample> {
        match *self {
            DamageModel::Direct {
                amount,
                hit_chance,
                crit_chance,
                crit_bonus,
                damage_type,
                splash_radius,
                pierce,
                status,
            } => {
                let hit_roll = rng.gen_range_i32(stream, 0..=99) as u8;
                if hit_roll >= hit_chance {
                    return None;
                }
                let mut total = amount;
                if crit_chance > 0 {
                    let crit_roll = rng.gen_range_i32(stream, 0..=99) as u8;
                    if crit_roll < crit_chance {
                        total = total.saturating_add(crit_bonus);
                    }
                }
                Some(DamageSample {
                    amount: total,
                    damage_type,
                    splash_radius,
                    pierce,
                    status,
                })
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageSample {
    pub amount: i32,
    pub damage_type: DamageType,
    pub splash_radius: Option<SimNum>,
    pub pierce: u32,
    pub status: Option<StatusEffect>,
}

/// Specification for a single weapon slot.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Component, Clone, Debug, PartialEq)]
pub struct WeaponSpec {
    pub cadence: u32,
    pub range: SimNum,
    pub projectile: ProjectileKind,
    pub damage_model: DamageModel,
    pub rng_stream: RngStreamId,
}

impl WeaponSpec {
    pub fn new(
        cadence: u32,
        range: SimNum,
        projectile: ProjectileKind,
        damage_model: DamageModel,
    ) -> Self {
        Self {
            cadence,
            range,
            projectile,
            damage_model,
            rng_stream: RngStreamId::Combat,
        }
    }

    pub fn with_stream(mut self, stream: RngStreamId) -> Self {
        self.rng_stream = stream;
        self
    }

    pub fn range_squared(&self) -> SimNum {
        self.range * self.range
    }
}

/// Component tracking weapon cooldown state.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct WeaponState {
    pub cooldown: u32,
}

impl WeaponState {
    pub fn is_ready(&self) -> bool {
        self.cooldown == 0
    }

    pub fn tick(&mut self) {
        if self.cooldown > 0 {
            self.cooldown -= 1;
        }
    }

    pub fn reset(&mut self, cadence: u32) {
        self.cooldown = cadence;
    }
}

/// Generic health component consumed by deterministic combat systems.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Health {
    pub hp: i32,
}

impl Health {
    pub fn is_alive(&self) -> bool {
        self.hp > 0
    }

    pub fn apply_damage(&mut self, amount: i32) {
        self.hp = (self.hp - amount).max(0);
    }
}

/// Armor values applied per-damage-type before health is reduced.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Armor {
    pub kinetic: i32,
    pub energy: i32,
    pub true_armor: i32,
}

impl Default for Armor {
    fn default() -> Self {
        Self {
            kinetic: 0,
            energy: 0,
            true_armor: 0,
        }
    }
}

impl Armor {
    pub fn mitigate(&self, amount: i32, damage_type: DamageType, pierce: u32) -> i32 {
        if amount <= 0 {
            return 0;
        }
        let pierce = pierce.min(i32::MAX as u32) as i32;
        let reduction = match damage_type {
            DamageType::Kinetic => self.kinetic.saturating_sub(pierce),
            DamageType::Energy => self.energy.saturating_sub(pierce),
            DamageType::True => self.true_armor.saturating_sub(pierce),
        };
        (amount - reduction).max(0)
    }
}

/// Outcome of attempting to fire a weapon.
#[derive(Clone, Debug, PartialEq)]
pub enum AttackResult {
    OnCooldown,
    OutOfRange,
    Miss,
    Hit(DamageEvent),
}

impl AttackResult {
    pub fn event(&self) -> Option<&DamageEvent> {
        match self {
            AttackResult::Hit(event) => Some(event),
            _ => None,
        }
    }
}

/// Attempt an instant-hit attack using the provided weapon specification and
/// state. On a successful hit, the generated [`DamageEvent`] is pushed into the
/// supplied [`DamageQueue`]. The weapon's cooldown is consumed even on a miss to
/// match RTS norms.
pub fn resolve_instant_attack(
    spec: &WeaponSpec,
    state: &mut WeaponState,
    distance_sq: SimNum,
    source: Entity,
    target: Entity,
    rng: &mut DeterministicRng,
    queue: &mut DamageQueue,
) -> AttackResult {
    if !state.is_ready() {
        return AttackResult::OnCooldown;
    }

    if distance_sq > spec.range_squared() {
        return AttackResult::OutOfRange;
    }

    state.reset(spec.cadence);

    if let Some(sample) = spec.damage_model.resolve(rng, spec.rng_stream) {
        let event = DamageEvent::new(
            source,
            target,
            sample.amount,
            sample.damage_type,
            sample.splash_radius,
            sample.pierce,
            sample.status,
        );
        queue.push(event);
        AttackResult::Hit(event)
    } else {
        AttackResult::Miss
    }
}

/// Identifier for active projectiles tracked by [`ActiveProjectiles`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProjectileId(u32);

impl ProjectileId {
    pub fn raw(self) -> u32 {
        self.0
    }
}

/// Runtime representation of projectiles that persist across ticks before
/// applying their payload.
#[derive(Clone, Debug, PartialEq)]
pub enum ActiveProjectileKind {
    Ballistic {
        remaining_ticks: u32,
        damage: i32,
        damage_type: DamageType,
        splash_radius: Option<SimNum>,
        pierce: u32,
        status: Option<StatusEffect>,
    },
    Beam {
        remaining_ticks: u32,
        damage_per_tick: i32,
        damage_type: DamageType,
        splash_radius: Option<SimNum>,
        pierce: u32,
        status: Option<StatusEffect>,
    },
}

#[derive(Clone, Debug)]
struct ActiveProjectile {
    _id: ProjectileId,
    source: Entity,
    target: Entity,
    kind: ActiveProjectileKind,
}

/// Builder returned when non-instant weapons spawn a projectile that must be
/// tracked until its payload is applied.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileSpawn {
    pub source: Entity,
    pub target: Entity,
    pub kind: ActiveProjectileKind,
}

/// Resource maintaining the set of active projectiles in-flight.
#[derive(Resource, Default, Debug)]
pub struct ActiveProjectiles {
    next_id: u32,
    projectiles: Vec<ActiveProjectile>,
}

impl ActiveProjectiles {
    pub fn spawn(&mut self, spawn: ProjectileSpawn) -> ProjectileId {
        let id = ProjectileId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        let projectile = ActiveProjectile {
            _id: id,
            source: spawn.source,
            target: spawn.target,
            kind: spawn.kind,
        };
        self.projectiles.push(projectile);
        id
    }

    pub fn len(&self) -> usize {
        self.projectiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.projectiles.is_empty()
    }

    pub fn advance_all(&mut self, queue: &mut DamageQueue) {
        self.tick(queue);
    }

    fn tick(&mut self, queue: &mut DamageQueue) {
        self.projectiles
            .retain_mut(|projectile| match &mut projectile.kind {
                ActiveProjectileKind::Ballistic {
                    remaining_ticks,
                    damage,
                    damage_type,
                    splash_radius,
                    pierce,
                    status,
                } => {
                    if *remaining_ticks > 0 {
                        *remaining_ticks -= 1;
                    }
                    if *remaining_ticks == 0 {
                        queue.push(DamageEvent::new(
                            projectile.source,
                            projectile.target,
                            *damage,
                            *damage_type,
                            *splash_radius,
                            *pierce,
                            *status,
                        ));
                        false
                    } else {
                        true
                    }
                }
                ActiveProjectileKind::Beam {
                    remaining_ticks,
                    damage_per_tick,
                    damage_type,
                    splash_radius,
                    pierce,
                    status,
                } => {
                    if *remaining_ticks > 0 {
                        queue.push(DamageEvent::new(
                            projectile.source,
                            projectile.target,
                            *damage_per_tick,
                            *damage_type,
                            *splash_radius,
                            *pierce,
                            *status,
                        ));
                        *remaining_ticks -= 1;
                    }
                    *remaining_ticks > 0
                }
            });
    }
}

/// System helper that advances all active projectiles and pushes their damage
/// into the shared queue when appropriate.
pub fn advance_projectiles(
    mut projectiles: ResMut<ActiveProjectiles>,
    mut queue: ResMut<DamageQueue>,
) {
    if projectiles.is_empty() {
        return;
    }
    projectiles.advance_all(&mut queue);
}

/// Result of attempting to fire a weapon that may spawn projectiles.
#[derive(Clone, Debug, PartialEq)]
pub enum AttackOutcome {
    OnCooldown,
    OutOfRange,
    Miss,
    Immediate(DamageEvent),
    SpawnedProjectile(ProjectileId),
}

fn compute_travel_ticks(distance_sq: SimNum, speed: SimNum) -> u32 {
    if speed <= SimNum::from_num(0) {
        return 1;
    }
    let distance = distance_sq.sqrt();
    let travel = (distance / speed).ceil();
    let ticks = travel.to_num::<i32>().max(1);
    ticks as u32
}

fn resolve_direct_damage(
    spec: &WeaponSpec,
    state: &mut WeaponState,
    rng: &mut DeterministicRng,
) -> Option<DamageSample> {
    state.reset(spec.cadence);
    spec.damage_model.resolve(rng, spec.rng_stream)
}

/// Resolve a weapon fire event for any projectile kind.
pub fn resolve_attack(
    spec: &WeaponSpec,
    state: &mut WeaponState,
    distance_sq: SimNum,
    source: Entity,
    target: Entity,
    rng: &mut DeterministicRng,
    queue: &mut DamageQueue,
    projectiles: &mut ActiveProjectiles,
) -> AttackOutcome {
    if !state.is_ready() {
        return AttackOutcome::OnCooldown;
    }

    if distance_sq > spec.range_squared() {
        return AttackOutcome::OutOfRange;
    }

    match spec.projectile {
        ProjectileKind::Ray => match spec.damage_model.resolve(rng, spec.rng_stream) {
            Some(sample) => {
                state.reset(spec.cadence);
                let event = DamageEvent::new(
                    source,
                    target,
                    sample.amount,
                    sample.damage_type,
                    sample.splash_radius,
                    sample.pierce,
                    sample.status,
                );
                queue.push(event);
                AttackOutcome::Immediate(event)
            }
            None => {
                state.reset(spec.cadence);
                AttackOutcome::Miss
            }
        },
        ProjectileKind::Ballistic { speed, .. } => match resolve_direct_damage(spec, state, rng) {
            Some(sample) => {
                let travel_ticks = compute_travel_ticks(distance_sq, speed);
                let spawn = ProjectileSpawn {
                    source,
                    target,
                    kind: ActiveProjectileKind::Ballistic {
                        remaining_ticks: travel_ticks,
                        damage: sample.amount,
                        damage_type: sample.damage_type,
                        splash_radius: sample.splash_radius,
                        pierce: sample.pierce,
                        status: sample.status,
                    },
                };
                let id = projectiles.spawn(spawn);
                AttackOutcome::SpawnedProjectile(id)
            }
            None => AttackOutcome::Miss,
        },
        ProjectileKind::Beam { duration } => match resolve_direct_damage(spec, state, rng) {
            Some(sample) => {
                let spawn = ProjectileSpawn {
                    source,
                    target,
                    kind: ActiveProjectileKind::Beam {
                        remaining_ticks: duration.max(1),
                        damage_per_tick: sample.amount,
                        damage_type: sample.damage_type,
                        splash_radius: sample.splash_radius,
                        pierce: sample.pierce,
                        status: sample.status,
                    },
                };
                let id = projectiles.spawn(spawn);
                AttackOutcome::SpawnedProjectile(id)
            }
            None => AttackOutcome::Miss,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;
    use frontide_core::rng::{DeterministicRng, RngSeed};

    fn make_spec(amount: i32, hit: u8, crit: u8, bonus: i32) -> WeaponSpec {
        WeaponSpec::new(
            30,
            SimNum::from_num(5.0),
            ProjectileKind::Ray,
            DamageModel::Direct {
                amount,
                hit_chance: hit,
                crit_chance: crit,
                crit_bonus: bonus,
                damage_type: DamageType::Kinetic,
                splash_radius: None,
                pierce: 0,
                status: None,
            },
        )
    }

    #[test]
    fn direct_hits_are_deterministic() {
        let mut spec = make_spec(8, 100, 0, 0);
        spec = spec.with_stream(RngStreamId::Combat);

        let mut queue = DamageQueue::default();
        let mut state = WeaponState::default();
        let mut rng_a = DeterministicRng::new(77);
        let mut rng_b = DeterministicRng::new(77);

        let distance_sq = SimNum::from_num(4.0);
        let result_a = resolve_instant_attack(
            &spec,
            &mut state,
            distance_sq,
            Entity::from_raw(1),
            Entity::from_raw(2),
            &mut rng_a,
            &mut queue,
        );
        assert!(matches!(result_a, AttackResult::Hit(_)));
        let stored = queue.drain().collect::<Vec<_>>();
        assert_eq!(stored.len(), 1);
        assert!(stored[0].splash_radius.is_none());
        assert_eq!(stored[0].pierce, 0);

        // Cooldown consumed, so the next attempt should be rejected until we tick it down.
        let mut dummy_queue = DamageQueue::default();
        let result_b = resolve_instant_attack(
            &spec,
            &mut state,
            distance_sq,
            Entity::from_raw(1),
            Entity::from_raw(2),
            &mut rng_b,
            &mut dummy_queue,
        );
        assert!(matches!(result_b, AttackResult::OnCooldown));
    }

    #[test]
    fn misses_consume_cooldown_without_event() {
        let spec = make_spec(6, 0, 0, 0);
        let mut state = WeaponState::default();
        let mut rng = DeterministicRng::new(13);
        let mut queue = DamageQueue::default();
        let result = resolve_instant_attack(
            &spec,
            &mut state,
            SimNum::from_num(2.0),
            Entity::from_raw(5),
            Entity::from_raw(9),
            &mut rng,
            &mut queue,
        );
        assert!(matches!(result, AttackResult::Miss));
        assert_eq!(queue.len(), 0);
        assert_eq!(state.cooldown, spec.cadence);
    }

    #[test]
    fn out_of_range_does_not_consume_cooldown() {
        let spec = make_spec(10, 100, 0, 0);
        let mut state = WeaponState::default();
        let mut rng = DeterministicRng::new(99);
        let mut queue = DamageQueue::default();
        let too_far = SimNum::from_num(64.0);
        let result = resolve_instant_attack(
            &spec,
            &mut state,
            too_far,
            Entity::from_raw(3),
            Entity::from_raw(4),
            &mut rng,
            &mut queue,
        );
        assert!(matches!(result, AttackResult::OutOfRange));
        assert_eq!(state.cooldown, 0);
        assert_eq!(queue.len(), 0);
    }

    #[test]
    fn plugin_inserts_damage_queue() {
        let mut app = App::new();
        app.insert_resource(RngSeed(1));
        app.add_plugins(CombatPlugin::default());
        app.finish();
        assert!(app.world().contains_resource::<DamageQueue>());
    }

    #[test]
    fn splash_and_pierce_metadata_propagates() {
        let splash = SimNum::from_num(3.0);
        let spec = WeaponSpec::new(
            20,
            SimNum::from_num(10.0),
            ProjectileKind::Ray,
            DamageModel::Direct {
                amount: 7,
                hit_chance: 100,
                crit_chance: 0,
                crit_bonus: 0,
                damage_type: DamageType::Energy,
                splash_radius: Some(splash),
                pierce: 2,
                status: Some(StatusEffect::DamageOverTime {
                    amount_per_tick: 1,
                    duration: 3,
                }),
            },
        );
        let mut state = WeaponState::default();
        let mut rng = DeterministicRng::new(15);
        let mut queue = DamageQueue::default();
        let result = resolve_instant_attack(
            &spec,
            &mut state,
            SimNum::from_num(4.0),
            Entity::from_raw(11),
            Entity::from_raw(12),
            &mut rng,
            &mut queue,
        );
        let event = result.event().copied().expect("hit event");
        assert_eq!(event.amount, 7);
        assert_eq!(event.splash_radius, Some(splash));
        assert_eq!(event.pierce, 2);
        assert_eq!(
            event.status,
            Some(StatusEffect::DamageOverTime {
                amount_per_tick: 1,
                duration: 3,
            })
        );
    }

    #[test]
    fn ballistic_projectile_deals_damage_after_travel() {
        let mut spec = WeaponSpec::new(
            45,
            SimNum::from_num(8.0),
            ProjectileKind::Ballistic {
                speed: SimNum::from_num(2.0),
                arc: SimNum::from_num(0.0),
            },
            DamageModel::Direct {
                amount: 5,
                hit_chance: 100,
                crit_chance: 0,
                crit_bonus: 0,
                damage_type: DamageType::Kinetic,
                splash_radius: None,
                pierce: 0,
                status: Some(StatusEffect::DamageOverTime {
                    amount_per_tick: 1,
                    duration: 2,
                }),
            },
        );
        spec = spec.with_stream(RngStreamId::Combat);

        let mut state = WeaponState::default();
        let mut rng = DeterministicRng::new(9);
        let mut queue = DamageQueue::default();
        let mut projectiles = ActiveProjectiles::default();

        let distance_sq = SimNum::from_num(18.0); // distance ≈ 4.24
        let outcome = resolve_attack(
            &spec,
            &mut state,
            distance_sq,
            Entity::from_raw(1),
            Entity::from_raw(2),
            &mut rng,
            &mut queue,
            &mut projectiles,
        );
        assert!(matches!(outcome, AttackOutcome::SpawnedProjectile(_)));
        assert!(queue.is_empty());
        assert_eq!(projectiles.len(), 1);

        let mut ticks = 0;
        while !projectiles.is_empty() {
            projectiles.advance_all(&mut queue);
            ticks += 1;
            if projectiles.is_empty() {
                break;
            }
            assert!(
                queue.is_empty(),
                "projectile resolved earlier than expected"
            );
        }
        let events: Vec<_> = queue.drain().collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].amount, 5);
        assert!(events[0].splash_radius.is_none());
        assert_eq!(events[0].pierce, 0);
        assert!(projectiles.is_empty());
        assert!(ticks >= 2);
    }

    #[test]
    fn beam_projectile_ticks_every_frame() {
        let spec = WeaponSpec::new(
            30,
            SimNum::from_num(6.0),
            ProjectileKind::Beam { duration: 3 },
            DamageModel::Direct {
                amount: 2,
                hit_chance: 100,
                crit_chance: 0,
                crit_bonus: 0,
                damage_type: DamageType::Energy,
                splash_radius: None,
                pierce: 0,
                status: None,
            },
        );

        let mut state = WeaponState::default();
        let mut rng = DeterministicRng::new(4);
        let mut queue = DamageQueue::default();
        let mut projectiles = ActiveProjectiles::default();

        let outcome = resolve_attack(
            &spec,
            &mut state,
            SimNum::from_num(9.0),
            Entity::from_raw(7),
            Entity::from_raw(8),
            &mut rng,
            &mut queue,
            &mut projectiles,
        );
        assert!(matches!(outcome, AttackOutcome::SpawnedProjectile(_)));
        assert_eq!(projectiles.len(), 1);

        for _ in 0..3 {
            projectiles.advance_all(&mut queue);
            let events: Vec<_> = queue.drain().collect();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].amount, 2);
            assert!(events[0].splash_radius.is_none());
            assert_eq!(events[0].pierce, 0);
        }
        assert!(projectiles.is_empty());
    }

    #[test]
    fn armor_reduces_damage_with_pierce() {
        let armor = Armor {
            kinetic: 5,
            energy: 2,
            true_armor: 0,
        };
        let mitigated = armor.mitigate(12, DamageType::Kinetic, 2);
        assert_eq!(mitigated, 9);
        let mitigated_energy = armor.mitigate(10, DamageType::Energy, 0);
        assert_eq!(mitigated_energy, 8);
        let true_damage = armor.mitigate(7, DamageType::True, 0);
        assert_eq!(true_damage, 7);
    }

    #[test]
    fn multiple_projectiles_resolve_in_spawn_order() {
        let mut projectiles = ActiveProjectiles::default();
        let mut queue = DamageQueue::default();

        let id_a = projectiles.spawn(ProjectileSpawn {
            source: Entity::from_raw(1),
            target: Entity::from_raw(99),
            kind: ActiveProjectileKind::Ballistic {
                remaining_ticks: 1,
                damage: 4,
                damage_type: DamageType::Kinetic,
                splash_radius: None,
                pierce: 0,
                status: None,
            },
        });
        let id_b = projectiles.spawn(ProjectileSpawn {
            source: Entity::from_raw(2),
            target: Entity::from_raw(99),
            kind: ActiveProjectileKind::Ballistic {
                remaining_ticks: 1,
                damage: 6,
                damage_type: DamageType::Energy,
                splash_radius: None,
                pierce: 1,
                status: None,
            },
        });
        assert_ne!(id_a.raw(), id_b.raw());

        projectiles.advance_all(&mut queue);
        let events: Vec<_> = queue.drain().collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].source, Entity::from_raw(1));
        assert_eq!(events[1].source, Entity::from_raw(2));
        assert_eq!(events[1].amount, 6);
        assert_eq!(events[1].pierce, 1);
    }
}

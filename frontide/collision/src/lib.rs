#![deny(clippy::all)]
#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

//! Deterministic collision detection and resolution for FRONTIDE.

use bevy_app::prelude::*;
use bevy_ecs::event::{Event, EventWriter};
use bevy_ecs::prelude::*;
use bevy_utils::hashbrown::hash_map::Entry;
use bevy_utils::HashMap;
use frontide_core::{
    ids::SimIdComponent, FixedCoreSet, FixedSimSchedule, SimId, SimNum, SimTick, SimVec2,
};
use frontide_spatial::{QueryFilter, Shape, SpatialIndex, SpatialPosition};

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CollisionSet {
    Broadphase,
    Resolve,
}

/// Plugin wiring collision systems into the fixed simulation schedule.
#[derive(Default)]
pub struct CollisionPlugin;

impl Plugin for CollisionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CollisionPairs>()
            .init_resource::<CollisionContacts>()
            .add_event::<CollisionContactEvent>()
            .configure_sets(
                FixedSimSchedule,
                (
                    CollisionSet::Broadphase.in_set(FixedCoreSet::CollisionBroadphase),
                    CollisionSet::Resolve.in_set(FixedCoreSet::CollisionResolve),
                ),
            )
            .add_systems(
                FixedSimSchedule,
                broadphase_collect.in_set(CollisionSet::Broadphase),
            )
            .add_systems(
                FixedSimSchedule,
                narrowphase_resolve.in_set(CollisionSet::Resolve),
            );
    }
}

/// Collision shape attached to an entity.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub enum Collider {
    Circle { radius: SimNum },
    Aabb { half_extents: SimVec2 },
}

impl Collider {
    #[must_use]
    pub fn circle(radius: SimNum) -> Self {
        Self::Circle { radius }
    }

    #[must_use]
    pub fn aabb(half_extents: SimVec2) -> Self {
        Self::Aabb { half_extents }
    }

    fn bounds(&self, center: SimVec2) -> Shape {
        match self {
            Self::Circle { radius } => Shape::Circle {
                center,
                radius: *radius,
            },
            Self::Aabb { half_extents } => Shape::Rect {
                center,
                half_extents: *half_extents,
            },
        }
    }
}

/// Physical body parameters controlling pushback.
#[derive(Component, Clone, Copy, Debug)]
pub struct CollisionBody {
    inv_mass: SimNum,
    can_push: bool,
    can_be_pushed: bool,
}

impl CollisionBody {
    #[must_use]
    pub fn dynamic(mass: SimNum) -> Self {
        let mass = mass.max(SimNum::from_num(0));
        let inv_mass = if mass > SimNum::from_num(0) {
            SimNum::from_num(1) / mass
        } else {
            SimNum::from_num(0)
        };
        Self {
            inv_mass,
            can_push: true,
            can_be_pushed: true,
        }
    }

    #[must_use]
    pub fn immovable() -> Self {
        Self {
            inv_mass: SimNum::from_num(0),
            can_push: true,
            can_be_pushed: false,
        }
    }

    #[must_use]
    pub fn sensor() -> Self {
        Self {
            inv_mass: SimNum::from_num(0),
            can_push: false,
            can_be_pushed: false,
        }
    }

    fn inv_mass_if_pushable(&self) -> SimNum {
        if self.can_be_pushed {
            self.inv_mass
        } else {
            SimNum::from_num(0)
        }
    }
}

/// Collision layer bitmasks.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct CollisionLayers {
    pub layer: u32,
    pub collides_with: u32,
}

impl CollisionLayers {
    #[must_use]
    pub fn new(layer: u32, collides_with: u32) -> Self {
        Self {
            layer,
            collides_with,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CollisionCandidate {
    a: Entity,
    b: Entity,
}

#[derive(Resource, Default)]
struct CollisionPairs {
    pairs: Vec<CollisionCandidate>,
}

#[derive(Clone, Debug)]
pub struct CollisionContact {
    pub a: SimId,
    pub b: SimId,
    pub normal: SimVec2,
    pub depth: SimNum,
    pub first_tick: u64,
    pub last_tick: u64,
}

#[derive(Resource, Default)]
pub struct CollisionContacts {
    map: HashMap<ContactKey, CollisionContact>,
}

impl CollisionContacts {
    #[must_use]
    pub fn snapshot(&self) -> Vec<CollisionContact> {
        let mut contacts: Vec<CollisionContact> = self.map.values().cloned().collect();
        contacts.sort_by_key(|contact| (contact.a.0, contact.b.0));
        contacts
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ContactKey {
    a: SimId,
    b: SimId,
}

/// Classification of a contact event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionEventKind {
    Begin,
    Persist,
    End,
}

/// Event emitted whenever two bodies enter, stay in, or leave contact.
#[derive(Event, Clone, Copy, Debug)]
pub struct CollisionContactEvent {
    pub a: SimId,
    pub b: SimId,
    pub normal: SimVec2,
    pub depth: SimNum,
    pub tick: u64,
    pub kind: CollisionEventKind,
}

fn broadphase_collect(
    spatial_index: Res<SpatialIndex>,
    mut pairs: ResMut<CollisionPairs>,
    colliders: Query<(
        Entity,
        &SimIdComponent,
        &Collider,
        &CollisionLayers,
        &SpatialPosition,
    )>,
) {
    pairs.pairs.clear();
    let filter = QueryFilter::default();
    for (entity, sim_id, collider, layers, position) in &colliders {
        let shape = collider.bounds(position.center);
        let candidates = spatial_index.query_area(shape, &filter);
        for other in candidates {
            if other == entity {
                continue;
            }
            let Ok((_, other_sim, _, other_layers, _)) = colliders.get(other) else {
                continue;
            };

            if !layers_should_collide(layers, other_layers) {
                continue;
            }

            let a_id = sim_id.0;
            let b_id = other_sim.0;
            if a_id.0 < b_id.0 {
                pairs.pairs.push(CollisionCandidate {
                    a: entity,
                    b: other,
                });
            }
        }
    }
}

fn layers_should_collide(a: &CollisionLayers, b: &CollisionLayers) -> bool {
    (a.collides_with & b.layer != 0) || (b.collides_with & a.layer != 0)
}

#[allow(clippy::too_many_arguments)]
fn narrowphase_resolve(
    mut pairs: ResMut<CollisionPairs>,
    mut contacts: ResMut<CollisionContacts>,
    mut events: EventWriter<CollisionContactEvent>,
    tick: Res<SimTick>,
    mut query: Query<(
        &SimIdComponent,
        &Collider,
        &CollisionBody,
        &CollisionLayers,
        &mut SpatialPosition,
    )>,
) {
    let current_tick = tick.0;

    for candidate in pairs.pairs.drain(..) {
        let Ok(
            [(sim_a, collider_a, body_a, layers_a, mut pos_a), (sim_b, collider_b, body_b, layers_b, mut pos_b)],
        ) = query.get_many_mut([candidate.a, candidate.b])
        else {
            continue;
        };

        if !layers_should_collide(layers_a, layers_b) {
            continue;
        }

        if body_a.can_push == false && body_b.can_push == false {
            continue;
        }

        if let Some(collision) = collide_shapes(collider_a, collider_b, pos_a.center, pos_b.center)
        {
            resolve_overlap(&collision, &mut pos_a, &mut pos_b, body_a, body_b);
            update_contact(
                &mut contacts.map,
                &mut events,
                sim_a.0,
                sim_b.0,
                &collision,
                current_tick,
            );
        } else {
            remove_contact(
                &mut contacts.map,
                &mut events,
                sim_a.0,
                sim_b.0,
                current_tick,
            );
        }
    }

    let stale: Vec<_> = contacts
        .map
        .iter()
        .filter_map(|(key, contact)| (contact.last_tick != current_tick).then_some((key.a, key.b)))
        .collect();
    for (a, b) in stale {
        remove_contact(&mut contacts.map, &mut events, a, b, current_tick);
    }
}

fn resolve_overlap(
    collision: &CollisionResult,
    pos_a: &mut SpatialPosition,
    pos_b: &mut SpatialPosition,
    body_a: &CollisionBody,
    body_b: &CollisionBody,
) {
    let inv_a = body_a.inv_mass_if_pushable();
    let inv_b = body_b.inv_mass_if_pushable();
    let total = inv_a + inv_b;
    if total == SimNum::from_num(0) {
        return;
    }

    let depth = collision.depth;
    let push_a = if inv_a > SimNum::from_num(0) {
        depth * (inv_a / total)
    } else {
        SimNum::from_num(0)
    };
    let push_b = if inv_b > SimNum::from_num(0) {
        depth * (inv_b / total)
    } else {
        SimNum::from_num(0)
    };

    if push_a > SimNum::from_num(0) {
        pos_a.center.x -= collision.normal.x * push_a;
        pos_a.center.y -= collision.normal.y * push_a;
    }
    if push_b > SimNum::from_num(0) {
        pos_b.center.x += collision.normal.x * push_b;
        pos_b.center.y += collision.normal.y * push_b;
    }
}

fn update_contact(
    map: &mut HashMap<ContactKey, CollisionContact>,
    events: &mut EventWriter<CollisionContactEvent>,
    sim_a: SimId,
    sim_b: SimId,
    collision: &CollisionResult,
    tick: u64,
) {
    let key = contact_key(sim_a, sim_b);
    match map.entry(key) {
        Entry::Occupied(mut entry) => {
            let contact = entry.get_mut();
            contact.normal = collision.normal;
            contact.depth = collision.depth;
            contact.last_tick = tick;
            events.send(CollisionContactEvent {
                a: contact.a,
                b: contact.b,
                normal: contact.normal,
                depth: contact.depth,
                tick,
                kind: CollisionEventKind::Persist,
            });
        }
        Entry::Vacant(entry) => {
            let contact = CollisionContact {
                a: key.a,
                b: key.b,
                normal: collision.normal,
                depth: collision.depth,
                first_tick: tick,
                last_tick: tick,
            };
            events.send(CollisionContactEvent {
                a: contact.a,
                b: contact.b,
                normal: contact.normal,
                depth: contact.depth,
                tick,
                kind: CollisionEventKind::Begin,
            });
            entry.insert(contact);
        }
    }
}

fn remove_contact(
    map: &mut HashMap<ContactKey, CollisionContact>,
    events: &mut EventWriter<CollisionContactEvent>,
    sim_a: SimId,
    sim_b: SimId,
    tick: u64,
) {
    if let Some(contact) = map.remove(&contact_key(sim_a, sim_b)) {
        events.send(CollisionContactEvent {
            a: contact.a,
            b: contact.b,
            normal: contact.normal,
            depth: contact.depth,
            tick,
            kind: CollisionEventKind::End,
        });
    }
}

fn contact_key(sim_a: SimId, sim_b: SimId) -> ContactKey {
    if sim_a.0 <= sim_b.0 {
        ContactKey { a: sim_a, b: sim_b }
    } else {
        ContactKey { a: sim_b, b: sim_a }
    }
}

struct CollisionResult {
    normal: SimVec2,
    depth: SimNum,
}

fn collide_shapes(
    a: &Collider,
    b: &Collider,
    center_a: SimVec2,
    center_b: SimVec2,
) -> Option<CollisionResult> {
    match (a, b) {
        (Collider::Circle { radius: r_a }, Collider::Circle { radius: r_b }) => {
            circle_circle(center_a, *r_a, center_b, *r_b)
        }
        (Collider::Circle { radius }, Collider::Aabb { half_extents }) => {
            circle_aabb(center_a, *radius, center_b, *half_extents).or_else(|| {
                circle_aabb(center_b, *radius, center_a, *half_extents).map(|mut res| {
                    res.normal.x = -res.normal.x;
                    res.normal.y = -res.normal.y;
                    res
                })
            })
        }
        (Collider::Aabb { half_extents }, Collider::Circle { radius }) => {
            circle_aabb(center_b, *radius, center_a, *half_extents).map(|mut res| {
                res.normal.x = -res.normal.x;
                res.normal.y = -res.normal.y;
                res
            })
        }
        (Collider::Aabb { half_extents: ha }, Collider::Aabb { half_extents: hb }) => {
            aabb_aabb(center_a, *ha, center_b, *hb)
        }
    }
}

fn circle_circle(
    center_a: SimVec2,
    radius_a: SimNum,
    center_b: SimVec2,
    radius_b: SimNum,
) -> Option<CollisionResult> {
    let dx = center_b.x - center_a.x;
    let dy = center_b.y - center_a.y;
    let distance_sq = dx * dx + dy * dy;
    let radius_sum = radius_a + radius_b;
    let radius_sq = radius_sum * radius_sum;
    if distance_sq >= radius_sq {
        return None;
    }
    let distance = distance_sq.sqrt();
    let normal = if distance > SimNum::from_num(0) {
        SimVec2::new(dx / distance, dy / distance)
    } else {
        SimVec2::new(SimNum::from_num(1), SimNum::from_num(0))
    };
    let depth = radius_sum - distance;
    Some(CollisionResult { normal, depth })
}

fn circle_aabb(
    circle_center: SimVec2,
    radius: SimNum,
    rect_center: SimVec2,
    rect_half: SimVec2,
) -> Option<CollisionResult> {
    let rel = SimVec2::new(
        circle_center.x - rect_center.x,
        circle_center.y - rect_center.y,
    );
    let clamp_x = clamp(rel.x, -rect_half.x, rect_half.x);
    let clamp_y = clamp(rel.y, -rect_half.y, rect_half.y);
    let closest = SimVec2::new(rect_center.x + clamp_x, rect_center.y + clamp_y);
    let dx = circle_center.x - closest.x;
    let dy = circle_center.y - closest.y;
    let distance_sq = dx * dx + dy * dy;
    let radius_sq = radius * radius;
    if distance_sq >= radius_sq {
        return None;
    }
    let distance = distance_sq.sqrt();
    if distance > SimNum::from_num(0) {
        let normal = SimVec2::new(dx / distance, dy / distance);
        let depth = radius - distance;
        return Some(CollisionResult { normal, depth });
    }

    let expanded_half_x = rect_half.x + radius;
    let expanded_half_y = rect_half.y + radius;
    let penetration_x = (expanded_half_x - rel.x.abs()).max(SimNum::from_num(0));
    let penetration_y = (expanded_half_y - rel.y.abs()).max(SimNum::from_num(0));
    if penetration_x <= penetration_y {
        let dir = if rel.x >= SimNum::from_num(0) {
            SimNum::from_num(-1)
        } else {
            SimNum::from_num(1)
        };
        Some(CollisionResult {
            normal: SimVec2::new(dir, SimNum::from_num(0)),
            depth: penetration_x,
        })
    } else {
        let dir = if rel.y >= SimNum::from_num(0) {
            SimNum::from_num(-1)
        } else {
            SimNum::from_num(1)
        };
        Some(CollisionResult {
            normal: SimVec2::new(SimNum::from_num(0), dir),
            depth: penetration_y,
        })
    }
}

fn aabb_aabb(
    center_a: SimVec2,
    half_a: SimVec2,
    center_b: SimVec2,
    half_b: SimVec2,
) -> Option<CollisionResult> {
    let dx = center_b.x - center_a.x;
    let overlap_x = half_a.x + half_b.x - dx.abs();
    if overlap_x <= SimNum::from_num(0) {
        return None;
    }
    let dy = center_b.y - center_a.y;
    let overlap_y = half_a.y + half_b.y - dy.abs();
    if overlap_y <= SimNum::from_num(0) {
        return None;
    }
    if overlap_x < overlap_y {
        let normal_x = if dx >= SimNum::from_num(0) {
            SimNum::from_num(1)
        } else {
            SimNum::from_num(-1)
        };
        Some(CollisionResult {
            normal: SimVec2::new(normal_x, SimNum::from_num(0)),
            depth: overlap_x,
        })
    } else {
        let normal_y = if dy >= SimNum::from_num(0) {
            SimNum::from_num(1)
        } else {
            SimNum::from_num(-1)
        };
        Some(CollisionResult {
            normal: SimVec2::new(SimNum::from_num(0), normal_y),
            depth: overlap_y,
        })
    }
}

fn clamp(value: SimNum, min: SimNum, max: SimNum) -> SimNum {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::event::Events;
    use bevy_ecs::system::SystemState;
    use bevy_ecs::world::World;
    use frontide_core::SimId;

    #[test]
    fn circle_aabb_inside_chooses_shallow_axis() {
        let circle_center = SimVec2::new(SimNum::from_num(0.5), SimNum::from_num(0.0));
        let rect_center = SimVec2::zero();
        let rect_half = SimVec2::new(SimNum::from_num(1.5), SimNum::from_num(5.0));
        let radius = SimNum::from_num(1.0);

        let result =
            circle_aabb(circle_center, radius, rect_center, rect_half).expect("collision expected");
        assert_eq!(
            result.normal,
            SimVec2::new(SimNum::from_num(-1), SimNum::from_num(0))
        );
        assert_eq!(result.depth, SimNum::from_num(2.0));
    }

    fn drain_events(world: &mut World) -> Vec<CollisionContactEvent> {
        world
            .resource_mut::<Events<CollisionContactEvent>>()
            .drain()
            .collect()
    }

    #[test]
    fn narrowphase_resolves_dynamic_against_immovable() {
        let mut world = World::default();
        world.insert_resource(SimTick(10));
        world.insert_resource(CollisionPairs::default());
        world.insert_resource(CollisionContacts::default());
        world.insert_resource(Events::<CollisionContactEvent>::default());

        let dynamic = world
            .spawn((
                SimIdComponent(SimId(1)),
                Collider::circle(SimNum::from_num(1.0)),
                CollisionBody::dynamic(SimNum::from_num(1.0)),
                CollisionLayers::new(0b1, 0b1),
                SpatialPosition::from_xy(SimNum::from_num(0.0), SimNum::from_num(0.0)),
            ))
            .id();

        let wall = world
            .spawn((
                SimIdComponent(SimId(2)),
                Collider::circle(SimNum::from_num(1.0)),
                CollisionBody::immovable(),
                CollisionLayers::new(0b1, 0b1),
                SpatialPosition::from_xy(SimNum::from_num(1.5), SimNum::from_num(0.0)),
            ))
            .id();

        let mut state = SystemState::<(
            ResMut<CollisionPairs>,
            ResMut<CollisionContacts>,
            EventWriter<CollisionContactEvent>,
            Res<SimTick>,
            Query<(
                &SimIdComponent,
                &Collider,
                &CollisionBody,
                &CollisionLayers,
                &mut SpatialPosition,
            )>,
        )>::new(&mut world);

        {
            let (mut pairs, contacts, events, tick, query) = state.get_mut(&mut world);
            pairs.pairs.push(CollisionCandidate {
                a: dynamic,
                b: wall,
            });
            narrowphase_resolve(pairs, contacts, events, tick, query);
        }

        state.apply(&mut world);

        let pos = world
            .get::<SpatialPosition>(dynamic)
            .expect("dynamic position missing");
        assert_eq!(pos.center.x, SimNum::from_num(-0.5));
        assert_eq!(pos.center.y, SimNum::from_num(0.0));

        let events = drain_events(&mut world);
        assert_eq!(events.len(), 1);
        let event = events[0];
        assert_eq!(event.kind, CollisionEventKind::Begin);
        assert_eq!(event.a, SimId(1));
        assert_eq!(event.b, SimId(2));
        assert_eq!(event.tick, 10);
        assert_eq!(
            event.normal,
            SimVec2::new(SimNum::from_num(1), SimNum::from_num(0))
        );

        let contacts = world.resource::<CollisionContacts>();
        assert_eq!(contacts.map.len(), 1);
        let contact = contacts.map.values().next().expect("contact missing");
        assert_eq!(contact.a, SimId(1));
        assert_eq!(contact.b, SimId(2));
        assert_eq!(
            contact.normal,
            SimVec2::new(SimNum::from_num(1), SimNum::from_num(0))
        );
        assert_eq!(contact.depth, SimNum::from_num(0.5));
        assert_eq!(contact.first_tick, 10);
        assert_eq!(contact.last_tick, 10);
    }

    #[test]
    fn sensor_does_not_move_but_reports_contact() {
        let mut world = World::default();
        world.insert_resource(SimTick(3));
        world.insert_resource(CollisionPairs::default());
        world.insert_resource(CollisionContacts::default());
        world.insert_resource(Events::<CollisionContactEvent>::default());

        let mover = world
            .spawn((
                SimIdComponent(SimId(4)),
                Collider::circle(SimNum::from_num(1.0)),
                CollisionBody::dynamic(SimNum::from_num(1.0)),
                CollisionLayers::new(0b10, 0b10),
                SpatialPosition::from_xy(SimNum::from_num(0.0), SimNum::from_num(0.0)),
            ))
            .id();

        let sensor_position = SimVec2::new(SimNum::from_num(1.0), SimNum::from_num(0.0));
        let sensor = world
            .spawn((
                SimIdComponent(SimId(5)),
                Collider::circle(SimNum::from_num(0.75)),
                CollisionBody::sensor(),
                CollisionLayers::new(0b10, 0b10),
                SpatialPosition::new(sensor_position),
            ))
            .id();

        let original_sensor_pos = sensor_position;

        let mut state = SystemState::<(
            ResMut<CollisionPairs>,
            ResMut<CollisionContacts>,
            EventWriter<CollisionContactEvent>,
            Res<SimTick>,
            Query<(
                &SimIdComponent,
                &Collider,
                &CollisionBody,
                &CollisionLayers,
                &mut SpatialPosition,
            )>,
        )>::new(&mut world);

        {
            let (mut pairs, contacts, events, tick, query) = state.get_mut(&mut world);
            pairs.pairs.push(CollisionCandidate {
                a: mover,
                b: sensor,
            });
            narrowphase_resolve(pairs, contacts, events, tick, query);
        }

        state.apply(&mut world);

        let mover_pos = world
            .get::<SpatialPosition>(mover)
            .expect("mover position missing");
        assert!(mover_pos.center.x < SimNum::from_num(0.0));

        let sensor_pos = world
            .get::<SpatialPosition>(sensor)
            .expect("sensor position missing");
        assert_eq!(sensor_pos.center, original_sensor_pos);

        let events = drain_events(&mut world);
        assert_eq!(events.len(), 1);
        let event = events[0];
        assert_eq!(event.kind, CollisionEventKind::Begin);
        assert_eq!(event.a, SimId(4));
        assert_eq!(event.b, SimId(5));

        let contacts = world.resource::<CollisionContacts>();
        let contact = contacts
            .map
            .values()
            .next()
            .expect("sensor contact missing");
        assert_eq!(contact.first_tick, 3);
        assert_eq!(contact.last_tick, 3);
        assert_eq!(contacts.map.len(), 1);
    }

    #[test]
    fn contacts_drop_when_not_refreshed() {
        let mut world = World::default();
        world.insert_resource(SimTick(20));
        world.insert_resource(CollisionPairs::default());
        world.insert_resource(Events::<CollisionContactEvent>::default());

        let mut contacts = CollisionContacts::default();
        let key = contact_key(SimId(7), SimId(9));
        contacts.map.insert(
            key,
            CollisionContact {
                a: key.a,
                b: key.b,
                normal: SimVec2::new(SimNum::from_num(1), SimNum::from_num(0)),
                depth: SimNum::from_num(0.5),
                first_tick: 19,
                last_tick: 19,
            },
        );
        world.insert_resource(contacts);

        let mut state = SystemState::<(
            ResMut<CollisionPairs>,
            ResMut<CollisionContacts>,
            EventWriter<CollisionContactEvent>,
            Res<SimTick>,
            Query<(
                &SimIdComponent,
                &Collider,
                &CollisionBody,
                &CollisionLayers,
                &mut SpatialPosition,
            )>,
        )>::new(&mut world);

        {
            let (pairs, contacts, events, tick, query) = state.get_mut(&mut world);
            narrowphase_resolve(pairs, contacts, events, tick, query);
        }

        state.apply(&mut world);

        let events = drain_events(&mut world);
        assert_eq!(events.len(), 1);
        let event = events[0];
        assert_eq!(event.kind, CollisionEventKind::End);
        assert_eq!(event.a, SimId(7));
        assert_eq!(event.b, SimId(9));

        let contacts = world.resource::<CollisionContacts>();
        assert!(contacts.map.is_empty(), "stale contacts should be purged");
    }

    #[test]
    fn congestion_emits_deterministic_events() {
        let mut world = World::default();
        world.insert_resource(SimTick(50));
        world.insert_resource(CollisionPairs::default());
        world.insert_resource(CollisionContacts::default());
        world.insert_resource(Events::<CollisionContactEvent>::default());

        let a = world
            .spawn((
                SimIdComponent(SimId(11)),
                Collider::circle(SimNum::from_num(1.0)),
                CollisionBody::dynamic(SimNum::from_num(1.0)),
                CollisionLayers::new(0b1, 0b1),
                SpatialPosition::from_xy(SimNum::from_num(0.0), SimNum::from_num(0.0)),
            ))
            .id();

        let b = world
            .spawn((
                SimIdComponent(SimId(12)),
                Collider::circle(SimNum::from_num(1.0)),
                CollisionBody::dynamic(SimNum::from_num(1.0)),
                CollisionLayers::new(0b1, 0b1),
                SpatialPosition::from_xy(SimNum::from_num(1.5), SimNum::from_num(0.0)),
            ))
            .id();

        let c = world
            .spawn((
                SimIdComponent(SimId(13)),
                Collider::circle(SimNum::from_num(1.0)),
                CollisionBody::dynamic(SimNum::from_num(1.0)),
                CollisionLayers::new(0b1, 0b1),
                SpatialPosition::from_xy(SimNum::from_num(3.0), SimNum::from_num(0.0)),
            ))
            .id();

        let mut state = SystemState::<(
            ResMut<CollisionPairs>,
            ResMut<CollisionContacts>,
            EventWriter<CollisionContactEvent>,
            Res<SimTick>,
            Query<(
                &SimIdComponent,
                &Collider,
                &CollisionBody,
                &CollisionLayers,
                &mut SpatialPosition,
            )>,
        )>::new(&mut world);

        {
            let (mut pairs, contacts, events, tick, query) = state.get_mut(&mut world);
            pairs.pairs.push(CollisionCandidate { a, b });
            pairs.pairs.push(CollisionCandidate { a: b, b: c });
            narrowphase_resolve(pairs, contacts, events, tick, query);
        }

        state.apply(&mut world);

        let mut events = drain_events(&mut world);
        events.sort_by_key(|evt| (evt.tick, evt.a.0, evt.b.0));
        assert_eq!(events.len(), 2);
        assert!(events
            .iter()
            .all(|evt| evt.kind == CollisionEventKind::Begin));
        assert_eq!((events[0].a, events[0].b), (SimId(11), SimId(12)));
        assert_eq!((events[1].a, events[1].b), (SimId(12), SimId(13)));
    }
}

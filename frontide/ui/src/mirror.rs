use std::any::TypeId;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use frontide_core::SimTick;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UiMirrorSet;

#[derive(Clone, Debug)]
pub struct UiMirrorInfo {
    pub name: Cow<'static, str>,
    pub last_tick: Option<u64>,
    pub lag_ticks: u32,
    pub last_duration: Option<Duration>,
}

impl UiMirrorInfo {
    fn new(name: Cow<'static, str>, lag_ticks: u32) -> Self {
        Self {
            name,
            lag_ticks,
            last_tick: None,
            last_duration: None,
        }
    }
}

pub trait UiMirror: Resource + Default + Send + Sync + 'static {
    fn mirror_name() -> Cow<'static, str> {
        Cow::Borrowed(std::any::type_name::<Self>())
    }

    fn lag_ticks() -> u32 {
        0
    }

    fn update(world: &mut World, mirror: &mut Self);
}

trait MirrorExecutor: Send + Sync {
    fn info(&self) -> &UiMirrorInfo;
    fn run(&mut self, world: &mut World);
}

struct TypedMirrorExecutor<T: UiMirror> {
    info: UiMirrorInfo,
    marker: std::marker::PhantomData<T>,
}

impl<T: UiMirror> TypedMirrorExecutor<T> {
    fn new() -> Self {
        Self {
            info: UiMirrorInfo::new(T::mirror_name(), T::lag_ticks()),
            marker: std::marker::PhantomData,
        }
    }
}

impl<T: UiMirror> MirrorExecutor for TypedMirrorExecutor<T> {
    fn info(&self) -> &UiMirrorInfo {
        &self.info
    }

    fn run(&mut self, world: &mut World) {
        if !world.contains_resource::<T>() {
            return;
        }

        let mut duration = None;
        let mut tick_value = None;

        world.resource_scope::<T, _>(|world, mut mirror| {
            let begin = Instant::now();
            T::update(world, mirror.bypass_change_detection());
            duration = Some(begin.elapsed());
            tick_value = world.get_resource::<SimTick>().map(|tick| tick.0);
        });

        if let Some(dur) = duration {
            self.info.last_duration = Some(dur);
        }
        if let Some(tick) = tick_value {
            self.info.last_tick = Some(tick);
        }
    }
}

#[derive(Resource, Default)]
pub struct UiMirrorRegistry {
    index: BTreeMap<TypeId, usize>,
    executors: Vec<Box<dyn MirrorExecutor>>,
}

impl UiMirrorRegistry {
    pub fn entry(&self, ty: TypeId) -> Option<&UiMirrorInfo> {
        self.index
            .get(&ty)
            .and_then(|&idx| self.executors.get(idx))
            .map(|exec| exec.info())
    }

    pub fn entries(&self) -> impl Iterator<Item = &UiMirrorInfo> {
        self.executors.iter().map(|exec| exec.info())
    }
}

pub trait UiMirrorAppExt {
    fn install_ui_mirror<T>(&mut self) -> &mut Self
    where
        T: UiMirror;
}

impl UiMirrorAppExt for App {
    fn install_ui_mirror<T>(&mut self) -> &mut Self
    where
        T: UiMirror,
    {
        if !self.world().contains_resource::<UiMirrorRegistry>() {
            self.init_resource::<UiMirrorRegistry>();
            self.configure_sets(Update, UiMirrorSet);
            self.add_systems(Update, drive_ui_mirrors.in_set(UiMirrorSet));
        }

        if !self.world().contains_resource::<T>() {
            self.world_mut().insert_resource(T::default());
        }

        let type_id = TypeId::of::<T>();
        let mut registry = self.world_mut().resource_mut::<UiMirrorRegistry>();
        if !registry.index.contains_key(&type_id) {
            let idx = registry.executors.len();
            registry
                .executors
                .push(Box::new(TypedMirrorExecutor::<T>::new()));
            registry.index.insert(type_id, idx);
        }

        self
    }
}

fn drive_ui_mirrors(world: &mut World) {
    let Some(mut registry) = world.get_resource_mut::<UiMirrorRegistry>() else {
        return;
    };
    let mut executors = std::mem::take(&mut registry.executors);
    drop(registry);

    for executor in executors.iter_mut() {
        executor.run(world);
    }

    let mut registry = world.resource_mut::<UiMirrorRegistry>();
    registry.executors = executors;
}

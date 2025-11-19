use std::mem;

use bevy::prelude::*;
use frontide_core::SimTick;

use crate::telemetry::TickMetrics;

pub const HUD_BASE_LAYER: f32 = 1000.0;

pub trait HudWidgetPlugin: Send + Sync + 'static {
    fn mount(&self, world: &mut World, root: Entity);
}

impl<F> HudWidgetPlugin for F
where
    F: Fn(&mut World, Entity) + Send + Sync + 'static,
{
    fn mount(&self, world: &mut World, root: Entity) {
        (self)(world, root);
    }
}

#[derive(Resource, Default)]
pub struct HudWidgetRegistry {
    plugins: Vec<Box<dyn HudWidgetPlugin>>,
    applied: bool,
}

impl HudWidgetRegistry {
    pub fn register<P>(&mut self, plugin: P)
    where
        P: HudWidgetPlugin + 'static,
    {
        self.plugins.push(Box::new(plugin));
        self.applied = false;
    }
}

pub trait HudWidgetAppExt {
    fn register_hud_widget<P>(&mut self, plugin: P) -> &mut Self
    where
        P: HudWidgetPlugin;
}

impl HudWidgetAppExt for App {
    fn register_hud_widget<P>(&mut self, plugin: P) -> &mut Self
    where
        P: HudWidgetPlugin + 'static,
    {
        if !self.world().contains_resource::<HudWidgetRegistry>() {
            self.init_resource::<HudWidgetRegistry>();
        }
        {
            let mut registry = self.world_mut().resource_mut::<HudWidgetRegistry>();
            registry.register(plugin);
        }
        self
    }
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct HudRoot(pub Entity);

#[derive(Resource, Default, Clone)]
pub struct ResourceSummary {
    pub header: Option<String>,
    pub lines: Vec<ResourceSummaryLine>,
}

impl ResourceSummary {
    pub fn clear(&mut self) {
        self.header = None;
        self.lines.clear();
    }

    pub fn set_header(&mut self, header: impl Into<String>) {
        self.header = Some(header.into());
    }

    pub fn set_lines(&mut self, lines: Vec<ResourceSummaryLine>) {
        self.lines = lines;
    }

    pub fn push_line(&mut self, line: ResourceSummaryLine) {
        self.lines.push(line);
    }
}

#[derive(Clone)]
pub struct ResourceSummaryLine {
    pub label: Option<String>,
    pub value: String,
}

impl ResourceSummaryLine {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: Some(label.into()),
            value: value.into(),
        }
    }

    pub fn value_only(value: impl Into<String>) -> Self {
        Self {
            label: None,
            value: value.into(),
        }
    }

    fn to_display(&self) -> String {
        if let Some(label) = &self.label {
            format!("{label}: {}", self.value)
        } else {
            self.value.clone()
        }
    }
}

#[derive(Component)]
struct TickText;

#[derive(Component)]
struct ResourceText;

pub struct FrontideHudPlugin {
    show_resources: bool,
    show_tick_metrics: bool,
}

impl Default for FrontideHudPlugin {
    fn default() -> Self {
        Self {
            show_resources: true,
            show_tick_metrics: true,
        }
    }
}

impl FrontideHudPlugin {
    pub fn with_resources(mut self, enabled: bool) -> Self {
        self.show_resources = enabled;
        self
    }

    pub fn with_tick_metrics(mut self, enabled: bool) -> Self {
        self.show_tick_metrics = enabled;
        self
    }
}

impl Plugin for FrontideHudPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HudWidgetRegistry>()
            .init_resource::<ResourceSummary>()
            .add_systems(Startup, setup_hud_root);

        if self.show_tick_metrics {
            app.add_systems(Update, update_tick_info);
        }

        if self.show_resources {
            app.add_systems(Update, update_resource_panel);
        }
    }
}

fn setup_hud_root(mut commands: Commands, asset_server: Res<AssetServer>) {
    let font = asset_server.load("fonts/FiraSans-Bold.ttf");

    let root = commands
        .spawn(NodeBundle {
            style: Style {
                position_type: PositionType::Absolute,
                left: Val::Px(16.0),
                top: Val::Px(16.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                ..default()
            },
            transform: Transform::from_xyz(0.0, 0.0, HUD_BASE_LAYER),
            ..default()
        })
        .id();

    let tick_entity = commands
        .spawn((
            TextBundle::from_section(
                "Tick --",
                TextStyle {
                    font: font.clone(),
                    font_size: 18.0,
                    color: Color::srgb(0.95, 0.98, 1.0),
                },
            ),
            TickText,
        ))
        .id();

    let resource_entity = commands
        .spawn((
            TextBundle::from_section(
                "Resources: --",
                TextStyle {
                    font,
                    font_size: 16.0,
                    color: Color::srgb(0.85, 0.9, 1.0),
                },
            ),
            ResourceText,
        ))
        .id();

    commands
        .entity(root)
        .push_children(&[tick_entity, resource_entity]);
    commands.insert_resource(HudRoot(root));

    commands.add(move |world: &mut World| {
        let Some(mut registry) = world.get_resource_mut::<HudWidgetRegistry>() else {
            return;
        };
        if registry.applied {
            return;
        }
        let plugins = mem::take(&mut registry.plugins);
        registry.applied = true;
        drop(registry);

        for plugin in plugins.iter() {
            plugin.mount(world, root);
        }

        if let Some(mut registry) = world.get_resource_mut::<HudWidgetRegistry>() {
            registry.plugins = plugins;
        }
    });
}

fn update_tick_info(
    mut query: Query<&mut Text, With<TickText>>,
    tick: Option<Res<SimTick>>,
    metrics: Option<Res<TickMetrics>>,
) {
    let Ok(mut text) = query.get_single_mut() else {
        return;
    };

    let tick_value = tick.map(|t| t.0).unwrap_or(0);
    if let Some(metrics) = metrics {
        let last_ms = metrics.last_delta * 1000.0;
        let avg_ms = metrics.window_average * 1000.0;
        let fps = if metrics.window_average > f32::EPSILON {
            1.0 / metrics.window_average
        } else {
            0.0
        };
        text.sections[0].value = format!(
            "Tick {tick_value} | Δt {:.2}ms avg {:.2}ms | {:.1} fps",
            last_ms, avg_ms, fps
        );
    } else {
        text.sections[0].value = format!("Tick {tick_value}");
    }
}

fn update_resource_panel(
    summary: Res<ResourceSummary>,
    mut query: Query<&mut Text, With<ResourceText>>,
) {
    let Ok(mut text) = query.get_single_mut() else {
        return;
    };

    if summary.lines.is_empty() {
        text.sections[0].value = "Resources: --".to_string();
        return;
    }

    let mut lines = Vec::with_capacity(summary.lines.len() + 1);
    if let Some(header) = &summary.header {
        lines.push(header.clone());
    }
    for line in &summary.lines {
        lines.push(line.to_display());
    }
    text.sections[0].value = lines.join("\n");
}

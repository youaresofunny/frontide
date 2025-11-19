use bevy::{ecs::schedule::common_conditions::resource_exists, prelude::*};

use crate::hud::HudRoot;

const DEFAULT_MAX_ALERTS: usize = 12;
const MAX_VISIBLE_ALERTS: usize = 4;

#[derive(Resource, Clone, Debug)]
pub struct AlertFeed {
    entries: Vec<AlertEntry>,
    max_entries: usize,
}

impl Default for AlertFeed {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            max_entries: DEFAULT_MAX_ALERTS,
        }
    }
}

impl AlertFeed {
    pub fn push(&mut self, text: impl Into<String>) {
        self.push_with_duration(text, 4.0);
    }

    pub fn push_with_duration(&mut self, text: impl Into<String>, seconds: f32) {
        self.entries.push(AlertEntry {
            text: text.into(),
            time_remaining: seconds.max(0.1),
        });
        self.trim_excess();
    }

    fn decay(&mut self, delta: f32) {
        for entry in &mut self.entries {
            entry.time_remaining -= delta;
        }
        self.entries.retain(|entry| entry.time_remaining > 0.0);
        self.trim_excess();
    }

    pub fn iter(&self) -> impl Iterator<Item = &AlertEntry> {
        self.entries.iter()
    }

    pub fn set_max_entries(&mut self, capacity: usize) {
        let capacity = capacity.max(MAX_VISIBLE_ALERTS);
        self.max_entries = capacity;
        self.trim_excess();
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    fn trim_excess(&mut self) {
        if self.entries.len() > self.max_entries {
            let overflow = self.entries.len() - self.max_entries;
            self.entries.drain(0..overflow);
        }
    }
}

#[derive(Clone, Debug)]
pub struct AlertEntry {
    pub text: String,
    pub time_remaining: f32,
}

#[derive(Component)]
struct AlertText;

#[derive(Component)]
struct AlertPanel;

pub struct FrontideAlertsPlugin;

impl Plugin for FrontideAlertsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AlertFeed>()
            .add_systems(
                Update,
                setup_alert_panel
                    .run_if(resource_exists::<HudRoot>)
                    .run_if(resource_exists::<AlertFeed>)
                    .run_if(resource_added::<HudRoot>),
            )
            .add_systems(Update, (decay_alerts, render_alerts));
    }
}

fn decay_alerts(time: Res<Time>, mut feed: ResMut<AlertFeed>) {
    let delta = time.delta_seconds();
    if delta > 0.0 {
        feed.decay(delta);
    }
}

fn setup_alert_panel(
    mut commands: Commands,
    hud_root: Res<HudRoot>,
    asset_server: Res<AssetServer>,
    existing: Query<Entity, With<AlertPanel>>,
) {
    if existing.get_single().is_ok() {
        return;
    }

    let font = asset_server.load("fonts/FiraSans-Bold.ttf");
    let panel = commands
        .spawn((
            NodeBundle {
                style: Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(4.0),
                    padding: UiRect::axes(Val::Px(8.0), Val::Px(6.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    align_items: AlignItems::FlexStart,
                    ..default()
                },
                background_color: BackgroundColor(Color::srgba(0.08, 0.1, 0.14, 0.75)),
                border_color: BorderColor(Color::srgba(0.35, 0.45, 0.65, 0.95)),
                ..default()
            },
            AlertPanel,
        ))
        .id();

    let text_entity = commands
        .spawn((
            TextBundle::from_section(
                "",
                TextStyle {
                    font,
                    font_size: 14.0,
                    color: Color::srgb(0.95, 0.98, 1.0),
                },
            ),
            AlertText,
        ))
        .id();

    commands.entity(panel).push_children(&[text_entity]);
    commands.entity(hud_root.0).add_child(panel);
}

fn render_alerts(feed: Res<AlertFeed>, mut query: Query<&mut Text, With<AlertText>>) {
    if feed.is_changed() {
        if let Ok(mut text) = query.get_single_mut() {
            if feed.entries.is_empty() {
                text.sections[0].value.clear();
            } else {
                let mut lines = Vec::new();
                let len = feed.entries.len();
                let start = len.saturating_sub(MAX_VISIBLE_ALERTS);
                for entry in &feed.entries[start..] {
                    lines.push(entry.text.clone());
                }
                text.sections[0].value = lines.join("\n");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_feed_caps_history() {
        let mut feed = AlertFeed::default();
        feed.set_max_entries(4);

        feed.push("A");
        feed.push("B");
        feed.push("C");
        feed.push("D");
        feed.push("E");

        let texts: Vec<_> = feed.iter().map(|entry| entry.text.clone()).collect();
        assert_eq!(texts, vec!["B", "C", "D", "E"]);
    }

    #[test]
    fn alert_feed_decay_removes_expired() {
        let mut feed = AlertFeed::default();
        feed.push_with_duration("Soon", 0.2);
        feed.push_with_duration("Later", 2.0);

        feed.decay(0.3);
        let texts: Vec<_> = feed.iter().map(|entry| entry.text.clone()).collect();
        assert_eq!(texts, vec!["Later"]);
    }
}

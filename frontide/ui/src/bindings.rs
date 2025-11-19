use bevy::{
    ecs::schedule::common_conditions::{resource_added, resource_exists},
    prelude::*,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BindingInput {
    Key(KeyCode),
    Mouse(MouseButton),
}

impl BindingInput {
    pub fn display(&self) -> String {
        match self {
            BindingInput::Key(code) => format!("{:?}", code),
            BindingInput::Mouse(button) => format!("Mouse::{:?}", button),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandBinding {
    pub label: String,
    pub primary: BindingInput,
    pub modifiers: Vec<KeyCode>,
}

impl CommandBinding {
    pub fn display_combo(&self) -> String {
        if self.modifiers.is_empty() {
            self.primary.display()
        } else {
            let mods: Vec<String> = self
                .modifiers
                .iter()
                .map(|code| format!("{:?}", code))
                .collect();
            format!("{} + {}", mods.join(" + "), self.primary.display())
        }
    }

    pub fn is_triggered(
        &self,
        keyboard: &ButtonInput<KeyCode>,
        mouse: &ButtonInput<MouseButton>,
    ) -> bool {
        for modifier in &self.modifiers {
            if !keyboard.pressed(*modifier) {
                return false;
            }
        }
        match self.primary {
            BindingInput::Key(code) => keyboard.just_pressed(code),
            BindingInput::Mouse(button) => mouse.just_pressed(button),
        }
    }
}

#[derive(Resource, Default)]
pub struct CommandBindings {
    bindings: BTreeMap<String, Vec<CommandBinding>>,
}

impl CommandBindings {
    pub fn register(
        &mut self,
        action: impl Into<String>,
        label: impl Into<String>,
        primary: BindingInput,
        modifiers: &[KeyCode],
    ) {
        let entry = self.bindings.entry(action.into()).or_insert_with(Vec::new);
        let candidate = CommandBinding {
            label: label.into(),
            primary,
            modifiers: modifiers.to_vec(),
        };
        if !entry.contains(&candidate) {
            entry.push(candidate);
        }
    }

    pub fn actions(&self) -> impl Iterator<Item = (&String, &Vec<CommandBinding>)> {
        self.bindings.iter()
    }

    pub fn is_triggered(
        &self,
        action: &str,
        keyboard: &ButtonInput<KeyCode>,
        mouse: &ButtonInput<MouseButton>,
    ) -> ActionState {
        if let Some(bindings) = self.bindings.get(action) {
            for binding in bindings {
                if binding.is_triggered(keyboard, mouse) {
                    return ActionState::Triggered;
                }
            }
        }
        ActionState::Idle
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionState {
    Triggered,
    Idle,
}

#[derive(Component)]
struct BindingPanel;

#[derive(Component)]
struct BindingText;

pub struct FrontideBindingsPlugin;

impl Plugin for FrontideBindingsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CommandBindings>()
            .add_systems(
                Update,
                install_panel
                    .run_if(resource_exists::<crate::hud::HudRoot>)
                    .run_if(resource_exists::<CommandBindings>)
                    .run_if(resource_added::<crate::hud::HudRoot>),
            )
            .add_systems(
                Update,
                update_panel.run_if(resource_exists::<crate::hud::HudRoot>),
            );
    }
}

fn install_panel(
    mut commands: Commands,
    hud_root: Res<crate::hud::HudRoot>,
    asset_server: Res<AssetServer>,
    existing: Query<Entity, With<BindingPanel>>,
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
                    row_gap: Val::Px(2.0),
                    padding: UiRect::axes(Val::Px(8.0), Val::Px(6.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    align_items: AlignItems::FlexStart,
                    ..default()
                },
                background_color: BackgroundColor(Color::srgba(0.07, 0.09, 0.12, 0.8)),
                border_color: BorderColor(Color::srgba(0.3, 0.4, 0.6, 0.9)),
                ..default()
            },
            BindingPanel,
        ))
        .id();

    let text_entity = commands
        .spawn((
            TextBundle::from_section(
                "",
                TextStyle {
                    font,
                    font_size: 12.0,
                    color: Color::srgb(0.85, 0.9, 1.0),
                },
            ),
            BindingText,
        ))
        .id();

    commands.entity(panel).push_children(&[text_entity]);
    commands.entity(hud_root.0).add_child(panel);
}

fn update_panel(
    bindings: Res<CommandBindings>,
    mut text_query: Query<&mut Text, With<BindingText>>,
) {
    if let Ok(mut text) = text_query.get_single_mut() {
        if !bindings.is_changed() && !text.sections[0].value.is_empty() {
            return;
        }

        if bindings.bindings.is_empty() {
            text.sections[0].value.clear();
            return;
        }

        let mut lines = Vec::new();
        for (_action, entries) in bindings.actions() {
            for entry in entries {
                lines.push(format!("{} - {}", entry.display_combo(), entry.label));
            }
        }
        text.sections[0].value = lines.join("\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_bindings_avoid_duplicates() {
        let mut bindings = CommandBindings::default();
        bindings.register(
            "toggle",
            "Toggle Overlay",
            BindingInput::Key(KeyCode::F4),
            &[],
        );
        bindings.register(
            "toggle",
            "Toggle Overlay",
            BindingInput::Key(KeyCode::F4),
            &[],
        );

        let stored = bindings.bindings.get("toggle").unwrap();
        assert_eq!(stored.len(), 1);
    }

    #[test]
    fn command_binding_triggers_on_primary_key() {
        let binding = CommandBinding {
            label: "Test".into(),
            primary: BindingInput::Key(KeyCode::KeyZ),
            modifiers: Vec::new(),
        };
        let mut keyboard = ButtonInput::<KeyCode>::default();
        let mouse = ButtonInput::<MouseButton>::default();

        keyboard.press(KeyCode::KeyZ);

        assert!(binding.is_triggered(&keyboard, &mouse));
    }

    #[test]
    fn command_binding_respects_modifiers() {
        let binding = CommandBinding {
            label: "Test".into(),
            primary: BindingInput::Mouse(MouseButton::Left),
            modifiers: vec![KeyCode::ShiftLeft],
        };
        let mut keyboard = ButtonInput::<KeyCode>::default();
        let mut mouse = ButtonInput::<MouseButton>::default();

        mouse.press(MouseButton::Left);

        assert!(
            !binding.is_triggered(&keyboard, &mouse),
            "modifier missing should not trigger"
        );

        mouse.release(MouseButton::Left);
        keyboard.press(KeyCode::ShiftLeft);
        mouse.press(MouseButton::Left);

        assert!(
            binding.is_triggered(&keyboard, &mouse),
            "modifier pressed should allow trigger"
        );
    }
}

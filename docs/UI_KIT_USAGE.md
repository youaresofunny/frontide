# FRONTIDE UI Kit — Usage Notes

This document captures the current integration patterns introduced while wiring the Tower Defense example to the revamped UI kit. It complements `UI_KIT_ROADMAP.md` with practical snippets showing how to consume the shared APIs.

## Command Flow (`UiCommandBus`)

* Install the bus (and flush system) from your app or game plugin:

```
app.install_ui_command_flush::<TowerDefenseCommand>();
```

* Request the bus during input handling, enqueue commands with the issuing tick:

```
fn keyboard_to_commands(
    tick: Res<Tick>,
    command_buffer: Res<CommandBuffer>,
    mut ui_commands: ResMut<UiCommandBus<Command>>,
) {
    let issued_tick = tick.0;
    let apply_tick = issued_tick + command_buffer.latency_ticks() as u64;
    ui_commands.push(UiCommandEnvelope {
        player: 0,
        issued_tick,
        payload: Command::PulseField,
        latency_override: None,
    });
    // optional logging with `apply_tick`
}
```

* The flush system (added by `install_ui_command_flush`) drains the queue inside `Update` and reuses `CommandBuffer`’s ordering.

## HUD Widgets (`HudWidgetAppExt`)

* Register HUD panels at plugin construction time:

```
fn register_widgets(app: &mut App) {
    app.register_hud_widget(spawn_my_panels);
}
```

* The widget callback receives the `World` and the HUD root entity, so it can spawn UI nodes once:

```
fn spawn_my_panels(world: &mut World, root: Entity) {
    let font = world.resource::<AssetServer>().load("fonts/FiraSans-Bold.ttf");
    let panel = world
        .spawn(NodeBundle::default())
        .id();
    world.entity_mut(root).add_child(panel);
}
```

This keeps panel creation deterministic and avoids per-frame `Commands` churn.

## Mirrors (`UiMirror`)

* Implement `UiMirror` for any data you want mirrored from the simulation:

```
#[derive(Resource, Default, Clone)]
struct EconomySummary {
    p0: ResourceBundle,
    p1: ResourceBundle,
}

impl UiMirror for EconomySummary {
    fn mirror_name() -> Cow<'static, str> {
        Cow::Borrowed("demo.economy")
    }

    fn update(world: &mut World, mirror: &mut Self) {
        if let Some(economy) = world.get_resource::<PlayerEconomy>() {
            mirror.p0 = economy.stockpile(0);
            mirror.p1 = economy.stockpile(1);
        }
    }
}
```

* Install the mirror in your plugin and respect the mirror schedule when reading:

```
app.install_ui_mirror::<EconomySummary>();

pub fn publish_summary(
    summary: Res<EconomySummary>,
    mut hud_lines: ResMut<ResourceSummary>,
) {
    hud_lines.set_header("Economy");
    hud_lines.set_lines(vec![
        ResourceSummaryLine::new("P0", format_stockpile(&summary.p0)),
        ResourceSummaryLine::new("P1", format_stockpile(&summary.p1)),
    ]);
}
```

* HUD update systems should run **after** `UiMirrorSet` so they observe the refreshed mirror contents:

```
app.add_systems(Update, publish_summary.after(UiMirrorSet));
```

## Reference Mirrors

The Tower Defense client now ships mirrors for:

* `EconomySummaryMirror` — resource stockpiles
* `FieldStatusMirror` — hero/minion/FoW/influence overview
* `ProductionSummaryMirror` — structure queues
* `TechNotificationMirror` — recent research unlocks
* `CollisionLogMirror` — rolling collision events

They illustrate how to structure more complex mirror logic (e.g., `resource_scope` when a mirror needs mutable world access).

## Tips

* Mirrors should avoid borrowing simulation resources mutably for longer than needed. Use `resource_scope` when a mutable borrow is required temporarily.
* Widget callbacks should only spawn nodes once; all dynamic content should flow through mirrors and standard Bevy queries.
* Keep command emission logic UI-only—mirrors must not schedule commands; only widgets or input systems should push into `UiCommandBus`.

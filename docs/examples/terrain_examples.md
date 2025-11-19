# Terrain Modifier Authoring Examples

The snippets below demonstrate how to describe runtime terrain effects that the Tidebound bootstrap now consumes.

## RON: Map Hazard Slow Zones

When baking maps we convert the `MapData.hazards` byte layer into `TerrainModKind::MoveSpeedMul` entries. The current canonical mapping is:

| Hazard Sample | Multiplier |
| ------------- | ---------- |
| `0`           | `1.00`     |
| `1`           | `0.90`     |
| `2`           | `0.75`     |
| `>=3`         | `0.60`     |

These values are deterministic and fold with any additional runtime modifiers the FEG spawns.

## JSON: Authoring a Modifier Library

```json
[
  {
    "id": "mud_slow",
    "priority": 120,
    "duration_ticks": 900,
    "kind": { "MoveSpeedMul": 0.75 },
    "tags": ["slow", "mud"]
  },
  {
    "id": "storm_burn",
    "priority": 200,
    "kind": {
      "DamagePerTick": {
        "amount": 3.5,
        "damage_type": "Energy"
      }
    }
  },
  {
    "id": "shock_debuff",
    "priority": 300,
    "duration_ticks": 120,
    "kind": { "StatusApply": "stunned" }
  }
]
```

Validate this payload with `docs/schemas/terrain_mod.schema.json`.

## JSON: Placing Hazards With Shapes

```json
{
  "id": "mid_lane_tide",
  "shape": {
    "type": "rect",
    "center": [128.0, 768.0],
    "half_extents": [192.0, 64.0]
  },
  "modifiers": ["mud_slow"],
  "repeat": {
    "interval_ticks": 900
  }
}
```

```json
{
  "id": "storm_pulse_a",
  "shape": {
    "type": "cone",
    "origin": [512.0, 128.0],
    "direction": [0.0, 1.0],
    "radius": 320.0,
    "angle_degrees": 60.0
  },
  "modifiers": ["storm_burn", "shock_debuff"],
  "duration_ticks": 180
}
```

Both objects conform to `docs/schemas/hazard_area.schema.json` and can be referenced from FEG scripts or map packs.

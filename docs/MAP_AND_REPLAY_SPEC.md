# MAP_AND_REPLAY_SPEC.md

> Stable, versioned, endianness-safe **binary formats** for FRONTIDE maps and replays, plus command schema, hashing, and validation rules. This document is implementation-ready for the engine team and content authors.

---

## 1) Design Goals

* **Determinism:** identical inputs yield byte-identical outputs across OS/CPU.
* **Forward compatibility:** explicit `version` fields and **feature flags**; reject unknown mandatory sections.
* **Streaming-friendly:** fixed headers, chunked sections with sizes; CRC per file.
* **Tooling-friendly:** minimal external deps; consistent with `bincode`/`bytemuck`.

---

## 2) Common Binary Conventions

* **Byte order:** Little-endian.
* **Alignment:** Packed; no padding.
* **Strings:** `u16 len` + UTF-8 bytes (engine uses only ASCII ids).
* **Vectors:** `u32 count` + items.
* **CRC:** CRC32 (ISO) over the entire file **excluding** the CRC field itself.
* **Numbers:** use `SimNum` (Q16.16) in runtime; persisted as `i32` fixed-point (value * 65536).

Helper types:

```text
U8  = 1 byte
U16 = 2 bytes (le)
U32 = 4 bytes (le)
U64 = 8 bytes (le)
I32 = 4 bytes (le)
Fx  = I32  // Q16.16
V2u = struct { U16 x, U16 y }
V2i = struct { I16 x, I16 y }
```

---

## 3) Map Format — `.frontide-map` (v1)

### 3.1 Header (fixed 64 bytes)

```
byte[8]  magic        = "FRMAP\0\0"
U32      version      = 1
U64      seed
U16      width_tiles
U16      height_tiles
U32      flags        // bitfield: 0x1 mirrored, 0x2 has_resources, 0x4 has_hazards ...
byte[24] reserved     // zero
U32      crc32        // crc of entire file with this field set to 0
```

### 3.2 Sections (chunked)

Each section: `U32 kind` | `U32 size` | `byte[size] payload]`. Unknown `kind` is:

* **Ignored** if `kind & 0x8000_0000 != 0` (optional).
* **Fatal** otherwise (mandatory unknown section).

Kinds (v1):

```
0x0000_0001 HEIGHT         // HeightGrid, U8[W*H]
0x0000_0002 PASS           // PassabilityGrid, U8[W*H] (0 blocked, >0 classes)
0x0000_0003 RESOURCES      // Vector<ResourceNode>
0x0000_0004 HAZARDS        // Vector<HazardDef>
0x0000_0005 SPAWNS         // Vector<SpawnPoint>
0x8000_0001 META_STRINGS   // optional key/value strings
```

#### ResourceNode

```
V2u  tile
U8   kind                  // 0 kelp, 1 ore, 2 flux (example game), engines treat as ids
U8   pad
U16  cluster_id
U32  capacity_units
Fx   regen_per_tick
U16  hardness              // mining rate divisor
U16  reserved
```

#### HazardDef (deterministic schedule)

```
U32  hazard_kind           // 0 slow_zone, 1 storm_zero_grid, etc. (game maps via data)
U32  period_ticks          // timer period; 0 => static
U32  duration_ticks
U32  phase_offset          // initial offset
U32  payload_len
byte[payload_len] payload  // shape/magnitude encoded (see below)
```

`payload` by kind:

* **slow_zone**: `Circle { V2u center; U16 radius; Fx slow_mult }`
* **storm_zero_grid**: `Line { V2u a; V2u b; U8  width }`

#### SpawnPoint

```
V2u tile
U8  player_index
U8  facing_dir_8way        // 0..7
U16 reserved
```

### 3.3 Bake Products (generated at load time)

* `NavGrid`: `U8[W*H]` footprint classes.
* `FoWGrid`: opaque; runtime structure derived from Height/Pass.
* `CoverGrid`: optional per-tile cover flags (bitset).

### Regenerating canonical example maps

Canonical deterministic map specs live under `frontide/examples/maps` (e.g. `CANONICAL_ALPHA`,
`CANONICAL_BETA`). Startup bakes the `alpha` spec on demand via `frontide_io::generate_map`, and
the mdbook golden instructions re-compute the BLAKE3 hashes every run to detect drift.

To iterate on a layout, adjust the spec or generator and rebuild a candidate map:

```
cargo run -p frontide_io --bin maptool -- build --seed 0xa57ce4d91b5a77cf --out target/alpha.frontide-map
```

If you still need an on-disk snapshot for debugging, the same `maptool` command above can emit
`target/canonical_alpha.frontide-map` using the canonical `alpha` configuration.

**Determinism Rule:** Baking must be **pure**: same inputs → byte-identical outputs. Persist bake hashes to telemetry for diagnostics.

### 3.4 Validation

* Dimensions 16..4096 in each axis.
* All resource tiles must be passable for workers unless `hardness == 0` (decorative).
* Hazard payloads must stay in bounds.
* If `flags & MIRRORED`, resource and passability counts must match per quadrant.

---

## 4) Replay Format — `.frontide-rep` (v1)

### 4.1 Header (fixed 96 bytes)

```
byte[8]  magic            = "FRREP\0\0"
U32      version          = 1
U64      seed
U32      tps              // ticks per second
U32      build_hash       // engine build identity (short)
U32      map_crc32        // to assert map identity
U32      ruleset_hash     // data pack / content hash (engine decides coverage)
U32      player_count
U32      command_count    // total commands (optional hint)
byte[32] reserved         // zero
U32      crc32
```

### 4.2 Player Block (repeated `player_count`)

```
U16   slot_index
U16   input_buffer_ticks
U32   faction_hash        // content-defined (e.g., scenario palette)
U16   name_len
byte[name_len] name_utf8
```

### 4.3 Command Stream (append-only)

Each record:

```
U32   tick                // when to apply (>= sim_now + input_buffer)
U16   player_slot
U16   action_kind
U32   payload_len
byte[payload_len] payload
```

Action kinds (engine-level):

```
0x0001 SELECT                 // payload: SelectionSpec (debug/UX only; no sim effect)
0x0002 ISSUE_ORDER            // payload: OrderMsg
0x0003 CAMERA                 // ignored by sim; used in replay viewer
0x1000 GAME_SPECIFIC          // for example games; engine ignores if not registered
```

#### OrderMsg (lockstep-relevant)

```
U32  order_kind
U32  entity_count
U64[entity_count] entities   // SimId targets of the order (selection snapshot)
U32  args_len
byte[args_len] args          // order-specific args (see below)
```

**Order args** are engine-defined for built-ins:

* `Move`: `Target { U16 x, U16 y }`
* `Attack`: `Target { U16 x, U16 y } | TargetEntity { U64 sim_id }`
* `Cast`: `{ U32 ability_hash; U8 target_kind; ... }`
* `Build`: `{ U32 blueprint_hash; U16 x; U16 y; U8 facing }`
* etc.

> **Determinism Rule:** All order payloads **must not** include host-dependent floats; only fixed-point, integers, and ids.

### 4.4 Event Index (optional section)

Chunk kind `0x8000_0001`: compressed index for fast seeking.

```
U32   checkpoint_count
repeat checkpoint_count:
  U32 tick
  U64 offset_in_file
  U32 snapshot_hash        // sim snapshot hash at checkpoint
```

### 4.5 Replay Integrity

* Engine validates header CRC and **map CRC** before playback.
* `ruleset_hash`: generated by the content layer (e.g., hash of compiled FEG bytecode, data packs). Replays **must** fail fast if mismatch.

---

## 5) Command Schema (Engine-level)

Canonical serde (for tools/JSON export); **binary wire uses the replay encoding**.

```rust
#[repr(u16)]
pub enum ActionKind { Select=0x0001, IssueOrder=0x0002, Camera=0x0003, GameSpecific=0x1000 }

#[repr(u32)]
pub enum OrderKind { Move=1, Attack=2, Stop=3, Hold=4, Patrol=5, Cast=6, Build=7, Rally=8 }
```

**Validation pipeline**

1. **Temporal**: `tick >= now + input_buffer`
2. **Ownership**: entities belong to player
3. **Resources/Tech**: reservation via queues
4. **Range/LoS**: pathable & FoW checks (if applicable)
5. **Dedup**: commands identical to last K ticks may be coalesced (viewer-only actions), **never** for orders.

---

## 6) Hashing & Visual Snapshots

### 6.1 Simulation Snapshot Hash

* Deterministic **canonical serialization** of subset of components:

  * Positions (grid coordinates), HP, statuses, order queues (ids only), FoW seeds, influence grid hashes, projectiles, timers, RNG stream cursors.
* Serialize sorted by `SimId` and component type id.
* `blake3` over the buffer; store as `U32` truncated or full `U128` if needed.

### 6.2 Visual Hash (debug/CI)

* Offscreen 8-bit layers:

  * `fow_visible`, `fow_memory`, `influence[layer_i]`
* Bilinear sampling disabled; **nearest only**.
* `blake3` of raw tile bytes; used to catch regressions.

---

## 7) Influence Grids & Emitters (On-Disk & Runtime)

**On disk** (Map Hazards payloads) only refer to shapes & magnitudes.
**Runtime** storage (not serialized to map or replay directly):

```rust
struct Emitter {
  sim_id: SimId,
  layer: GridLayerId,
  shape: Shape,           // Point/Circle/Ring/Line/Mask
  strength: Fx,           // Q16.16
  falloff: Falloff,       // None/Linear/Step
  remaining: U32,         // ticks
}
```

Emitters spawned by orders/abilities are **not** stored directly in the replay; instead, the **command** to cast/trigger is stored. During playback, effect graphs **re-emit** in deterministic order.

---

## 8) Tech Graph Files — `.frontide-tech` (v1)

* **Container:** RON or YAML in source, compiled to a small binary form bundled with the content **ruleset hash**.
* **Binary form:**

```
byte[8]  magic  = "FRTEC\0\0"
U32      version= 1
U32      node_count
repeat node_count:
  U32  id_hash
  U16  id_len
  byte[id_len] id_utf8
  U32  prereq_count
  U32[prereq_count] prereq_id_hashes
  U32  time_ticks
  U32  cost_count
  repeat cost_count: { U16 res_id; U32 amount }
  U32  tag_effect_count
  repeat tag_effect_count: { U32 tag_hash; I32 delta } // tags-only
U32      crc32
```

The **compiled tech** contributes to `ruleset_hash`.

## 9) Tools: CLI Commands

### 9.1 `frontide-maptool`

`frontide-maptool` ships inside the `frontide_io` crate and uses the deterministic generator described in §3.

```
cargo run -p frontide_io --bin maptool -- build \
    --seed 0xfeedface \
    --out target/demo.frontide-map \
    --width 96 --height 96 \
    --sites 4 --deposits 5
```

* `build` — emits a `.frontide-map` binary using the shared RNG stream (`Map`). Flags:
  * `--seed <u64>` **required**
  * `--out <path>` **required**
  * `--width <u32>` / `--height <u32>` (defaults 96×96)
  * `--sites <usize>` — Voronoi sites, default 4
  * `--deposits <u8>` — resource deposits per site, default 5
* `validate` — loads an existing map and reports header + layer stats:

```
cargo run -p frontide_io --bin maptool -- validate --input target/demo.frontide-map
```

Future subcommands (`dump` for PNG layers) will land once asset exporters are wired into the toolchain.

### 9.2 `frontide-reptool`

* `info <file.frontide-rep>` → header, player list, counts
* `verify <file> --map <file.frontide-map> --ruleset <hash>` → validates
* `index <file>` → writes/updates Event Index section
* `slice <file> --from <tick> --to <tick>` → new replay

---

## 10) Failure & Migration Strategy

* **Strict version gate:** engine only reads `version == 1`. Bump the toolchain and regenerate assets before loading newer formats; runtime stays lean.
* **Unknown mandatory section:** hard fail with diagnostic.
* **CRC mismatch:** reject and suggest rebuilding from source (map) or re-export (replay).
* **Ruleset mismatch:** fail with detailed diff (which content hashes differ).

---

## 11) Worked Example (binary sizes)

Given a 128×128 map:

* Header: 64B
* HEIGHT: 16,384B + 8B chunk header
* PASS: 16,384B + 8B
* RESOURCES: ~ (32 nodes × 24B) + 8B ≈ 776B
* HAZARDS: e.g., 4 × 28B + payloads ≈ 200B + 8B
* SPAWNS: 2 × 8B + 8B = 24B
* CRC: 4B
  **Total:** ~33.8 KiB

Replay for 10 minutes @20 TPS with ~5K orders:

* Header: 96B
* Player blocks: ~64B×2 = 128B
* Commands: ≈ (5,000 × avg 32B) = 160 KiB
* Index: optional 10 KiB
* CRC: 4B
  **Total:** ~170–180 KiB

---

## 12) Acceptance Tests (must pass before shipping v0.1)

* [ ] **Map parity:** Build same seed on Linux/Mac/Windows → files compare equal (byte-by-byte).
* [ ] **Bake parity:** Hashes of `NavGrid/FoWGrid/CoverGrid` equal across OS.
* [ ] **Replay round-trip:** Record → play → re-record → files identical (except CRC rewrite).
* [ ] **OOS guard:** deliberately corrupt one command → engine flags out-of-sync tick with snapshot hash diff.
* [ ] **Index seek:** Seek to mid-game checkpoint and resume; hashes equal to linear playthrough.

---

## 13) Implementation Pointers

* Use `blake3` for internal snapshots; `crc32fast` for file CRC.
* Prefer `byteorder` crate or `bytemuck` + `Pod` structs for safe packs.
* All numeric casts go through **checked** helpers to avoid UB.
* Fuzz: property tests generating random command streams must never panic; mismatches should print minimal diffs (tick, player, action index).

---

## 14) Glossary

* **Snapshot Hash:** Deterministic digest of the sim state used for OOS detection.
* **Ruleset Hash:** Content pack identity (compiled game data, effect graphs, tech), included in replay header.
* **Bake:** Deterministic preprocessing of static map layers into engine-ready structures.

---

## 15) Future Extensions (reserved kinds)

* Maps:

  * `0x0000_0006` **COVER** (tile cover types)
  * `0x0000_0007` **DECALS** (visual only)
* Replays:

  * `0x8000_0002` **Annotations** (bookmarks, labels)
  * `0x8000_0003` **PerfTimeline** (per-tick ms for profiling)

> **Contract:** adding optional chunks never changes existing semantics; removing/changing mandatory chunks bumps `version`.

---

**This spec is final for v1**. Engine and tools should implement it verbatim; test suites in CI must enforce byte-level equality across OS to guarantee deterministic behavior.

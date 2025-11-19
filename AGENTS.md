
# 🤖 FRONTIDE — AGENTS.md

*Context & Collaboration Guide for AI Assistants and Contributors*

---

## 🎯 **Purpose**

This document explains **how reasoning agents (LLMs, copilots, planners)** interact with the *FRONTIDE* repository —
what context they should load, what principles to follow, and how to produce deterministic, useful contributions.

---

## 🧩 **Project Meta-Context**

**FRONTIDE** is now a framework-first effort with a collection of small examples (tower defense, goldens, hook demos) that exercise the public APIs without embedding gameplay logic in the core crates.

Agents working on this project should understand:

| Concept            | Summary                                                                                  |
| ------------------ | ---------------------------------------------------------------------------------------- |
| **Core Product**   | `FRONTIDE Core` — deterministic RTS framework crates (`frontide_*`)                      |
| **Examples**       | `frontide/examples/*` — lightweight demos that consume framework APIs                    |
| **Tagline**        | *Ride the Living Front* (Framework for modern RTS)                                       |
| **Tech Stack**     | Rust (Bevy), fixed-point math, deterministic ECS, modular crates                         |
| **Architecture**   | Core crates (core, orders, path, combat, FoW, influence, tech, UI, replay) + example crates/data packs |
| **Primary Goal**   | Ship a reusable RTS engine; prove it with thin example workloads                         |
| **Current Status** | Framework-first; old prototype removed in favour of focused examples                     |
| **Tone / Style**   | Engineering discipline + creative tempo design. “RTS platform” mindset.                  |

---

## 🧠 **Reasoning Agents Context**

Agents (like ChatGPT, Copilot, or local LLMs) participating in FRONTIDE development operate with a *Schema-Guided Reasoning (SGR)* approach:

1. **Schema-Driven Understanding**

   * Parse project files and `/docs` for canonical schemas (code, design, systems).
   * Validate any generated content (code, JSON, config) against deterministic/gameplay principles.

2. **Reasoning Anchors**

 * Each system tick must produce identical results on all clients (→ determinism > prettiness).
  * Simulation math flows through `frontide_core::SimNum` (Q16.16); casts to `f32` happen only at the
    rendering boundary and must clamp/saturate.
  * Randomness lives behind `frontide_core::DeterministicRng` stream IDs (`Map`, `Combat`, `Neutral`, `Fx`,
    `Ability`). Do not add ad-hoc RNG.
  * AI agents should never introduce floats, random seeds, or nondeterministic Bevy systems in `sim/`.

3. **Workflow Awareness**

   * Code suggestions must respect Bevy ECS structure (`SystemSet`, `FixedUpdate`, etc.). When touching older code, consider whether it belongs in a reusable `frontide_*` crate or in an example crate.
   * Planning agents can chain tasks: *design spec → task list → stub → PR summary.*

4. **Communication Style**

   * Clear, direct, markdown-friendly summaries.
   * Include reasoning steps in comments, but output deterministic code.

---

## 🧠 **Chat Reasoning Snapshot (from design phase)**

> Legacy design exploration focused on three factions (Organica, Technosphere, Ether) and field-control gameplay. The framework must stay faction-agnostic.

---

## ⚙️ **Agent Tasks and Roles**

| Agent / Role         | Description                                                                     |
| -------------------- | ------------------------------------------------------------------------------- |
| **GameDesign.Agent** | Refines mechanics, faction balance, and player loops based on the design docs.  |
| **Code.Agent**       | Generates deterministic Bevy systems, ECS components, or config schemas.        |
| **Content.Agent**    | Expands lore, dialogues, map names, and hero bios from VISION_AND_LORE.md.      |
| **Test.Agent**       | Exercises authority/replica flows, verifies tick-by-tick equivalence between states. |
| **Build.Agent**      | Prepares build scripts, CI/CD, cargo config, and platform packaging.            |
| **Art.Agent**        | Suggests minimal UI, shader, and visual styles aligned with faction identities. |

---

## 🧩 **LLM Collaboration Principles**

1. **Respect determinism.**

   * No time-based logic, randomness, or float drift in simulation code.

2. **Keep systems atomic.**

   * Each ECS system should perform one step (growth, movement, combat, cleanup).

3. **Docs before code.**

   * If unclear, first produce a `.md` spec or comment explaining changes.

4. **Explicit order.**

 * Always assign `SystemSet` ordering for deterministic updates.
  * Simulation logic belongs in `FixedSimSchedule`; mutating `Update` should call
    `flag_main_schedule_violation` or be avoided entirely.

5. **Tick-first thinking.**

   * Every mechanic (regen, cooldown, pulse) expressed in ticks, not seconds.

6. **Explain your deltas.**

   * Each commit or generated patch should summarize what gameplay it changes in terms of *tempo*, *field interaction*, and *skill expression*.

---

## ⚡ **Field Philosophy Summary (for agent reasoning)**

| Element        | Role                       | Skill Dimension            |
| -------------- | -------------------------- | -------------------------- |
| **Hero**       | Field core / command focus | Micro / decision precision |
| **Field**      | Territory, energy, rhythm  | Macro / spatial control    |
| **Economy**    | Field-synced resource flow | Tempo awareness            |
| **Combat**     | Pressure over time         | Burst timing               |
| **Visibility** | Field-based fog            | Predictive reading         |

Agents should link all new features to at least one of these skill axes.

---

## 🧩 **Data & File Conventions**

| Type                | Location / Glob                            | Agent Guidance                                           |
| ------------------- | ------------------------------------------ | -------------------------------------------------------- |
| Core crates         | `frontide/{core,combat,influence,fow,tech,orders,path,replay,ui}` | Deterministic, reusable modules.                         |
| Examples            | `frontide/examples/{minimal,goldens,tower_defense}`              | Use for demos/tests; keep data-driven and framework-only. |
| Docs                | `docs/`                                    | Markdown specs; treat as source of truth before coding.  |
| Assets              | `frontide/examples/**/assets/`             | Placeholder art/data; keep sizes small & deterministic.  |

---

## 🔄 **Versioning & AI Collaboration Workflow**

* Use **semver** pattern `0.x.y` during prototyping for each published crate (framework + example).
* Each version bump corresponds to a **framework or example milestone** described in `/docs/ROADMAP.md`.
* Agents can read `ROADMAP.md` to derive new task trees automatically.
* For PRs generated by agents, prefix commits with:

  * `ai/code:` deterministic systems
  * `ai/design:` docs / game loops
  * `ai/fix:` bug corrections

---

## 💬 **Context Keywords (for prompt injection)**

When initializing an agent, inject:

```
project = "FRONTIDE"
keywords = ["RTS", "eSports", "deterministic", "Bevy ECS", "Rust", "lockstep", "field control", "macro vs micro", "tempo", "pulse", "hero core"]
```

This ensures all reasoning stays aligned with the core vision.

---

## 🚀 **Future Agent Extensions**

* **FT.Blueprint.Agent** → procedural map generator that designs symmetrical resource distributions.
* **FT.Balance.Agent** → runs simulations of field overlap and resource efficiency.
* **FT.Logic.Agent** → validates ECS graphs for determinism and tick consistency.
* **FT.Art.Agent** → generates UI/branding concepts (using faction tints and rhythm motifs).

---

## ✅ **Summary**

FRONTIDE is an RTS **platform** first. Keep the core crates clean, deterministic, and reusable; push any example-specific logic into the example crates or data packs. Agents should prioritize **clarity, determinism, modularity, and rhythm** in every contribution.

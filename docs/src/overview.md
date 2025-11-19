# Overview

FRONTIDE is a deterministic RTS framework with a Tidebound showcase game.  This
mdBook gathers the key engineering documents and adds quick links to newly added
developer tooling:

- `cargo run -p frontide_examples_goldens` — run deterministic golden suites,
  generate FoW/influence visual hashes, stress sims, and replay checks.
- `cargo run -p frontide_examples_runner` — launch any demo example (minimal,
  hook demo, tower defense, or the full Tidebound client) from one command.
- `just docs` — build this mdBook locally (requires `mdbook` in `$PATH`).

Use the sidebar to explore the engine roadmap, Tidebound-specific plans, agent
collaboration guide, and detailed notes about the golden replay harness.

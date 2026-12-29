# Civis-newworld worldgen recovery report

Host: desk-win (native Windows, via ssh desk). Branch: `feat/new-world-gen`.
Build: `CARGO_TARGET_DIR=E:\civis-target-nw`.

## Scope delivered (core slice)

- `crates/voxel/src/terrain_gen.rs` (new module): composite `BASE-TAIL` seeds, world style / climate / size / era presets, multi-engine procedural source (realistic continents, archipelago, Pangaea, highland basins), OSM/heightmap adapter (local PGM P2/P5 and CSV/text grid, zero network), erosion and river carving, biome classification, spawn-focus search, preview RGBA renderer, staged progress callback.
- `crates/voxel/src/worldgen.rs`: `HeightFieldGen` (streaming chunks) now uses continental fBm with domain warp, ridges, and hills in metres, instead of the old per-voxel hash noise. Columns are filled in one pass.
- `crates/voxel/src/lib.rs`: exports the terrain_gen public API.

## Review of the partial changes (findings)

- Existing `civ-voxel` tests (332) passed on the partial state. The new `HeightFieldGen` terrain keeps the streaming tests (determinism, region regen, solid and air) green.
- Validity issues found and fixed:
    - Progress was reported as `n/6` but only four stages were ever emitted. Labels and total now say `n/4`.
    - `find_best_spawn_focus` returned the map centre when no cell passed the lowland filter, which could land in the sea. It now falls back to the highest cell.
- Not changed: the seed hash and tail mix are deterministic, but the tail hashes raw `sea_level` and `erosion` while generation clamps them. Two specs that differ only outside the clamp range get different tails but the same water level; the changed tail reseeds the noise, so the terrain can differ. Left as is; flag for the UI.

## Tests added (terrain_gen.rs, 13 new, all pass)

- Bit-identical field for the same spec.
- Every style (5) and three seeds: relief over 25 m and land fraction in 8% to 92%.
- Spawn focus is on land for every style.
- Arid vs frozen presets produce distinct biome mixes (dry and cold counts ordered).
- Progress stages report 1..4 in order.
- Seed parsing trims whitespace and accepts a lowercase tail.
- Text grid normalises metre values and rejects ragged rows.
- PGM P5 16-bit decodes and detects truncation.
- OSM import source name and `osm_loaded` status.
- Seed composition is deterministic and sensitive to settings.
- Seed parsing accepts a base-only key and a base-plus-tail key.
- Generated world field has non-trivial relief, rivers, and biomes.
- PGM P2 ASCII decodes and samples bilinearly.

## Verification

- `cargo test -p civ-voxel --lib`: 341 passed, 0 failed at the historical partial-state revision recorded in `C:\Users\koosh\agents\voxel-test.log` (does not verify all 13 checked-in tests at HEAD `339f8bc7`).
- `cargo check -p civ-bevy-ref`: exit 0. Only manifest-level warnings (`winresource`).

## Limitations / not done

- No UI wiring: `new_world_ui.rs` and `menus.rs` are not hooked to `generate_world_field` or the BASE-TAIL field. The user's "no loading feedback" and async-loading asks are not met; only the progress callback exists.
- No async generation worker.
- Climate and scenario options are data and presets only. Their UX labels are not shown in the UI.
- `HeightFieldGen` terrain was not visually or quantitatively checked at chunk scale beyond the existing tests. The new height model was not benchmarked for per-column cost.
- OSM adapter is tested with small synthetic grids only, not with real OSM/DEM files.
- No full `cargo test` for the workspace, only `civ-voxel --lib` and `civ-bevy-ref` check.

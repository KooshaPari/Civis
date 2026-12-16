# Recovery report: black world at startup (Civis-lighting, feat/lighting-assets)

Host: [desk-win] (native Windows, via ssh desk). Target dir: E:\civis-target-lt.

## Root cause (evidenced from source)

1. **Presentation ambient was ~200x too dim.** `clients/bevy-ref/src/lib.rs` set
   `PRESENTATION_NIGHT_AMBIENT_BRIGHTNESS = 0.14` and `PRESENTATION_DAY_AMBIENT_BRIGHTNESS = 0.45`.
   `bin/bevy_window.rs::update_presentation_lighting` writes these into `GlobalAmbientLight.brightness`
   every frame. The local Bevy 0.18.1 source (`bevy_light-0.18.1/src/ambient_light.rs`) defaults
   `GlobalAmbientLight.brightness` to `80.0`. Shadowed faces therefore received almost no fill light.
2. **Startup sun was night.** `DayNightCycle::default()` set `time_of_day = 0.0`. In `update_lighting`,
   that places the sun below the horizon (`daylight` clamps to 0, sun illuminance 200 lux, moon and stars
   visible). This applies until a live snapshot calls `set_from_is_day`.

Both defects compound, which matches "fully black, poor-looking assets". This is inferred from source
and the Bevy default value. I did not run the game or take a screenshot (per the no-screenshot rule),
so the visual result is not directly observed.

## Changes (2 files)

- `src/lib.rs`: add `BEVY_DEFAULT_AMBIENT_BRIGHTNESS = 80.0`. Day ambient = that value. Night ambient
  keeps the original 0.14/0.45 ratio on that scale. Add regression test
  `presentation_ambient_is_on_bevy_ambient_scale`.
- `src/atmosphere.rs`: `DayNightCycle::default()` starts at `time_of_day = 0.75` (solar noon). Add
  test `default_cycle_starts_at_daytime`.

Not touched: menus, settings, camera, worldgen, voxel_stream terrain. No procedural asset changes (out of
time budget; the lighting fix is the priority).

## Verification

- `cargo check -p civ-bevy-ref --features bevy --lib`: **PASS** (exit 0; 13 pre-existing dead-code warnings).
- `cargo test -p civ-bevy-ref --features bevy --lib -- presentation_ default_cycle`: **FAILED TO BUILD**.
  Error is `src/ws_client.rs:1296` (`publish_state(&tx, ...)` mismatched `mpsc::Sender` vs
  `crossbeam_channel::Sender`). That file is not in this diff and the error predates this change, so the
  lib test binary cannot build on this branch as it stands.
- Mirror harness (constants and helpers copied verbatim from `lib.rs`, compiled with rustc): **PASS**.
  Night ambient 24.89, day 80.0, endpoint and clear-colour assertions hold.

## Caveats

- The new unit tests have not run under cargo because of the pre-existing `ws_client.rs` break. Fixing
  that is outside this lane; it needs an owner decision on the channel type.
- Both `update_lighting` (atmosphere, sun up to 15000 lux) and `update_presentation_lighting` write sun
  illuminance and ambient each frame in the `bevy_window` binary. Their ordering decides which one wins.
  I did not change that ordering. Verify visually in a sandbox, not on the main machine.
- Physical units: the ambient numbers are Bevy `GlobalAmbientLight` brightness values, not lux. I
  matched them to the engine default only.

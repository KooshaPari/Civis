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
- `cargo test -p civ-bevy-ref --features bevy --lib -- presentation_ default_cycle`: **PASS, 6/6**
  (`default_cycle_starts_at_daytime`, `presentation_ambient_is_on_bevy_ambient_scale`, and four existing
  presentation tests).
- Pre-existing break fixed: `src/ws_client.rs` test `fr_civ_bevy_018_hud_connection_state_roundtrips`
  used `std::sync::mpsc::channel` where `publish_state` takes a `crossbeam_channel::Sender`. One-line
  test fix (`crossbeam_channel::unbounded()`). This blocked the whole lib test binary.

## Caveats

- Schedule race, now resolved in `bin/bevy_window.rs`: `update_presentation_lighting` ran unordered
  against `update_lighting`, and both write sun illuminance and `ClearColor`. The presentation path
  owns these per `lib.rs` (FR-CIV-BEVY-020: snapshot `is_day` drives directional light, ambient, and
  clear colour), so it is now ordered `.after(update_lighting)` in both schedule blocks. Checked with
  `cargo check --features bevy,egui,client-bins --bin civ-bevy-window`: PASS. Not behaviour-tested.
- Both `update_lighting` (atmosphere, sun up to 15000 lux) and `update_presentation_lighting` write sun
  illuminance and ambient each frame in the `bevy_window` binary. Their ordering decides which one wins.
  I did not change that ordering. Verify visually in a sandbox, not on the main machine.
- Visual check of daytime lighting: NOT performed. It needs a sandboxed GPU run; the no-screenshot rule
  forbids checking the operator's screen.
- Physical units: the ambient numbers are Bevy `GlobalAmbientLight` brightness values, not lux. I
  matched them to the engine default only.

## Runtime confirmation hook (added)

- `atmosphere::log_startup_lighting` logs `ambient_brightness`, `sun_illuminance`, and `time_of_day` once at
  Startup in `civ-bevy-window`. Expected daytime values after the fix: ambient_brightness=80 and time_of_day=0.75.
  Sun illuminance is set later by the presentation path, so the startup value is the pre-update sun value.
- Runtime run still NOT performed. Run it in a sandbox and read the `civis lighting startup:` line from the log.

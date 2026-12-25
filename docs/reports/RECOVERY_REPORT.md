# RECOVERY_REPORT: Civis UI menus (feat/ui-menus-settings)

Host: desk-win (native Windows). Worktree: C:\Users\koosh\CodeProjects\Civis-ui-menus. Target dir: E:\civis-target-ui.

## Scope done

- clients/bevy-ref/src/ui_theme.rs (only file touched by this lane):
    - Font asset dir resolution falls back to cwd and exe-relative paths.
    - New `UiThemeSet` SystemSet, `ensure_theme_applied(ctx)` (one-time per context via temp flag), and `ensure_theme_system` for EguiPrimaryContextPass.
    - `apply_theme` sets `animation_time = 0.14`.
    - Reusable widget primitives: pill*button, badge, section_header, kv_row, glass_panel, tab_rail_item, segmented_control, setting_row*{segmented,toggle,slider,slider_u32}, gloss_sheen_40, smooth_hover_factor, lerp_color.
    - Two new unit tests (theme flag/visuals, graphite ramp).

## Verification

- `cargo check --bin civ-standalone --features "bevy egui client-bins"`: PASS (only pre-existing `winresource` unused-dep warning).
- `cargo test --lib ui_theme`: FAIL to compile, pre-existing. `clients/bevy-ref/src/ws_client.rs:1296` passes `&Sender<_>` where `&Sender<WsConnectionState>` is expected. ws_client.rs is unchanged from HEAD, so the test target cannot build on this branch regardless of this diff. The new ui_theme tests were not executed.

## Not done (remaining scope)

- Settings-open gating: reviewed pause-menu Settings path in menus.rs (draw_pause_menu). `settings_is_open` reads `GameSettings.open` first and mirrors into `SettingsOpen`, which looks coherent. No defect was reproduced, so no change was made.
- EguiPrimaryContextPass audit (no `.after(UiThemeSet)` ordering applied). Registrations found in roughly 40 files, including: controls_help, diplomacy_ui, emergence_dashboard, entity_inspector, event_feed, faction_hud (x2), game_laws, game_ui, gameplay_hud, god_actions, graphics_settings, holo_minimap, holocron_panel, info_views, inspect, map2d, material_brush_ui, menus, notifications, outcome_overlay, party_actions, replay_controls, sandbox_event_feed, save_load_ui, scenario_objective_hud, scenario_objectives, script_hud, settings_ui, tech_tree_ui, terraform_brush, world_faction_glyphs. Several files still call their own `apply_theme` each frame (game_laws, graphics_settings, material_brush_ui, notifications (twice), settings_ui, game_ui). Those are the flicker sources to migrate to `ensure_theme_system` in a follow-up.
- `ensure_theme_system` is not yet registered anywhere, and `UiThemeSet` has no consumers yet.
- Full New World UI redesign: out of scope.

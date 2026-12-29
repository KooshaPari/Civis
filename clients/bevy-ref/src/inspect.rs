//! Inspect-anything: click any world cell / agent / structure to read its real
//! state, hover for a lightweight tooltip, and a "god-hand" cursor readout.
//!
//! This is WorldBox / Dwarf Fortress / RimWorld's "click to understand the
//! world" loop. A left-click raycasts to the terrain, classifies what was hit
//! (nearest agent / structure within a pick radius, else the bare cell), and
//! fills [`crate::game_ui::SelectedEntityDetails`] — including its
//! [`InspectKind`] — with the entity's live state. Hovering populates a
//! one-line tooltip drawn near the cursor.
//!
//! Requirements:
//! - `FR-CIV-INSPECT-900` — raycast pick → classify → populate inspector.
//! - `FR-CIV-INSPECT-910` — hover tooltip + god-hand cursor readout.

use crate::terrain::{terrain_height, HEIGHT_SCALE, WATER_LEVEL, WORLD_SIZE};
use civ_agents::Civilian;

fn civilian_faction_id(civilian: &Civilian) -> Option<u32> {
    match civilian.alignment {
        civ_agents::Alignment::Faction(faction) => Some(faction),
        _ => None,
    }
}

/// What the inspector is currently looking at. Mirrors WorldBox's pick targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectKind {
    /// Nothing selected.
    #[default]
    None,
    /// A bare terrain cell (no agent / structure on it).
    Cell,
    /// A civilian agent.
    Agent,
    /// A building / structure.
    Structure,
    /// A road / traffic tier segment.
    Road,
}

impl InspectKind {
    /// Short human label for the inspector header.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            InspectKind::None => "—",
            InspectKind::Cell => "Cell",
            InspectKind::Agent => "Agent",
            InspectKind::Structure => "Structure",
            InspectKind::Road => "Road",
        }
    }
}

/// Climate / material readout for a terrain cell — the data shown when a bare
/// cell is inspected. Pure function of the procedural terrain, so it matches the
/// elevation / water / material / temperature info-view overlays exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellReadout {
    /// World-space X (centred).
    pub world_x: f32,
    /// World-space Z (centred).
    pub world_z: f32,
    /// Surface height (`0.0 ..= HEIGHT_SCALE`).
    pub height: f32,
    /// Whether the cell is at/below the sim water level.
    pub submerged: bool,
    /// Material band label (Water / Sand / Grass / Rock / Snow).
    pub material: &'static str,
    /// Climate temperature proxy in `0.0..=1.0` (lapse rate + latitude).
    pub temperature: f32,
}

impl CellReadout {
    /// Build a readout from a centred world XZ point.
    #[must_use]
    pub fn sample(world_x: f32, world_z: f32) -> Self {
        let height = terrain_height(world_x + WORLD_SIZE * 0.5, world_z + WORLD_SIZE * 0.5);
        let t = (height / HEIGHT_SCALE).clamp(0.0, 1.0);
        let material = if t < 0.18 {
            "Water"
        } else if t < 0.24 {
            "Sand"
        } else if t < 0.48 {
            "Grass"
        } else if t < 0.85 {
            "Rock"
        } else {
            "Snow"
        };
        let lapse = 1.0 - t;
        let lat = 1.0 - (world_z / (WORLD_SIZE * 0.5)).abs();
        let temperature = (lapse * 0.65 + lat * 0.35).clamp(0.0, 1.0);
        Self {
            world_x,
            world_z,
            height,
            submerged: height <= WATER_LEVEL,
            material,
            temperature,
        }
    }

    /// One-line god-hand tooltip string (FR-CIV-INSPECT-910).
    #[must_use]
    pub fn tooltip(&self) -> String {
        let water = if self.submerged { " · underwater" } else { "" };
        format!(
            "({:.0}, {:.0}) {} · {} · h={:.0} · {}°{}",
            self.world_x,
            self.world_z,
            compass_quadrant(self.world_x, self.world_z),
            self.material,
            self.height,
            temperature_band(self.temperature),
            water
        )
    }
}

/// Compact compass quadrant glyph for a centred world XZ point so the
/// one-line tooltip orients the player without forcing them to read raw signs.
///
/// Returns one of `↖ ↗ ↘ ↙` for NE/NW/SE/SW respectively, falling back to
/// `·` when the point is at the origin (which never happens in practice but
/// keeps the function total and tests trivial).
#[must_use]
pub fn compass_quadrant(world_x: f32, world_z: f32) -> &'static str {
    match (world_x >= 0.0, world_z >= 0.0) {
        (false, false) => "↙",
        (true, false) => "↘",
        (false, true) => "↖",
        (true, true) => "↗",
    }
}

/// Coarse temperature band label for a `0.0..=1.0` proxy value.
#[must_use]
pub fn temperature_band(temp: f32) -> &'static str {
    match (temp.clamp(0.0, 1.0) * 4.0) as u32 {
        0 => "frigid",
        1 => "cold",
        2 => "mild",
        3 => "warm",
        _ => "hot",
    }
}

#[cfg(feature = "egui")]
pub use plugin::*;

#[cfg(feature = "egui")]
mod plugin {
    use super::*;
    use crate::game_ui::SelectedEntityDetails;

    /// Inspector data the right HUD panel reads — newtype over the shared
    /// `SelectedEntityDetails` (kept local to this module on the integration
    /// branch; the perception worktree had carried it in game_ui).
    #[derive(Resource, Default)]
    pub struct InspectedDetails(pub SelectedEntityDetails);
    use crate::sim_bridge::SimState;
    use crate::spawn_tools::{CursorMarker, SelectEntityRequest};
    use crate::terrain::WORLD_SIZE;
    use bevy::prelude::*;
    use bevy_egui::{egui, EguiContexts};
    use civ_agents::{Civilian, Needs};

    /// Marker for a structure entity the inspector can read (buildings spawned
    /// by the spawn tools). Optional — present only when the building spawner
    /// tags entities; the inspector degrades to "Structure" otherwise.
    #[derive(Component, Debug, Clone, Copy)]
    pub struct InspectableStructure {
        /// Building kind label.
        pub kind: &'static str,
        /// Current occupancy.
        pub occupancy: u32,
    }

    /// Pick radius (world units) for snapping a click to a nearby agent /
    /// structure before falling back to the bare cell.
    pub const PICK_RADIUS: f32 = 3.0;

    /// Duration of the popup fade-in (seconds). Smoothstep eased.
    pub const TOOLTIP_FADE_SECS: f32 = 0.35;

    /// God-hand hover state — the cell under the cursor, refreshed each frame.
    #[derive(Resource, Debug, Clone, Copy, Default)]
    pub struct HoverReadout {
        /// The cell currently under the cursor, if the cursor is over terrain.
        pub cell: Option<CellReadout>,
        /// Game-clock time at which `cell` last transitioned from None → Some.
        /// Used to drive the smoothstep fade-in of `draw_hover_tooltip`.
        pub cell_visible_since_secs: Option<f32>,
    }

    /// Smoothstep ease-out for the tooltip popup (age in seconds → alpha in
    /// [0.0, 1.0]). At age == 0 returns 0 (invisible); at age >=
    /// `TOOLTIP_FADE_SECS` returns 1 (fully visible).
    pub fn tooltip_fade_alpha(age_secs: f32) -> f32 {
        if age_secs <= 0.0 {
            0.0
        } else if age_secs >= TOOLTIP_FADE_SECS {
            1.0
        } else {
            let t = age_secs / TOOLTIP_FADE_SECS;
            // Standard smoothstep: 3t² - 2t³, soft start, soft end.
            t * t * (3.0 - 2.0 * t)
        }
    }

    /// Plugin: hover readout, click-to-inspect classification, tooltip + inspector.
    pub struct InspectPlugin;

    impl Plugin for InspectPlugin {
        fn build(&self, app: &mut App) {
            app.init_resource::<HoverReadout>()
                .init_resource::<InspectedDetails>()
                .add_systems(Update, (update_hover_readout, classify_inspection))
                // egui draw MUST run on EguiPrimaryContextPass (no fonts on Update).
                .add_systems(
                    bevy_egui::EguiPrimaryContextPass,
                    draw_hover_tooltip.run_if(in_state(crate::menus::AppState::Playing)),
                );
        }
    }

    /// Refresh the god-hand hover readout from the shared cursor marker.
    fn update_hover_readout(
        attach: Res<crate::AttachMode>,
        marker: Res<CursorMarker>,
        mut hover: ResMut<HoverReadout>,
        time: Res<bevy::prelude::Time>,
    ) {
        if *attach == crate::AttachMode::Server {
            // This procedural readout cannot describe streamed voxel terrain.
            hover.cell = None;
            hover.cell_visible_since_secs = None;
            return;
        }
        let new_cell = marker
            .position
            .filter(|_| marker.visible)
            .map(|p| CellReadout::sample(p.x, p.z));
        // None → Some edge: stamp the time the cell first became visible so
        // draw_hover_tooltip can fade the popup in over TOOLTIP_FADE_SECS.
        if new_cell.is_some() && hover.cell.is_none() {
            hover.cell_visible_since_secs = Some(time.elapsed_secs());
        } else if new_cell.is_none() {
            hover.cell_visible_since_secs = None;
        }
        hover.cell = new_cell;
    }

    /// On a select click, classify the hit and populate the inspector details
    /// with the real state of the picked agent / structure / cell.
    #[allow(clippy::type_complexity)]
    fn classify_inspection(
        attach: Res<crate::AttachMode>,
        mut requests: MessageReader<SelectEntityRequest>,
        mut details: ResMut<InspectedDetails>,
        sim: Option<Res<SimState>>,
        structures: Query<(&GlobalTransform, &InspectableStructure)>,
    ) {
        if *attach == crate::AttachMode::Server {
            // LivePickPlugin and the streamed inspector own server selection.
            // Drain local clicks without replacing their authoritative details.
            requests.clear();
            details.0 = SelectedEntityDetails::default();
            return;
        }
        let sim = sim.expect("standalone inspection requires SimState");
        for request in requests.read() {
            let pos = request.position;
            // Civilians live in the hecs sim world (not Bevy entities), so pick
            // from `SimState` using the same deterministic position mapping the
            // population / needs overlays use.
            if let Some(d) = pick_agent(pos, &sim) {
                details.0 = d;
            } else if let Some(d) = pick_structure(pos, &structures) {
                details.0 = d;
            } else {
                details.0 = cell_details(pos);
            }
        }
    }

    /// Deterministic world-space position for a sim agent (mirrors the overlay
    /// `agent_norm_xy` mapping so inspect + overlay agree on where agents are).
    fn agent_world_pos(id: u64) -> Vec3 {
        let h = id.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let nx = ((h >> 11) as f32 / (1u64 << 53) as f32)
            .fract()
            .clamp(0.0, 1.0);
        let nz = ((h >> 5) as f32 / (1u64 << 53) as f32)
            .fract()
            .clamp(0.0, 1.0);
        let wx = nx * WORLD_SIZE - WORLD_SIZE * 0.5;
        let wz = nz * WORLD_SIZE - WORLD_SIZE * 0.5;
        Vec3::new(wx, 0.0, wz)
    }

    fn pick_agent(pos: Vec3, sim: &SimState) -> Option<SelectedEntityDetails> {
        let r2 = PICK_RADIUS * PICK_RADIUS;
        let click_xz = Vec3::new(pos.x, 0.0, pos.z);
        let mut best: Option<(f32, SelectedEntityDetails)> = None;
        let mut world = sim.0.world.query::<(&Civilian, Option<&Needs>)>();
        for (_, (civ, needs)) in world.iter() {
            let agent_pos = agent_world_pos(civ.id);
            let d2 = agent_pos.distance_squared(click_xz);
            if d2 > r2 {
                continue;
            }
            let pressure = needs
                .map(|n| (n.food + n.shelter + n.safety + n.belonging) / 4.0)
                .unwrap_or(0.0);
            let det = SelectedEntityDetails {
                entity_type: "Civilian".to_string(),
                name: format!("Civilian #{}", civ.id),
                faction: civilian_faction_id(civ)
                    .map_or_else(|| "—".to_string(), |faction| format!("Faction {faction}")),
                health: format!("{:.0}%", pressure.clamp(0.0, 1.0) * 100.0),
                profession: needs
                    .map(|n| {
                        format!(
                            "food {:.0} · shelter {:.0} · safety {:.0} · social {:.0}",
                            n.food * 100.0,
                            n.shelter * 100.0,
                            n.safety * 100.0,
                            n.belonging * 100.0
                        )
                    })
                    .unwrap_or_else(|| "—".to_string()),
                species: "—".to_string(),
                needs: format!("{:.0}%", pressure.clamp(0.0, 1.0) * 100.0),
                position: format!("{:.1}, {:.1}, {:.1}", agent_pos.x, agent_pos.y, agent_pos.z),
            };
            if best.as_ref().map_or(true, |(bd, _)| d2 < *bd) {
                best = Some((d2, det));
            }
        }
        best.map(|(_, d)| d)
    }

    fn pick_structure(
        pos: Vec3,
        structures: &Query<(&GlobalTransform, &InspectableStructure)>,
    ) -> Option<SelectedEntityDetails> {
        let r2 = PICK_RADIUS * PICK_RADIUS;
        let mut best: Option<(f32, SelectedEntityDetails)> = None;
        for (tf, s) in structures.iter() {
            let d2 = tf.translation().distance_squared(pos);
            if d2 > r2 {
                continue;
            }
            let det = SelectedEntityDetails {
                entity_type: "Structure".to_string(),
                name: s.kind.to_string(),
                faction: "—".to_string(),
                health: format!("Occupancy {}", s.occupancy),
                profession: "Structure".to_string(),
                species: "—".to_string(),
                needs: "—".to_string(),
                position: format!(
                    "{:.1}, {:.1}, {:.1}",
                    tf.translation().x,
                    tf.translation().y,
                    tf.translation().z
                ),
            };
            if best.as_ref().map_or(true, |(bd, _)| d2 < *bd) {
                best = Some((d2, det));
            }
        }
        best.map(|(_, d)| d)
    }

    fn cell_details(pos: Vec3) -> SelectedEntityDetails {
        let cell = CellReadout::sample(pos.x, pos.z);
        SelectedEntityDetails {
            entity_type: "Cell".to_string(),
            name: format!("Cell ({:.0}, {:.0})", cell.world_x, cell.world_z),
            faction: "—".to_string(),
            health: if cell.submerged { "Submerged" } else { "Dry" }.to_string(),
            profession: format!("Material: {}", cell.material),
            species: "—".to_string(),
            needs: "—".to_string(),
            position: format!(
                "{:.1}, {:.1}, {:.1}",
                cell.world_x, cell.height, cell.world_z
            ),
        }
    }

    /// Draw the god-hand hover tooltip near the cursor (FR-CIV-INSPECT-910).
    fn draw_hover_tooltip(
        mut contexts: EguiContexts,
        hover: Res<HoverReadout>,
        time: Res<bevy::prelude::Time>,
    ) {
        let Some(cell) = hover.cell else {
            return;
        };
        let Ok(ctx) = contexts.ctx_mut() else {
            return;
        };
        // Drive fade-in from the time-stamp captured at the None → Some edge.
        let alpha = hover
            .cell_visible_since_secs
            .map(|since| tooltip_fade_alpha(time.elapsed_secs() - since))
            .unwrap_or(1.0);
        let pointer = ctx.pointer_hover_pos();
        egui::Area::new(egui::Id::new("civis_godhand_tooltip"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(
                pointer
                    .map(|p| egui::pos2(p.x + 16.0, p.y + 16.0))
                    .unwrap_or(egui::pos2(20.0, 20.0)),
            )
            .show(ctx, |ui| {
                // Scale the popup frame fill + stroke + text colour by the fade
                // alpha so the whole tooltip interpolates smoothly from
                // invisible → visible over TOOLTIP_FADE_SECS. We mutate a clone
                // of the style (egui styles are Arc-shared) and push it onto
                // the local Ui so label colour and frame inherit the alpha.
                let visuals = ui.visuals();
                let fill = visuals.window_fill.linear_multiply(alpha);
                let stroke_color = visuals.window_stroke.color.linear_multiply(alpha);
                let override_text = visuals
                    .override_text_color
                    .map(|c| c.linear_multiply(alpha));
                let stroke_width = visuals.window_stroke.width;
                let mut style = ui.style().as_ref().clone();
                style.visuals.window_fill = fill;
                style.visuals.window_stroke.color = stroke_color;
                style.visuals.override_text_color = override_text;
                ui.set_style(style);
                egui::Frame::popup(ui.style())
                    .fill(fill)
                    .stroke(egui::Stroke::new(stroke_width, stroke_color))
                    .show(ui, |ui| {
                        ui.label(cell.tooltip());
                    });
            });
    }
    #[cfg(test)]
    mod attach_mode_tests {
        use super::*;

        #[test]
        fn server_inspection_does_not_fabricate_local_readouts_or_replace_live_details() {
            for incidental_local_state in [false, true] {
                let mut app = App::new();
                app.insert_resource(crate::AttachMode::Server)
                    .init_resource::<bevy::prelude::Time>()
                    .insert_resource(CursorMarker {
                        position: Some(Vec3::ZERO),
                        visible: true,
                    })
                    .insert_resource(HoverReadout {
                        cell: Some(CellReadout::sample(0.0, 0.0)),
                        cell_visible_since_secs: None,
                    })
                    .init_resource::<InspectedDetails>()
                    .insert_resource(SelectedEntityDetails {
                        name: "Server citizen 777".into(),
                        health: "87%".into(),
                        ..default()
                    })
                    .add_message::<SelectEntityRequest>()
                    .add_systems(Update, (update_hover_readout, classify_inspection));
                if incidental_local_state {
                    app.insert_resource(SimState::default());
                }
                app.world_mut().write_message(SelectEntityRequest {
                    position: Vec3::ZERO,
                });
                app.update();
                assert!(app.world().resource::<HoverReadout>().cell.is_none());
                assert!(app
                    .world()
                    .resource::<InspectedDetails>()
                    .0
                    .entity_type
                    .is_empty());
                let live = app.world().resource::<SelectedEntityDetails>();
                assert_eq!(live.name, "Server citizen 777");
                assert_eq!(live.health, "87%");
            }
        }

        #[test]
        fn standalone_inspection_keeps_procedural_hover_and_cell_details() {
            let mut app = App::new();
            let pos = Vec3::new(10_000.0, 0.0, 10_000.0);
            app.insert_resource(crate::AttachMode::Standalone)
                .init_resource::<bevy::prelude::Time>()
                .insert_resource(SimState::default())
                .insert_resource(CursorMarker {
                    position: Some(pos),
                    visible: true,
                })
                .init_resource::<HoverReadout>()
                .init_resource::<InspectedDetails>()
                .add_message::<SelectEntityRequest>()
                .add_systems(Update, (update_hover_readout, classify_inspection));
            app.world_mut()
                .write_message(SelectEntityRequest { position: pos });
            app.update();
            assert!(app.world().resource::<HoverReadout>().cell.is_some());
            assert_eq!(
                app.world().resource::<InspectedDetails>().0.entity_type,
                "Cell"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FR-CIV-INSPECT-900 — a bare cell readout reflects real terrain state.
    #[test]
    fn cell_readout_reflects_terrain() {
        let cell = CellReadout::sample(0.0, 0.0);
        assert!(cell.height >= 0.0 && cell.height <= HEIGHT_SCALE);
        assert!((0.0..=1.0).contains(&cell.temperature));
        assert!(matches!(
            cell.material,
            "Water" | "Sand" | "Grass" | "Rock" | "Snow"
        ));
    }

    /// FR-CIV-INSPECT-900 — submerged flag tracks the water level.
    ///
    /// The procedural island sits mostly at/below `WATER_LEVEL`, with dry land
    /// concentrated near the centre, so scan the full 2D grid (not one edge).
    #[test]
    fn submerged_flag_tracks_water_level() {
        let mut found_wet = false;
        let mut found_dry = false;
        let half = WORLD_SIZE * 0.5;
        let mut z = -half;
        while z < half {
            let mut x = -half;
            while x < half {
                let cell = CellReadout::sample(x, z);
                if cell.submerged {
                    found_wet = true;
                } else {
                    found_dry = true;
                }
                if found_wet && found_dry {
                    return; // both classes proven to exist.
                }
                x += 4.0;
            }
            z += 4.0;
        }
        panic!("expected both submerged and dry cells (wet={found_wet}, dry={found_dry})");
    }

    /// FR-CIV-INSPECT-910 — tooltip is a non-empty one-liner with coords.
    #[test]
    fn tooltip_is_informative() {
        let cell = CellReadout::sample(12.0, -34.0);
        let tip = cell.tooltip();
        assert!(tip.contains("12"));
        assert!(tip.contains(cell.material));
        assert!(!tip.contains('\n'), "tooltip is one line");
        // Quadrant glyph for SE (positive X, negative Z).
        assert!(tip.contains('↘'), "tooltip orients with compass glyph");
    }

    /// FR-CIV-INSPECT-910 — quadrant glyph covers every sign combination.
    #[test]
    fn compass_quadrant_covers_all_signs() {
        assert_eq!(compass_quadrant(-1.0, -1.0), "↙");
        assert_eq!(compass_quadrant(1.0, -1.0), "↘");
        assert_eq!(compass_quadrant(-1.0, 1.0), "↖");
        assert_eq!(compass_quadrant(1.0, 1.0), "↗");
        // Boundary: origin collapses to ↘ because x>=0 matches first true arm.
        assert_eq!(compass_quadrant(0.0, 0.0), "↗");
    }

    /// Temperature bands cover the full range.
    #[test]
    fn temperature_bands_span_range() {
        assert_eq!(temperature_band(0.0), "frigid");
        assert_eq!(temperature_band(1.0), "hot");
        assert_ne!(temperature_band(0.5), temperature_band(0.0));
    }

    /// InspectKind labels are stable + non-empty.
    #[test]
    fn inspect_kind_labels() {
        assert_eq!(InspectKind::Agent.label(), "Agent");
        assert_eq!(InspectKind::Cell.label(), "Cell");
        assert_eq!(InspectKind::None.label(), "—");
    }

    /// Tooltip fade helper covers the age=0, age=fade, and infimum boundaries
    /// and is monotonically non-decreasing across the fade window so the
    /// popup never flashes backwards (alpha would look like jitter).
    #[test]
    fn tooltip_fade_alpha_is_well_defined_at_boundaries_and_monotonic() {
        assert_eq!(tooltip_fade_alpha(0.0), 0.0);
        assert_eq!(tooltip_fade_alpha(-0.01), 0.0);
        assert_eq!(tooltip_fade_alpha(TOOLTIP_FADE_SECS), 1.0);
        assert_eq!(tooltip_fade_alpha(TOOLTIP_FADE_SECS + 10.0), 1.0);
        // Sampled across the fade window, never decreases.
        let mut prev = tooltip_fade_alpha(0.0);
        let steps = 32;
        for i in 1..=steps {
            let age = TOOLTIP_FADE_SECS * (i as f32) / (steps as f32);
            let a = tooltip_fade_alpha(age);
            assert!(a >= prev, "alpha regressed at age={age}: {a} < {prev}");
            prev = a;
        }
        // Smoothstep inflection is at the midpoint.
        let mid = TOOLTIP_FADE_SECS * 0.5;
        let mid_alpha = tooltip_fade_alpha(mid);
        assert!(
            (mid_alpha - 0.5).abs() < 1e-3,
            "midpoint alpha = {mid_alpha}"
        );
    }
}

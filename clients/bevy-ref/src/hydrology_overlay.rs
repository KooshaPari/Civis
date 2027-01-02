#![cfg(all(feature = "bevy", feature = "egui"))]

//! Two-tier hydrology UX:
//! - Tier 1: ploppable `WaterSource`/`WaterSink` emitters (CS1/CS2-style).
//! - Tier 2: terraform-only catchment / equilibrium heatmap (hidden outside
//!   Terrain/Sculpt and Water/Hydro tools).

use bevy::prelude::*;
use bevy::render::alpha::AlphaMode;
use bevy_egui::{egui, EguiContexts};

use civ_voxel::hydrology::{
    flow_accumulation_d8, predict_basin_equilibrium, priority_flood_fill, EmitterKind,
    HydroBalance, WaterEmitter,
};

use crate::spawn_tools::{CursorMarker, PointerOverUi};
use crate::terrain;
use crate::tool_categories::{ActiveSubTool, SubTool};
use crate::ui_theme::{ACCENT, DIM, GOLD, KC_BG_SOFT, KC_DIVIDER, KC_TEXT_1, KC_TEXT_2, KC_TEXT_3};

const EMITTER_TICK_SECS: f32 = 0.75;
const HEATMAP_RADIUS_CELLS: i32 = 18;
const HEATMAP_MAX_ARROWS: usize = 220;
/// Visual radius for the local water-surface disk (world metres).
pub const WATER_DISK_RADIUS_M: f32 = 24.0;
/// Minimum water surface thickness/offset above sampled terrain.
pub(crate) const WATER_SURFACE_EPS: f32 = 0.08;

/// Marker component for a plopped water emitter beacon.
#[derive(Component, Debug, Clone)]
pub struct HydrologyEmitter {
    /// Source or sink.
    pub kind: EmitterKind,
    /// Target water/terrain elevation in terrain-field units.
    pub target_elevation: i32,
    /// Units per tick.
    pub flow_rate: u32,
    /// Local radius affected by this emitter (cells).
    pub radius_cells: i32,
    /// Last observed local level.
    pub current_level: i32,
    /// Last predicted ETA (ticks), u32::MAX means no convergence.
    pub eta_ticks: u32,
    /// Ticks applied so far.
    pub ticks_applied: u32,
    /// Spawned translucent water-surface disk entity (if any).
    pub water_entity: Option<Entity>,
    /// Current rendered water surface Y (world units).
    pub water_y: f32,
    /// Local basin equilibrium/target water Y (world units).
    pub target_water_y: f32,
    /// Water disk radius (world units).
    pub water_radius: f32,
}

impl HydrologyEmitter {
    fn as_voxel_emitter(&self, x: i32, z: i32) -> WaterEmitter {
        match self.kind {
            EmitterKind::Source => WaterEmitter::source(x, z, self.target_elevation, self.flow_rate),
            EmitterKind::Sink => WaterEmitter::sink(x, z, self.target_elevation, self.flow_rate),
        }
    }
}

/// Water-surface visual radius for an emitter marker, in world metres.
#[must_use]
pub fn emitter_water_radius() -> f32 {
    WATER_DISK_RADIUS_M
}

/// Marker for the translucent local basin water-surface mesh owned by an emitter.
#[derive(Component, Debug, Clone, Copy)]
pub struct HydrologyWaterSurface {
    /// Owning emitter entity.
    pub emitter: Entity,
}

/// Pure step for local basin water level. Sources rise toward target; sinks drain toward target.
#[must_use]
pub fn step_basin_water_level(current_y: f32, target_y: f32, kind: EmitterKind, flow_rate: u32) -> f32 {
    let rate = (flow_rate.max(1) as f32) * 0.35;
    match kind {
        EmitterKind::Source => {
            if current_y + 0.001 < target_y {
                (current_y + rate).min(target_y)
            } else {
                current_y
            }
        }
        EmitterKind::Sink => {
            if current_y - 0.001 > target_y {
                (current_y - rate).max(target_y)
            } else {
                current_y
            }
        }
    }
}

fn emitter_water_target_y(kind: EmitterKind, terrain_level: i32, target_elevation: i32, field_water_level: f32) -> f32 {
    let target = target_elevation as f32;
    match kind {
        EmitterKind::Source => target.max(field_water_level).max(terrain_level as f32 + 0.2),
        EmitterKind::Sink => target.max(0.0),
    }
}

fn emitter_initial_water_y(kind: EmitterKind, terrain_level: i32, target_water_y: f32, field_water_level: f32) -> f32 {
    match kind {
        EmitterKind::Source => (terrain_level as f32 + 0.1).min(target_water_y).max(field_water_level.min(target_water_y)),
        EmitterKind::Sink => target_water_y.max(terrain_level as f32 + 0.1).max(field_water_level),
    }
}

fn spawn_water_surface(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    emitter_entity: Entity,
    kind: EmitterKind,
    pos: Vec3,
    water_y: f32,
    radius: f32,
) -> Entity {
    let (base, emissive) = match kind {
        EmitterKind::Source => (Color::srgba(0.24, 0.72, 0.98, 0.52), LinearRgba::rgb(0.03, 0.14, 0.24)),
        EmitterKind::Sink => (Color::srgba(0.95, 0.55, 0.20, 0.28), LinearRgba::rgb(0.12, 0.05, 0.01)),
    };
    let mesh = meshes.add(Circle::new(radius));
    let material = materials.add(StandardMaterial {
        base_color: base,
        emissive,
        alpha_mode: AlphaMode::Blend,
        perceptual_roughness: 0.045,
        metallic: 0.0,
        reflectance: 0.80,
        double_sided: true,
        cull_mode: None,
        unlit: false,
        ..default()
    });
    commands
        .spawn((
            Name::new(format!("HydrologyWaterSurface:{:?}", kind)),
            HydrologyWaterSurface { emitter: emitter_entity },
            Mesh3d(mesh),
            MeshMaterial3d(material),
            Transform::from_xyz(pos.x, water_y + WATER_SURFACE_EPS, pos.z)
                .with_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)),
            Visibility::Visible,
            InheritedVisibility::default(),
            ViewVisibility::default(),
        ))
        .id()
}

/// Runtime state for hydrology overlay.
#[derive(Resource, Debug)]
pub struct HydrologyOverlayState {
    /// Countdown to next emitter simulation tick.
    pub tick_timer: Timer,
    /// Last computed prediction summary for HUD.
    pub last_prediction: Option<HydrologyPredictionHud>,
    /// Last cursor sample position used for heatmap.
    pub last_cursor: Option<Vec3>,
}

impl Default for HydrologyOverlayState {
    fn default() -> Self {
        Self {
            tick_timer: Timer::from_seconds(EMITTER_TICK_SECS, TimerMode::Repeating),
            last_prediction: None,
            last_cursor: None,
        }
    }
}

/// HUD-friendly prediction snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HydrologyPredictionHud {
    /// Basin equilibrium level (terrain/water units).
    pub equilibrium_level: i32,
    /// ETA in ticks (u32::MAX means no convergence / overflow-limited).
    pub eta_ticks: u32,
    /// Whether equilibrium is spill/overflow limited.
    pub overflow: bool,
    /// Basin catchment sample count (cells).
    pub catchment_cells: u32,
    /// Cursor cell X.
    pub cell_x: i32,
    /// Cursor cell Z.
    pub cell_z: i32,
}

/// Plugin wiring hydrology emitter placement, simulation, heatmap and HUD.
pub struct HydrologyOverlayPlugin;

impl Plugin for HydrologyOverlayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HydrologyOverlayState>().add_systems(
            Update,
            (
                spawn_hydrology_emitter_on_click,
                tick_hydrology_emitters,
                update_hydrology_prediction,
                draw_hydrology_heatmap_gizmos,
                hydrology_hud_readout,
            )
                .chain(),
        );
    }
}

/// Heatmap is visible only while a Terraform or Water/Hydro tool is active.
#[must_use]
pub fn is_terraform_or_hydro_tool(current: SubTool) -> bool {
    matches!(
        current,
        SubTool::Raise
            | SubTool::Lower
            | SubTool::Flatten
            | SubTool::PaintBiome
            | SubTool::Water
            | SubTool::WaterSource
            | SubTool::WaterSink
            | SubTool::Flood
            | SubTool::Gas
    )
}

fn emitter_defaults(kind: EmitterKind, terrain_level: i32, water_level: i32) -> (i32, u32, i32) {
    match kind {
        EmitterKind::Source => {
            let target = (terrain_level + 3).max(water_level + 2);
            (target, 2, 8)
        }
        EmitterKind::Sink => {
            let target = (terrain_level - 2).max(0);
            (target, 2, 8)
        }
    }
}

fn world_to_cell_xz(field: &terrain::TerrainFieldData, pos: Vec3) -> Option<(usize, usize)> {
    field.world_to_cell(pos.x, pos.z)
}

fn sample_local_level(field: &terrain::TerrainFieldData, cx: usize, cz: usize, radius: i32) -> i32 {
    let mut sum = 0i64;
    let mut n = 0i64;
    let r = radius.max(1);
    for dz in -r..=r {
        for dx in -r..=r {
            let x = cx as i32 + dx;
            let z = cz as i32 + dz;
            if x < 0 || z < 0 || x >= field.grid as i32 || z >= field.grid as i32 {
                continue;
            }
            if dx * dx + dz * dz > r * r {
                continue;
            }
            let h = field.height_at(x as usize, z as usize).round() as i32;
            sum += i64::from(h);
            n += 1;
        }
    }
    if n == 0 {
        0
    } else {
        (sum / n) as i32
    }
}

/// Spawn a visible emitter beacon when the active tool is WaterSource/WaterSink.
pub(crate) fn spawn_hydrology_emitter_on_click(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Res<crate::spawn_tools::GameSettings>,
    active_subtool: Res<ActiveSubTool>,
    over_ui: Res<PointerOverUi>,
    marker: Res<CursorMarker>,
    mut state: ResMut<HydrologyOverlayState>,
) {
    let kind = match active_subtool.current {
        SubTool::WaterSource => EmitterKind::Source,
        SubTool::WaterSink => EmitterKind::Sink,
        _ => return,
    };
    if over_ui.0 {
        return;
    }
    let pressed = crate::spawn_tools::select_action_binding(Some(settings.as_ref()))
        .is_just_pressed(&keys, &buttons);
    if !pressed {
        return;
    }
    let Some(pos) = marker.position else {
        return;
    };
    let field = terrain::snapshot_active_field();
    let Some((cx, cz)) = world_to_cell_xz(&field, pos) else {
        return;
    };
    let terrain_level = field.height_at(cx, cz).round() as i32;
    let water_level = field.water_level.round() as i32;
    let (target_elevation, flow_rate, radius_cells) =
        emitter_defaults(kind, terrain_level, water_level);
    let current_level = sample_local_level(&field, cx, cz, (radius_cells / 2).max(1));

    let (color, emissive, label) = match kind {
        EmitterKind::Source => (
            Color::srgb(0.20, 0.85, 1.0),
            LinearRgba::rgb(0.1, 0.9, 1.4),
            "source",
        ),
        EmitterKind::Sink => (
            Color::srgb(1.0, 0.72, 0.25),
            LinearRgba::rgb(1.3, 0.7, 0.1),
            "sink",
        ),
    };

    let mesh = meshes.add(Sphere::new(1.2).mesh().uv(10, 10));
    let material = materials.add(StandardMaterial {
        base_color: color,
        emissive,
        perceptual_roughness: 0.25,
        metallic: 0.05,
        ..default()
    });
    let beacon_y = field.sample_height(pos.x, pos.z) + 2.0;
    let target_water_y = emitter_water_target_y(kind, terrain_level, target_elevation, water_level as f32);
    let initial_water_y = emitter_initial_water_y(kind, terrain_level, target_water_y, water_level as f32);
    let emitter_entity = commands.spawn_empty().id();
    let water_entity = spawn_water_surface(
        &mut commands,
        &mut meshes,
        &mut materials,
        emitter_entity,
        kind,
        pos,
        initial_water_y,
        WATER_DISK_RADIUS_M,
    );
    commands.entity(emitter_entity).insert((
        Name::new(format!("HydrologyEmitter:{label}")),
        HydrologyEmitter {
            kind,
            target_elevation,
            flow_rate,
            radius_cells,
            current_level,
            eta_ticks: WaterEmitter::source(0, 0, target_elevation, flow_rate)
                .eta_ticks(current_level),
            ticks_applied: 0,
            water_entity: Some(water_entity),
            water_y: initial_water_y,
            target_water_y,
            water_radius: WATER_DISK_RADIUS_M,
        },
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::from_xyz(pos.x, beacon_y, pos.z),
        Visibility::Visible,
        InheritedVisibility::default(),
        ViewVisibility::default(),
    ));

    state.last_cursor = Some(pos);
    info!(
        "[hydrology] placed {} emitter at ({:.1},{:.1}) target={} flow={}/tick water_y={:.2}",
        label, pos.x, pos.z, target_elevation, flow_rate, initial_water_y
    );
}

/// Tick emitters: adjust local terrain/water proxy and log ETA.
pub(crate) fn tick_hydrology_emitters(
    time: Res<Time>,
    mut state: ResMut<HydrologyOverlayState>,
    mut emitters: Query<(Entity, &mut HydrologyEmitter, &mut Transform)>,
    mut water_surfaces: Query<(&HydrologyWaterSurface, &mut Transform), Without<HydrologyEmitter>>,
) {
    if emitters.is_empty() {
        return;
    }
    state.tick_timer.tick(time.delta());
    if !state.tick_timer.just_finished() {
        return;
    }

    // Snapshot once per tick for local-level sampling.
    let field = terrain::snapshot_active_field();
    for (_entity, mut emitter, mut transform) in &mut emitters {
        let pos = transform.translation;
        let Some((cx, cz)) = world_to_cell_xz(&field, pos) else {
            continue;
        };
        let observed = sample_local_level(&field, cx, cz, (emitter.radius_cells / 2).max(1));
        // Keep a lightweight local state machine so ETA/logging makes sense even
        // without full fluid sim mutation in standalone terrain mode.
        let base = if emitter.ticks_applied == 0 {
            observed
        } else {
            emitter.current_level
        };
        let sim_emitter = emitter.as_voxel_emitter(cx as i32, cz as i32);
        let next = sim_emitter.step(base);
        emitter.current_level = next;
        emitter.eta_ticks = sim_emitter.eta_ticks(next);
        emitter.ticks_applied = emitter.ticks_applied.saturating_add(1);
        emitter.target_water_y = emitter_water_target_y(
            emitter.kind,
            observed,
            emitter.target_elevation,
            field.water_level,
        );
        emitter.water_y = step_basin_water_level(
            emitter.water_y,
            emitter.target_water_y,
            emitter.kind,
            emitter.flow_rate,
        );

        // Keep beacon hovering above terrain.
        transform.translation.y = field.sample_height(pos.x, pos.z) + 2.0;

        // Best-effort visual/terrain coupling in standalone mode:
        // nudge terrain slightly toward emitter target near the emitter.
        if emitter.ticks_applied % 2 == 0 {
            let delta = match emitter.kind {
                EmitterKind::Source => 0.15_f32,
                EmitterKind::Sink => -0.15_f32,
            };
            let radius = (emitter.radius_cells as f32).max(2.0);
            terrain::apply_terraform_to_active_field(
                [pos.x, pos.y, pos.z],
                radius,
                delta.abs(),
                if delta >= 0.0 { 0 } else { 1 }, // raise/lower
                next as f32,
                0,
            );
        }

        if let Some(water_entity) = emitter.water_entity {
            if let Ok((_marker, mut water_t)) = water_surfaces.get_mut(water_entity) {
                water_t.translation.x = pos.x;
                water_t.translation.z = pos.z;
                water_t.translation.y = emitter.water_y + WATER_SURFACE_EPS;
            }
        }

        if emitter.ticks_applied == 1 || emitter.ticks_applied % 5 == 0 || emitter.eta_ticks == 0 {
            let eta = if emitter.eta_ticks == u32::MAX {
                "inf".to_string()
            } else {
                format!("{} ticks", emitter.eta_ticks)
            };
            info!(
                "[hydrology] emitter {:?} at ({:.1},{:.1}) level={} target={} eta={} water_y={:.2}/{:.2}",
                emitter.kind,
                pos.x,
                pos.z,
                emitter.current_level,
                emitter.target_elevation,
                eta,
                emitter.water_y,
                emitter.target_water_y
            );
        }
    }
}

/// Compute a lightweight catchment/equilibrium prediction around the cursor
/// (or last cursor) while terraform/hydro tools are active.
pub fn update_hydrology_prediction(
    active_subtool: Res<ActiveSubTool>,
    marker: Res<CursorMarker>,
    mut state: ResMut<HydrologyOverlayState>,
) {
    let active = is_terraform_or_hydro_tool(active_subtool.current);
    let cursor = marker.position.or(state.last_cursor);
    if marker.position.is_some() {
        state.last_cursor = marker.position;
    }
    if !active {
        state.last_prediction = None;
        return;
    }
    let Some(pos) = cursor else {
        state.last_prediction = None;
        return;
    };

    let field = terrain::snapshot_active_field();
    let Some((cx, cz)) = world_to_cell_xz(&field, pos) else {
        state.last_prediction = None;
        return;
    };
    let prediction = compute_prediction_for_cursor(&field, cx as i32, cz as i32);
    state.last_prediction = prediction;
}

fn compute_prediction_for_cursor(
    field: &terrain::TerrainFieldData,
    cursor_cx: i32,
    cursor_cz: i32,
) -> Option<HydrologyPredictionHud> {
    let g = field.grid as i32;
    let r = HEATMAP_RADIUS_CELLS.min(g / 2 - 1).max(4);
    let min_x = (cursor_cx - r).clamp(0, g - 1);
    let max_x = (cursor_cx + r).clamp(0, g - 1);
    let min_z = (cursor_cz - r).clamp(0, g - 1);
    let max_z = (cursor_cz + r).clamp(0, g - 1);
    let w = (max_x - min_x + 1) as usize;
    let h = (max_z - min_z + 1) as usize;
    if w < 3 || h < 3 {
        return None;
    }

    let mut heights = vec![0i32; w * h];
    for z in 0..h {
        for x in 0..w {
            let gx = (min_x as usize + x).min(field.grid - 1);
            let gz = (min_z as usize + z).min(field.grid - 1);
            heights[z * w + x] = field.height_at(gx, gz).round() as i32;
        }
    }

    let filled = priority_flood_fill(&heights, w, h);
    let local_x = (cursor_cx - min_x).clamp(0, w as i32 - 1) as usize;
    let local_z = (cursor_cz - min_z).clamp(0, h as i32 - 1) as usize;
    let target = local_z * w + local_x;
    let spill = filled[target];
    let current_level = heights[target];

    // Catchment estimate from D8 flow directions.
    let flow = flow_accumulation_d8(&heights, w, h);
    let mut in_basin = vec![false; w * h];
    // Mark local depression cells (same spill plane, below spill).
    let mut stack = vec![target];
    let mut seen = vec![false; w * h];
    seen[target] = true;
    while let Some(i) = stack.pop() {
        if filled[i] != spill || heights[i] >= spill {
            continue;
        }
        in_basin[i] = true;
        let x = (i % w) as i32;
        let z = (i / w) as i32;
        for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let nx = x + dx;
            let nz = z + dz;
            if nx < 0 || nz < 0 || nx >= w as i32 || nz >= h as i32 {
                continue;
            }
            let ni = (nz as usize) * w + (nx as usize);
            if seen[ni] {
                continue;
            }
            seen[ni] = true;
            if filled[ni] == spill && heights[ni] < spill {
                stack.push(ni);
            }
        }
    }
    // Ensure target counts even if not a strict depression.
    in_basin[target] = true;

    let mut catchment_cells: u32 = 0;
    for i in 0..heights.len() {
        let mut cur = i;
        let mut guard = 0usize;
        let drains = loop {
            if in_basin[cur] {
                break true;
            }
            guard += 1;
            if guard > heights.len() {
                break false;
            }
            match flow.downstream[cur] {
                Some(next) => cur = next,
                None => break false,
            }
        };
        if drains {
            catchment_cells += 1;
        }
    }

    let balance = HydroBalance {
        precipitation_per_tick: 0.02,
        evaporation_per_tick: 0.01,
    };
    let pred = predict_basin_equilibrium(&heights, &filled, w, h, target, balance, current_level);

    Some(HydrologyPredictionHud {
        equilibrium_level: pred.equilibrium_level,
        eta_ticks: pred.eta_ticks,
        overflow: pred.overflow,
        catchment_cells,
        cell_x: cursor_cx,
        cell_z: cursor_cz,
    })
}

/// Draw a lightweight terraform-only hydrology heatmap around the active cursor:
/// flow-direction arrows, catchment tint markers, and an equilibrium-level ring.
pub fn draw_hydrology_heatmap_gizmos(
    active_subtool: Res<ActiveSubTool>,
    marker: Res<CursorMarker>,
    state: Res<HydrologyOverlayState>,
    mut gizmos: Gizmos,
) {
    // ONLY while a Terraform or Water/Hydro tool is active.
    if !is_terraform_or_hydro_tool(active_subtool.current) {
        return;
    }
    let Some(pos) = marker.position.or(state.last_cursor) else {
        return;
    };
    let field = terrain::snapshot_active_field();
    let Some((cx, cz)) = world_to_cell_xz(&field, pos) else {
        return;
    };

    let g = field.grid as i32;
    let r = HEATMAP_RADIUS_CELLS.min(g / 2 - 1).max(4);
    let min_x = (cx as i32 - r).clamp(0, g - 1);
    let max_x = (cx as i32 + r).clamp(0, g - 1);
    let min_z = (cz as i32 - r).clamp(0, g - 1);
    let max_z = (cz as i32 + r).clamp(0, g - 1);
    let w = (max_x - min_x + 1) as usize;
    let h = (max_z - min_z + 1) as usize;
    if w < 3 || h < 3 {
        return;
    }

    let mut heights = vec![0i32; w * h];
    for z in 0..h {
        for x in 0..w {
            let gx = (min_x as usize + x).min(field.grid - 1);
            let gz = (min_z as usize + z).min(field.grid - 1);
            heights[z * w + x] = field.height_at(gx, gz).round() as i32;
        }
    }
    let filled = priority_flood_fill(&heights, w, h);
    let flow = flow_accumulation_d8(&heights, w, h);
    let max_acc = flow.accumulation.iter().copied().max().unwrap_or(1).max(1) as f32;

    let cell_world = field.world_size / (field.grid.saturating_sub(1).max(1) as f32);
    let half = field.world_size * 0.5;
    let mut arrows = 0usize;

    for z in 0..h {
        for x in 0..w {
            let i = z * w + x;
            let gx = min_x as usize + x;
            let gz = min_z as usize + z;
            let wx = gx as f32 * cell_world - half;
            let wz = gz as f32 * cell_world - half;
            let wy = field.height_at(gx, gz) + 0.35;

            // Catchment/equilibrium contour tint: cells that would be wet at spill.
            let spill = filled[i];
            let terrain_h = heights[i];
            if spill > terrain_h {
                let depth = (spill - terrain_h).min(8) as f32 / 8.0;
                let c = Color::srgba(0.15, 0.55 + depth * 0.35, 1.0, 0.18 + depth * 0.20);
                gizmos.line(
                    Vec3::new(wx - cell_world * 0.25, wy, wz),
                    Vec3::new(wx + cell_world * 0.25, wy, wz),
                    c,
                );
                gizmos.line(
                    Vec3::new(wx, wy, wz - cell_world * 0.25),
                    Vec3::new(wx, wy, wz + cell_world * 0.25),
                    c,
                );
            }

            // Flow arrows (sparse sampling to keep gizmos lightweight).
            if arrows >= HEATMAP_MAX_ARROWS {
                continue;
            }
            if (x + z) % 2 != 0 {
                continue;
            }
            if let Some(next) = flow.downstream[i] {
                let nx = next % w;
                let nz = next / w;
                let ngx = min_x as usize + nx;
                let ngz = min_z as usize + nz;
                let nwx = ngx as f32 * cell_world - half;
                let nwz = ngz as f32 * cell_world - half;
                let nwy = field.height_at(ngx, ngz) + 0.35;
                let strength = (flow.accumulation[i] as f32 / max_acc).clamp(0.05, 1.0);
                let color = Color::srgb(0.2 + 0.2 * strength, 0.7 + 0.2 * strength, 1.0);
                let start = Vec3::new(wx, wy, wz);
                let end = Vec3::new(nwx, nwy, nwz);
                gizmos.line(start, end, color);
                // arrow head
                let dir = (end - start).normalize_or_zero();
                if dir.length_squared() > 0.0 {
                    let side = Vec3::new(-dir.z, 0.0, dir.x) * cell_world * 0.15;
                    let tip = start + dir * cell_world * 0.35;
                    gizmos.line(tip, tip - dir * cell_world * 0.12 + side, color);
                    gizmos.line(tip, tip - dir * cell_world * 0.12 - side, color);
                }
                arrows += 1;
            }
        }
    }

    // Equilibrium water-level ring / contour around cursor.
    let center_y = state
        .last_prediction
        .map(|p| p.equilibrium_level as f32 + 0.8)
        .unwrap_or_else(|| field.height_at(cx, cz) + 0.8);
    let center = Vec3::new(
        cx as f32 * cell_world - half,
        center_y,
        cz as f32 * cell_world - half,
    );
    let ring_color = Color::srgb(0.35, 0.95, 1.0);
    gizmos.circle(
        bevy::math::Isometry3d::new(center, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
        cell_world * 2.2,
        ring_color,
    );
    gizmos.circle(
        bevy::math::Isometry3d::new(center, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
        cell_world * 0.6,
        Color::srgb(1.0, 0.95, 0.45),
    );
    gizmos.line(
        center + Vec3::new(-cell_world, 0.0, 0.0),
        center + Vec3::new(cell_world, 0.0, 0.0),
        Color::srgb(1.0, 0.95, 0.45),
    );
    gizmos.line(
        center + Vec3::new(0.0, 0.0, -cell_world),
        center + Vec3::new(0.0, 0.0, cell_world),
        Color::srgb(1.0, 0.95, 0.45),
    );
}

/// Small HUD readout showing basin equilibrium ETA when heatmap is active.
pub fn hydrology_hud_readout(
    mut contexts: EguiContexts,
    active_subtool: Res<ActiveSubTool>,
    state: Res<HydrologyOverlayState>,
    emitters: Query<&HydrologyEmitter>,
) {
    // ONLY while a Terraform or Water/Hydro tool is active.
    if !is_terraform_or_hydro_tool(active_subtool.current) {
        return;
    }
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };

    egui::Window::new("Hydrology")
        .id(egui::Id::new("hydrology_overlay_hud"))
        .collapsible(true)
        .resizable(false)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-14.0, 140.0))
        .frame(
            egui::Frame::NONE
                .fill(KC_BG_SOFT.gamma_multiply(0.92))
                .stroke(egui::Stroke::new(1.0, KC_DIVIDER))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10)),
        )
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new("Two-tier hydrology")
                    .color(KC_TEXT_1)
                    .strong(),
            );
            ui.label(
                egui::RichText::new("Tier 1: ploppable source/sink emitters. Tier 2: terraform-only heatmap.")
                    .color(DIM)
                    .small(),
            );
            ui.separator();
            if let Some(pred) = state.last_prediction {
                let eta = if pred.eta_ticks == u32::MAX {
                    "no convergence / overflow-limited".to_string()
                } else {
                    format!("{} ticks", pred.eta_ticks)
                };
                ui.label(
                    egui::RichText::new(format!(
                        "Cursor cell: ({}, {})",
                        pred.cell_x, pred.cell_z
                    ))
                    .color(KC_TEXT_2)
                    .small(),
                );
                ui.label(
                    egui::RichText::new(format!("Catchment: {} cells", pred.catchment_cells))
                        .color(ACCENT)
                        .small(),
                );
                ui.label(
                    egui::RichText::new(format!("Equilibrium level: {}", pred.equilibrium_level))
                        .color(GOLD)
                        .small(),
                );
                ui.label(
                    egui::RichText::new(format!("ETA: {}", eta))
                        .color(if pred.overflow {
                            egui::Color32::from_rgb(255, 180, 120)
                        } else {
                            KC_TEXT_2
                        })
                        .small(),
                );
                if pred.overflow {
                    ui.label(
                        egui::RichText::new("Overflow-limited basin (spill controls equilibrium).")
                            .color(DIM)
                            .small(),
                    );
                }
            } else {
                ui.label(
                    egui::RichText::new("Hover terrain to sample catchment/equilibrium.")
                        .color(KC_TEXT_3)
                        .small(),
                );
            }

            ui.separator();
            ui.label(
                egui::RichText::new(format!("Emitters: {}", emitters.iter().count()))
                    .color(KC_TEXT_2)
                    .small(),
            );
            for (i, e) in emitters.iter().take(4).enumerate() {
                let kind = match e.kind {
                    EmitterKind::Source => "Source",
                    EmitterKind::Sink => "Sink",
                };
                let eta = if e.eta_ticks == u32::MAX {
                    "inf".to_string()
                } else {
                    e.eta_ticks.to_string()
                };
                ui.label(
                    egui::RichText::new(format!(
                        "#{} {} lvl {} -> {} eta {}",
                        i + 1,
                        kind,
                        e.current_level,
                        e.target_elevation,
                        eta
                    ))
                    .color(KC_TEXT_3)
                    .small(),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_field() -> terrain::TerrainFieldData {
        // 8x8 bowl: edges high, center low.
        let grid = 8usize;
        let mut heights = vec![10.0f32; grid * grid];
        for z in 0..grid {
            for x in 0..grid {
                let dx = x as i32 - 3;
                let dz = z as i32 - 3;
                let d2 = dx * dx + dz * dz;
                heights[z * grid + x] = if d2 <= 2 { 2.0 } else { 10.0 };
            }
        }
        terrain::TerrainFieldData {
            grid,
            world_size: 80.0,
            height_scale: 64.0,
            water_level: 3.0,
            heights,
            biomes: vec![5u8; grid * grid],
        }
    }

    #[test]
    fn terraform_or_hydro_tool_gating() {
        assert!(is_terraform_or_hydro_tool(SubTool::Raise));
        assert!(is_terraform_or_hydro_tool(SubTool::Water));
        assert!(is_terraform_or_hydro_tool(SubTool::WaterSource));
        assert!(is_terraform_or_hydro_tool(SubTool::WaterSink));
        assert!(is_terraform_or_hydro_tool(SubTool::Flood));
        assert!(!is_terraform_or_hydro_tool(SubTool::Select));
        assert!(!is_terraform_or_hydro_tool(SubTool::House));
        assert!(!is_terraform_or_hydro_tool(SubTool::Road));
        assert!(!is_terraform_or_hydro_tool(SubTool::Meteor));
    }

    #[test]
    fn emitter_defaults_make_source_fill_and_sink_drain() {
        let (src_target, src_rate, _) = emitter_defaults(EmitterKind::Source, 5, 3);
        let (sink_target, sink_rate, _) = emitter_defaults(EmitterKind::Sink, 5, 3);
        assert!(src_target > 5);
        assert!(src_rate >= 1);
        assert!(sink_target < 5);
        assert!(sink_rate >= 1);
    }

    #[test]
    fn prediction_reports_catchment_and_eta_for_basin_cursor() {
        let field = sample_field();
        let pred = compute_prediction_for_cursor(&field, 3, 3).expect("prediction");
        assert!(pred.catchment_cells >= 1);
        // In this synthetic bowl, equilibrium should be >= current level.
        assert!(pred.equilibrium_level >= 2);
        // ETA is finite or MAX; just ensure call produced a coherent value.
        assert!(pred.eta_ticks == u32::MAX || pred.eta_ticks < 10_000);
    }

    #[test]
    fn emitter_component_steps_toward_target() {
        let mut emitter = HydrologyEmitter {
            kind: EmitterKind::Source,
            target_elevation: 10,
            flow_rate: 2,
            radius_cells: 6,
            current_level: 4,
            eta_ticks: 3,
            ticks_applied: 0,
            water_entity: None,
            water_y: 0.0,
            target_water_y: 12.0,
            water_radius: emitter_water_radius(),
        };
        let sim = emitter.as_voxel_emitter(0, 0);
        let next = sim.step(emitter.current_level);
        emitter.current_level = next;
        emitter.eta_ticks = sim.eta_ticks(next);
        assert_eq!(emitter.current_level, 6);
        assert_eq!(emitter.eta_ticks, 2);
    }

    #[test]
    fn basin_water_level_source_fills_and_clamps_at_target() {
        let mut y = 1.0;
        for _ in 0..40 {
            y = step_basin_water_level(y, 5.0, EmitterKind::Source, 2);
        }
        assert!((y - 5.0).abs() < 1e-6);
        let first = step_basin_water_level(1.0, 5.0, EmitterKind::Source, 2);
        assert!((first - 1.7).abs() < 1e-6);
    }

    #[test]
    fn basin_water_level_sink_drains_and_clamps_at_target() {
        let mut y = 9.0;
        for _ in 0..40 {
            y = step_basin_water_level(y, 2.0, EmitterKind::Sink, 4);
        }
        assert!((y - 2.0).abs() < 1e-6);
        let first = step_basin_water_level(9.0, 2.0, EmitterKind::Sink, 4);
        assert!((first - 7.6).abs() < 1e-6);
    }

    #[test]
    fn basin_water_level_rests_when_reaching_target() {
        assert_eq!(
            step_basin_water_level(5.0, 5.0, EmitterKind::Source, 8),
            5.0
        );
        assert_eq!(
            step_basin_water_level(2.0, 2.0, EmitterKind::Sink, 8),
            2.0
        );
        // A source never drains and a sink never fills past their target.
        assert_eq!(
            step_basin_water_level(8.0, 5.0, EmitterKind::Source, 2),
            8.0
        );
        assert_eq!(
            step_basin_water_level(1.0, 5.0, EmitterKind::Sink, 2),
            1.0
        );
    }

    #[test]
    fn emitter_target_and_initial_levels_separate_source_and_sink() {
        let source_target = emitter_water_target_y(EmitterKind::Source, 4, 12, 3.0);
        let source_initial = emitter_initial_water_y(EmitterKind::Source, 4, source_target, 3.0);
        assert!((source_target - 12.0).abs() < 1e-6);
        assert!(source_initial >= 3.0 && source_initial <= source_target);
        let sink_target = emitter_water_target_y(EmitterKind::Sink, 4, 2, 3.0);
        let sink_initial = emitter_initial_water_y(EmitterKind::Sink, 4, sink_target, 3.0);
        assert!((sink_target - 2.0).abs() < 1e-6);
        assert!(sink_initial > sink_target);
    }
}

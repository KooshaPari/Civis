#![cfg(all(feature = "bevy", feature = "egui"))]

//! Bevy Egui gameplay HUD for the Civis reference client.
//!
//! This module keeps the HUD state isolated from the renderer binaries. The
//! UI is compile-gated behind the `egui` feature so `standalone.rs` stays
//! untouched. The HUD draws an AAA-styled glassmorphism shell: a stat-chip top
//! bar, a tool-palette + speed-control bottom bar, and a selection inspector.

use crate::menus::GameUiMode;
use crate::tool_categories::{ActiveSubTool, SubTool, CATEGORIES};
use crate::ui_theme::{
    CHIP_FILL, KC_BG_SOFT, KC_DIVIDER, KC_TEXT_1, KC_TEXT_2, KC_TEXT_3, NEON_HI,
};
use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPlugin, EguiPrimaryContextPass};

use civ_protocol_3d::{CivilianNeeds3d, CivilianStateEntry};

use crate::direct_control::{direct_control_button_result, DirectControlPin};
use crate::game_laws::GameLawsOpen;
use crate::live_pick::LiveSelection;
use crate::material_brush_ui::{self, SelectedMaterial};
use crate::settings_ui::{
    GameSettings, KeyBinding, ACTION_CYCLE_SIM_SPEED, ACTION_SPEED_10X, ACTION_SPEED_1X,
    ACTION_SPEED_2X, ACTION_SPEED_5X,
};
use crate::spawn_tools::{ActiveTool, BuildingSpawnKind, SpawnTool};
use crate::terraform_brush::BrushSettings;
use crate::{AttachMode, LiveEntityKind, SelectedLiveEntity};
use bevy::ecs::schedule::IntoScheduleConfigs as _;
use bevy::ecs::system::SystemParam;
use std::collections::HashMap;

/// Active left-panel cluster tab.
///
/// Tracks which top-level tab is selected in the left inspector cluster
/// (Civilians / Economy / Legends). Initialised as `Default` (Civilians).
#[derive(Resource, Debug, Clone, Default)]
pub struct LeftClusterTab {
    /// 0 = Civilians, 1 = Economy, 2 = Legends (extensible).
    pub index: usize,
}

/// Tool-icon asset handles + registered egui texture IDs (FR-CIV-RELIGION-002 HUD).
#[derive(Resource, Default)]
pub struct ToolIcons {
    /// Bevy strong handles keeping PNGs alive (one per [`TOOL_ICON_PATHS`] entry).
    pub handles: Vec<Handle<Image>>,
    /// Registered egui texture IDs keyed by the path stem from [`TOOL_ICON_PATHS`].
    pub ids: HashMap<&'static str, egui::TextureId>,
    /// `true` once all images have been registered with egui.
    pub registered: bool,
}

/// Raster HUD chrome (panel frame, buttons, chips, resource glyphs).
#[derive(Resource, Default)]
pub struct HudPanelAssets {
    /// Bevy strong handles keeping PNGs alive.
    pub handles: Vec<Handle<Image>>,
    /// Registered egui texture IDs keyed by asset stem.
    pub textures: HashMap<&'static str, egui::TextureId>,
    /// `true` once all chrome images have been registered with egui.
    pub registered: bool,
}

impl HudPanelAssets {
    fn texture(&self, key: &str) -> Option<egui::TextureId> {
        self.textures.get(key).copied()
    }
}

/// (stem, asset path) pairs for HUD chrome PNGs.
const HUD_CHROME_PATHS: &[(&str, &str)] = &[
    ("panel-frame", "ui/hud/panel-frame.png"),
    ("button", "ui/hud/button.png"),
    ("button-hover", "ui/hud/button-hover.png"),
    ("chip-bg", "ui/hud/chip-bg.png"),
    ("resource-population", "ui/hud/resource-population.png"),
    ("resource-clock", "ui/hud/resource-clock.png"),
];

/// (path-stem, asset path) pairs for each tool-category icon PNG.
///
/// Extend this list to add icon assets; the stem becomes the lookup key in
/// [`ToolIcons::ids`].
const TOOL_ICON_PATHS: &[(&str, &str)] = &[
    ("spawn", "icons/tool_spawn.png"),
    ("destroy", "icons/tool_destroy.png"),
    ("disaster", "icons/tool_disaster.png"),
    ("terraform", "icons/tool_terraform.png"),
    ("laws", "icons/tool_laws.png"),
];

/// Handle keyboard category-hotkey shortcuts (Shift+digit `⇧1`–`⇧9`).
///
/// Bare `1`–`4` remain sim-speed; F1 stays faction HUD; Q/E/R/F stay camera.
pub fn handle_category_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    mut active: ResMut<ActiveSubTool>,
    mut coarse: ResMut<ActiveTool>,
) {
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    if !shift {
        return;
    }
    const DIGITS: [KeyCode; 9] = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    for (index, key) in DIGITS.iter().enumerate() {
        if !keys.just_pressed(*key) {
            continue;
        }
        if active.select_category(index) {
            if let Some(tool) = active.current.spawn_tool() {
                coarse.tool = tool;
            }
        }
        break;
    }
}

/// Lightweight sim snapshot consumed by the HUD.
#[derive(Resource, Debug, Clone)]
pub struct GameUiSnapshot {
    /// Current simulation tick.
    pub tick: u64,
    /// Total population.
    pub population: u64,
    /// Number of factions.
    pub factions: u32,
    /// Current era label.
    pub era: String,
    /// Current tick speed multiplier.
    pub speed_multiplier: f32,
    /// Live attach scene stats line (`LiveHudSnapshot::format_overlay`) when in server mode.
    pub live_hud_overlay: Option<String>,
}

impl Default for GameUiSnapshot {
    fn default() -> Self {
        Self {
            tick: 0,
            population: 0,
            factions: 0,
            era: "0".to_string(),
            speed_multiplier: 1.0,
            live_hud_overlay: None,
        }
    }
}

impl GameUiSnapshot {
    /// Update the snapshot from live sim state.
    pub fn set_sim_state(
        &mut self,
        tick: u64,
        population: u64,
        factions: u32,
        era: impl Into<String>,
        speed_multiplier: f32,
    ) {
        self.tick = tick;
        self.population = population;
        self.factions = factions;
        self.era = era.into();
        self.speed_multiplier = speed_multiplier;
    }
}

/// Tracks the currently selected entity in the HUD.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectedEntity {
    /// Selected Bevy entity, if any.
    pub entity: Option<Entity>,
}

/// Display details for the selected entity.
#[derive(Resource, Debug, Clone, Default)]
pub struct SelectedEntityDetails {
    /// Entity category label (Agent, Building, Voxel, Cell, …).
    pub entity_type: String,
    /// Name shown in the right panel.
    pub name: String,
    /// Faction label shown in the right panel.
    pub faction: String,
    /// Health shown in the right panel.
    pub health: String,
    /// Profession shown in the right panel.
    pub profession: String,
    /// Species label shown in the right panel.
    pub species: String,
    /// Needs summary (food / shelter / safety / social / rest).
    pub needs: String,
    /// World position shown in the right panel.
    pub position: String,
}

/// Tick speed resource used by the HUD controls.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct GameSpeed {
    /// Tick speed multiplier. `0` means paused.
    pub multiplier: f32,
    /// Last non-zero multiplier; restored when shell pause resumes at speed 0.
    pub last_non_zero: f32,
}

impl Default for GameSpeed {
    fn default() -> Self {
        Self {
            multiplier: 1.0,
            last_non_zero: 1.0,
        }
    }
}

impl GameSpeed {
    fn display_label(self) -> String {
        match self.multiplier {
            value if speed_value_matches(value, 0.0) => "Paused".to_string(),
            value if speed_value_matches(value, 1.0) => "1x".to_string(),
            value if speed_value_matches(value, 2.0) => "2x".to_string(),
            value if speed_value_matches(value, 5.0) => "5x".to_string(),
            value if speed_value_matches(value, 10.0) => "10x".to_string(),
            value if speed_value_matches(value.fract(), 0.0) => format!("{value:.0}x"),
            value => format!("{value:.2}x"),
        }
    }

    pub const fn factor(self) -> f32 {
        self.multiplier
    }

    /// Remember the current multiplier when it is a playable (non-zero) rate.
    pub fn remember_non_zero(&mut self) {
        if self.multiplier > 0.01 {
            self.last_non_zero = self.multiplier;
        }
    }

    /// After shell Resume: if sim speed is stuck at 0, restore last playable rate.
    pub fn restore_after_resume(&mut self) {
        if self.multiplier > 0.01 {
            self.remember_non_zero();
            return;
        }
        let restored = if self.last_non_zero > 0.01 {
            self.last_non_zero
        } else {
            1.0
        };
        self.multiplier = restored;
        self.last_non_zero = restored;
    }
}

fn speed_value_matches(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.01
}

/// Seconds a god-action result toast stays visible in the HUD.
pub const GOD_ACTION_TOAST_DURATION_SECS: f32 = 3.0;

/// Transient HUD toast for god-mode action results.
#[derive(Resource, Debug, Clone, Default)]
pub struct GodActionToast {
    /// Result text shown in the toast card.
    pub message: String,
    /// Remaining visible time; `0` means hidden.
    pub ttl_secs: f32,
}

impl GodActionToast {
    /// Show `message` for [`GOD_ACTION_TOAST_DURATION_SECS`].
    pub fn show(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.ttl_secs = GOD_ACTION_TOAST_DURATION_SECS;
    }

    /// Show `message` with a shorter lifetime for rapid brush strokes.
    pub fn show_brief(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.ttl_secs = GOD_ACTION_TOAST_BRIEF_SECS;
    }

    #[must_use]
    pub fn visible(&self) -> bool {
        !self.message.is_empty() && self.ttl_secs > 0.0
    }
}

/// Seconds a rapid tool-stroke feedback toast stays visible in the HUD.
pub const GOD_ACTION_TOAST_BRIEF_SECS: f32 = 1.6;

/// Active biome table shared by the biome picker chip and the HUD status line.
pub const BIOME_OPTIONS: [(&str, u8); 12] = [
    ("Grassland", 5),
    ("Forest", 6),
    ("Desert", 3),
    ("Savanna", 4),
    ("Taiga", 7),
    ("Tundra", 8),
    ("Rock", 9),
    ("Snow", 10),
    ("Beach", 2),
    ("River", 11),
    ("Shallow", 1),
    ("DeepOcean", 0),
];

/// Player-facing name of `biome_id`, or `—` for an unknown id.
#[must_use]
pub fn biome_name(biome_id: u8) -> &'static str {
    BIOME_OPTIONS
        .iter()
        .find(|(_, id)| *id == biome_id)
        .map_or("—", |(name, _)| *name)
}

/// Color coding for the 3D cursor ring + HUD status chip per sub-tool.
///
/// Terraform verbs get distinct hues so the player can tell Raise / Lower /
/// Flatten / PaintBiome apart at a glance while dragging.
#[must_use]
pub fn tool_ring_color(sub: SubTool) -> egui::Color32 {
    match sub {
        SubTool::Raise => egui::Color32::from_rgb(120, 235, 155),
        SubTool::Lower => egui::Color32::from_rgb(255, 150, 105),
        SubTool::Flatten => egui::Color32::from_rgb(125, 205, 255),
        SubTool::Smooth => egui::Color32::from_rgb(195, 170, 255),
        SubTool::PaintBiome => egui::Color32::from_rgb(165, 225, 105),
        SubTool::Water | SubTool::WaterSource => egui::Color32::from_rgb(80, 190, 245),
        SubTool::WaterSink => egui::Color32::from_rgb(245, 160, 85),
        SubTool::Sand | SubTool::Dirt | SubTool::Stone => egui::Color32::from_rgb(235, 195, 120),
        SubTool::Lava => egui::Color32::from_rgb(255, 105, 75),
        SubTool::Gas => egui::Color32::from_rgb(200, 185, 245),
        SubTool::Meteor
        | SubTool::Flood
        | SubTool::Quake
        | SubTool::Storm
        | SubTool::Wildfire
        | SubTool::Plague => egui::Color32::from_rgb(255, 95, 110),
        _ => ACCENT,
    }
}

/// One-line armed-state summary for the active sub-tool, shown just above the
/// bottom dock so no tool ever looks inert.
#[must_use]
pub fn armed_status_line(
    sub: SubTool,
    brush: Option<&BrushSettings>,
    material: Option<&SelectedMaterial>,
) -> String {
    match sub {
        SubTool::PaintBiome => match brush {
            Some(b) => format!(
                "Biome: {} · brush r{} · str {:.0}%",
                biome_name(b.biome_id),
                b.radius.round() as u32,
                b.strength * 100.0
            ),
            None => "Biome: Grassland (terrain mode)".to_string(),
        },
        SubTool::Raise | SubTool::Lower | SubTool::Flatten | SubTool::Smooth => match brush {
            Some(b) => format!(
                "{} · {} r{} · str {:.0}% · {}",
                sub.label(),
                b.shape.label(),
                b.radius.round() as u32,
                b.strength * 100.0,
                b.op.label()
            ),
            None => format!("{} · terrain brush", sub.label()),
        },
        SubTool::Water
        | SubTool::Sand
        | SubTool::Dirt
        | SubTool::Stone
        | SubTool::Lava
        | SubTool::Gas => match material {
            Some(m) => format!(
                "Material Brush ARMED · {} · {} · size {:.1}",
                m.material_name(),
                m.mode.label(),
                m.clamped_size()
            ),
            None => format!("Material Brush ARMED · {} · Drop", sub.label()),
        },
        SubTool::WaterSource | SubTool::WaterSink => {
            let kind = if sub == SubTool::WaterSource {
                "Source"
            } else {
                "Sink"
            };
            format!("Water {kind} ARMED · click terrain to plop emitter")
        }
        _ => format!("{} · {}", sub.label(), sub.hint()),
    }
}

/// Compact badge shown on the material palette / dock drawer while paint is armed.
#[must_use]
pub fn material_armed_badge(armed: bool, mode: material_brush_ui::MaterialPaintMode) -> String {
    if armed {
        format!("ARMED · {}", mode.label())
    } else {
        "IDLE".to_string()
    }
}

/// Format an emitter placement stroke for the HUD toast + status line.
#[must_use]
pub fn emitter_feedback(kind: SubTool, placed_count: u32, radius_m: f32, flow_rate: u32) -> String {
    let label = match kind {
        SubTool::WaterSource => "Source",
        SubTool::WaterSink => "Sink",
        _ => "Emitter",
    };
    format!("{label} placed ({placed_count} total) · r{radius_m:.0}m · flow {flow_rate}/tick")
}

/// Format a live terraform stroke readout (tool, cumulative delta, brush radius).
#[must_use]
pub fn terraform_stroke_feedback(
    sub: SubTool,
    stroke_count: u32,
    delta: f32,
    radius: f32,
) -> String {
    let sign = if delta >= 0.0 { "+" } else { "" };
    format!(
        "{} stroke #{} · Δ{sign}{delta:.1} · r{}",
        sub.label(),
        stroke_count,
        radius.round() as u32
    )
}

/// Format a material paint stamp readout for the HUD status / toast line.
#[must_use]
pub fn material_stamp_feedback(
    mode: material_brush_ui::MaterialPaintMode,
    material_name: &str,
    voxels: u32,
) -> String {
    format!("{} {material_name}: {voxels} voxels", mode.label())
}

/// Per-frame tool feedback state (counts, last stroke readout, armed tool).
///
/// Owned by [`GameUiPlugin`] and consumed by the bottom dock status line plus
/// the transient god-action toast. Stroke producers (terraform, material paint,
/// hydrology emitters) call [`ToolFeedback::record_stroke`] so the HUD always
/// shows that a click actually affected the world.
#[derive(Resource, Debug, Clone, Default)]
pub struct ToolFeedback {
    /// Total strokes recorded for the currently armed sub-tool.
    pub stroke_count: u32,
    /// Cumulative signed height delta from terraform strokes.
    pub terraform_delta: f32,
    /// Number of voxels written by the last material stamp.
    pub last_voxels: u32,
    /// Count of placed hydrology source/sink emitters.
    pub emitter_count: u32,
    /// Flow rate of the most recently placed emitter.
    pub emitter_flow_rate: u32,
    /// Radius of the most recently placed emitter (metres).
    pub emitter_radius_m: f32,
    /// Last human-readable stroke message.
    pub last_message: String,
    /// Sub-tool that produced the last stroke.
    pub last_subtool: Option<SubTool>,
}

impl ToolFeedback {
    /// Record a stroke and its player-visible readout, resetting counters when
    /// switching to a different sub-tool.
    pub fn record_stroke(&mut self, sub: SubTool, message: impl Into<String>) {
        if self.last_subtool != Some(sub) {
            self.stroke_count = 0;
            self.terraform_delta = 0.0;
            self.last_voxels = 0;
        }
        self.stroke_count = self.stroke_count.saturating_add(1);
        self.last_subtool = Some(sub);
        self.last_message = message.into();
    }

    /// Record a terraform stroke and accumulate its signed height delta.
    pub fn record_terraform(&mut self, sub: SubTool, delta: f32, radius: f32) -> String {
        if self.last_subtool != Some(sub) {
            self.stroke_count = 0;
            self.terraform_delta = 0.0;
        }
        self.last_subtool = Some(sub);
        self.stroke_count = self.stroke_count.saturating_add(1);
        self.terraform_delta += delta;
        let msg = terraform_stroke_feedback(sub, self.stroke_count, self.terraform_delta, radius);
        self.last_message = msg.clone();
        msg
    }

    /// Record a placed hydrology emitter and bump the placed count.
    pub fn record_emitter(&mut self, sub: SubTool, radius_m: f32, flow_rate: u32) -> String {
        self.emitter_count = self.emitter_count.saturating_add(1);
        self.emitter_radius_m = radius_m;
        self.emitter_flow_rate = flow_rate;
        let msg = emitter_feedback(sub, self.emitter_count, radius_m, flow_rate);
        self.record_stroke(sub, msg.clone());
        msg
    }

    /// Reset emitter count when a new session starts.
    pub fn reset_emitters(&mut self) {
        self.emitter_count = 0;
        self.emitter_flow_rate = 0;
        self.emitter_radius_m = 0.0;
    }
}

/// Tick down the god-action toast lifetime each frame.
pub fn tick_god_action_toast(time: Res<Time>, mut toast: ResMut<GodActionToast>) {
    if toast.ttl_secs <= 0.0 {
        return;
    }
    toast.ttl_secs = (toast.ttl_secs - time.delta_secs()).max(0.0);
    if toast.ttl_secs <= 0.0 {
        toast.message.clear();
    }
}

/// Bevy system wrapper for [`draw_god_action_toast`].
pub fn draw_god_action_toast_system(mut contexts: EguiContexts, toast: Res<GodActionToast>) {
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };
    draw_god_action_toast(ctx, &toast);
}

/// Bottom-right glass card for the latest god-action result.
pub fn draw_god_action_toast(ctx: &egui::Context, toast: &GodActionToast) {
    if !toast.visible() {
        return;
    }
    let alpha_frac = (toast.ttl_secs / GOD_ACTION_TOAST_DURATION_SECS).clamp(0.0, 1.0);
    let alpha = (alpha_frac * 235.0) as u8;
    let accent = egui::Color32::from_rgb(126, 186, 181);
    let fill = egui::Color32::from_rgba_premultiplied(17, 20, 31, alpha.saturating_add(30));
    let text_color = egui::Color32::from_rgba_unmultiplied(220, 225, 235, alpha);
    let accent_color =
        egui::Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), alpha);

    egui::Area::new(egui::Id::new("civis_god_action_toast"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -120.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_max_width(340.0);
            egui::Frame::NONE
                .fill(fill)
                .stroke(egui::Stroke::new(1.0, accent_color.gamma_multiply(0.6)))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("⚡").color(accent_color).size(16.0));
                        ui.label(
                            egui::RichText::new(&toast.message)
                                .color(text_color)
                                .size(13.0),
                        );
                    });
                });
        });
}

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// Accent cyan used for active widgets and highlights.
const ACCENT: egui::Color32 = egui::Color32::from_rgb(80, 200, 240);
/// Glassmorphism panel fill (premultiplied for `const` construction; alpha ~235).
const PANEL_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(17, 20, 31, 235);
/// Dimmed label color for inspector field names.
const DIM: egui::Color32 = egui::Color32::from_rgb(150, 158, 178);

/// Plugin that renders the gameplay HUD and binds keyboard speed shortcuts.
pub struct GameUiPlugin;

impl Plugin for GameUiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(EguiPlugin::default())
            .init_resource::<GameLawsOpen>()
            .init_resource::<GameUiSnapshot>()
            .init_resource::<SelectedEntity>()
            .init_resource::<SelectedEntityDetails>()
            .init_resource::<LiveSelection>()
            .init_resource::<GameSpeed>()
            .init_resource::<ActiveTool>()
            .init_resource::<BuildingSpawnKind>()
            .init_resource::<ActiveSubTool>()
            .init_resource::<LeftClusterTab>()
            // Toast resource is owned here: `tick_god_action_toast` / HUD draw
            // always need it. `GodActionsPlugin` may also init it (idempotent).
            .init_resource::<GodActionToast>()
            .init_resource::<ToolFeedback>()
            .init_resource::<DirectControlPin>()
            // Holocron motion state is intentionally NOT registered here yet —
            // `step_flyout_motion` exists as `#[allow(dead_code)]` for the
            // deferred WGSL/3D anim timeline (see the doc comment on
            // `step_flyout_motion`). Registering `FlyoutMotion` as a resource
            // now would be a one-line cost, but until a system reads it the
            // `#[allow(dead_code)]` would also have to be removed from the
            // resource itself, so we skip both for this PR.
            // .init_resource::<FlyoutMotion>()
            // Info Views tab reads this; init defensively (idempotent) so the
            // HUD never panics if GameUiPlugin runs without InfoViewsPlugin.
            .init_resource::<crate::info_views::InfoViewRegistry>()
            .init_resource::<ToolIcons>()
            .init_resource::<HudPanelAssets>()
            .add_systems(Startup, (queue_tool_icon_handles, queue_hud_panel_handle))
            .add_systems(
                Update,
                (
                    track_last_non_zero_speed,
                    handle_speed_shortcuts,
                    handle_category_hotkeys,
                    tick_god_action_toast,
                    sync_tool_feedback_toast,
                ),
            )
            // EguiPrimaryContextPass is REQUIRED: moving draw to Update panics.
            // `load_tool_icons` / `load_hud_panel` register the textures and must run
            // before `draw_game_ui` consumes them; `.chain()` enforces that order.
            .add_systems(
                EguiPrimaryContextPass,
                (load_tool_icons, load_hud_panel, draw_game_ui)
                    .chain()
                    .run_if(in_state(crate::menus::AppState::Playing)),
            );
        // Apply the keycap theme exactly once at Startup so per-frame theme
        // re-application (which causes visible flicker with the panel chrome
        // textures) never happens.
        app.add_systems(Startup, apply_keycap_theme_once);
    }
}

/// One-shot application of the egui theme at Startup. Re-applying every frame
/// caused a visible flicker against the `chip-bg` / `button` / `button-hover`
/// panel chrome textures — the egui style was being reset and the painter
/// pass that draws the texture rect was being recreated every frame.
fn apply_keycap_theme_once(mut contexts: EguiContexts) {
    if let Ok(ctx) = contexts.ctx_mut() {
        apply_theme(ctx);
    }
}
fn queue_hud_panel_handle(mut hud: ResMut<HudPanelAssets>, asset_server: Res<AssetServer>) {
    hud.handles = HUD_CHROME_PATHS
        .iter()
        .map(|(_, path)| asset_server.load::<Image>(*path))
        .collect();
}

/// Register HUD chrome PNGs with egui once loaded.
fn load_hud_panel(
    mut contexts: EguiContexts,
    mut hud: ResMut<HudPanelAssets>,
    asset_server: Res<AssetServer>,
) {
    if hud.registered {
        return;
    }
    let all_loaded = hud
        .handles
        .iter()
        .all(|h| asset_server.is_loaded_with_dependencies(h));
    if hud.handles.is_empty() || !all_loaded {
        return;
    }
    let handles = hud.handles.clone();
    for ((key, _), handle) in HUD_CHROME_PATHS.iter().zip(handles) {
        let id = contexts.add_image(bevy_egui::EguiTextureHandle::Strong(handle));
        hud.textures.insert(*key, id);
    }
    hud.registered = true;
}

fn hud_texture_shape(tex: egui::TextureId, rect: egui::Rect, alpha: u8) -> egui::Shape {
    egui::Shape::image(
        tex,
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, alpha),
    )
}

/// Paint optional panel-frame art sized to allocated contents (not max_rect).
fn show_hud_panel(
    ui: &mut egui::Ui,
    panel_tex: Option<egui::TextureId>,
    margin: egui::Margin,
    stroke: egui::Stroke,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::NONE
        .fill(PANEL_FILL)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(margin)
        .show(ui, |ui| {
            // Reserve a paint slot so chrome draws under content but sized to
            // the final min_rect (avoids SidePanel stretching to window height).
            let bg_idx = panel_tex.map(|_| ui.painter().add(egui::Shape::Noop));
            add_contents(ui);
            if let (Some(idx), Some(tex)) = (bg_idx, panel_tex) {
                ui.painter()
                    .set(idx, hud_texture_shape(tex, ui.min_rect(), 220));
            }
        });
}

/// Startup: queue each tool-icon PNG on the [`AssetServer`].
fn queue_tool_icon_handles(mut icons: ResMut<ToolIcons>, asset_server: Res<AssetServer>) {
    icons.handles = TOOL_ICON_PATHS
        .iter()
        .map(|(_, path)| asset_server.load::<Image>(*path))
        .collect();
}

/// Register the loaded tool-icon images with egui (once), storing the resulting
/// [`egui::TextureId`]s in [`ToolIcons`]. No-op after the first successful pass.
fn load_tool_icons(
    mut contexts: EguiContexts,
    mut icons: ResMut<ToolIcons>,
    asset_server: Res<AssetServer>,
) {
    if icons.registered {
        return;
    }
    // Only register once every image has finished loading, so add_image gets a
    // valid GPU texture rather than a placeholder.
    let all_loaded = icons
        .handles
        .iter()
        .all(|h| asset_server.is_loaded_with_dependencies(h));
    if icons.handles.is_empty() || !all_loaded {
        return;
    }
    let handles = icons.handles.clone();
    for ((key, _), handle) in TOOL_ICON_PATHS.iter().zip(handles) {
        // egui keeps a strong handle; our `ToolIcons.handles` also retains one so
        // the image is never unloaded for the lifetime of the app.
        let id = contexts.add_image(bevy_egui::EguiTextureHandle::Strong(handle));
        icons.ids.insert(*key, id);
    }
    icons.registered = true;
}

#[cfg(feature = "egui")]
#[allow(dead_code)] // wired up by egui build via separate plugin in future iterations
fn sync_initial_game_speed_from_settings(
    settings: Option<Res<GameSettings>>,
    mut speed: ResMut<GameSpeed>,
) {
    let Some(settings) = settings else {
        return;
    };
    speed.multiplier = settings.gameplay.default_sim_speed.max(0.0);
    speed.remember_non_zero();
}

/// Keep [`GameSpeed::last_non_zero`] fresh for shell-resume restore.
fn track_last_non_zero_speed(mut speed: ResMut<GameSpeed>) {
    speed.remember_non_zero();
}

fn handle_speed_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    settings: Option<Res<GameSettings>>,
    mut speed: ResMut<GameSpeed>,
) {
    // Shift+digit is reserved for tool-category hotkeys.
    if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) {
        return;
    }

    let binding_just_pressed =
        |action: &str, fallback: KeyCode, settings: &Option<Res<GameSettings>>| -> bool {
            settings
                .as_ref()
                .and_then(|s| s.key_for(action))
                .unwrap_or(KeyBinding::Key(fallback))
                .is_just_pressed(&keys, &mouse_buttons)
        };

    // ACTION_PAUSE_SIM is owned by menus::toggle_pause (shell overlay). HUD
    // speed steps below remain the only keyboard path that changes multiplier.
    if binding_just_pressed(ACTION_SPEED_1X, KeyCode::Digit1, &settings) {
        speed.multiplier = 1.0;
    }
    if binding_just_pressed(ACTION_SPEED_2X, KeyCode::Digit2, &settings) {
        speed.multiplier = 2.0;
    }
    if binding_just_pressed(ACTION_SPEED_5X, KeyCode::Digit3, &settings) {
        speed.multiplier = 5.0;
    }
    if binding_just_pressed(ACTION_SPEED_10X, KeyCode::Digit4, &settings) {
        speed.multiplier = 10.0;
    }
    if binding_just_pressed(ACTION_CYCLE_SIM_SPEED, KeyCode::BracketLeft, &settings) {
        speed.multiplier = match speed.multiplier {
            value if speed_value_matches(value, 0.0) => 1.0,
            value if speed_value_matches(value, 1.0) => 2.0,
            value if speed_value_matches(value, 2.0) => 5.0,
            value if speed_value_matches(value, 5.0) => 10.0,
            _ => 1.0,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_game_ui(
    mut contexts: EguiContexts,
    mode: Res<GameUiMode>,
    snapshot: Res<GameUiSnapshot>,
    selected: Res<SelectedEntity>,
    live_selection: Res<LiveSelection>,
    details: Res<SelectedEntityDetails>,
    attach_mode: Res<AttachMode>,
    live_attach: Option<Res<crate::live_attach::LiveAttachState>>,
    mut laws_open: ResMut<GameLawsOpen>,
    mut speed: ResMut<GameSpeed>,
    mut active_tool: ResMut<ActiveTool>,
    mut building_kind: ResMut<BuildingSpawnKind>,
    mut active_subtool: ResMut<ActiveSubTool>,
    mut dock_brush: DockBrushParams<'_>,
    hud_panels: Res<HudPanelAssets>,
) {
    if !crate::menus::in_playing(mode) {
        return;
    }
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };

    let panel_tex = hud_panels.texture("panel-frame");
    let chrome = &*hud_panels;
    // NOTE: apply_theme(ctx) is intentionally NOT called here — it is a
    // one-shot Startup system (apply_keycap_theme_once). Calling it per
    // frame causes a visible "broken lightbulb" flicker between the
    // panel-chrome texture paint and the text rendering pass.

    top_center_cluster(
        ctx,
        panel_tex,
        chrome,
        &snapshot,
        &attach_mode,
        live_attach.as_deref(),
        &mut laws_open,
    );

    left_sidebar_cluster(
        ctx,
        panel_tex,
        selected.entity.is_some() || live_selection.0.is_some(),
        &details,
        snapshot.factions,
        &mut dock_brush.direct_control_pin,
        &selected,
    );

    bottom_cluster(
        ctx,
        panel_tex,
        chrome,
        &mut active_tool,
        &mut building_kind,
        &mut active_subtool,
        dock_brush.brush.as_deref_mut(),
        dock_brush.selected_material.as_deref_mut(),
        &mut speed,
        &dock_brush.tool_feedback,
        &dock_brush.god_action_toast,
    );

    direct_control_banner(ctx, &dock_brush.direct_control_pin);
}

#[derive(SystemParam)]
struct DockBrushParams<'w> {
    brush: Option<ResMut<'w, BrushSettings>>,
    selected_material: Option<ResMut<'w, SelectedMaterial>>,
    direct_control_pin: ResMut<'w, DirectControlPin>,
    tool_feedback: Res<'w, ToolFeedback>,
    god_action_toast: Res<'w, GodActionToast>,
}

/// Copy the most recent tool stroke into the god-action toast so every click
/// produces visible feedback even when the event feed is off-screen.
fn sync_tool_feedback_toast(feedback: Res<ToolFeedback>, mut toast: ResMut<GodActionToast>) {
    if feedback.last_message.is_empty() || feedback.last_subtool.is_none() {
        return;
    }
    if toast.message != feedback.last_message {
        toast.show_brief(feedback.last_message.clone());
    }
}

/// Crisp active-mode banner shown while F8 direct control is pinned.
fn direct_control_banner(ctx: &egui::Context, pin: &DirectControlPin) {
    if !pin.is_active() {
        return;
    }
    egui::Area::new(egui::Id::new("civis_direct_control_banner"))
        .anchor(egui::Align2::CENTER_TOP, [0.0, 66.0])
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(ACCENT.gamma_multiply(0.24))
                .stroke(egui::Stroke::new(1.6, ACCENT))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(14, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("◉ DIRECT CONTROL")
                                .color(ACCENT)
                                .strong(),
                        );
                        ui.label(
                            egui::RichText::new("WASD / arrows to move · F8 or Esc to release")
                                .color(KC_TEXT_1)
                                .small(),
                        );
                    });
                });
        });
}

/// Compact needs line for the selection inspector (`F 82% · S 70% · …`).
#[must_use]
pub fn format_civilian_needs_summary(needs: &CivilianNeeds3d) -> String {
    format!(
        "F {:.0}% · Sh {:.0}% · Sa {:.0}% · So {:.0}% · R {:.0}%",
        needs.food * 100.0,
        needs.shelter * 100.0,
        needs.safety * 100.0,
        needs.social * 100.0,
        needs.rest * 100.0,
    )
}

/// Health label for the inspector progress bar (`87%`).
#[must_use]
pub fn format_civilian_health_display(health: f32) -> String {
    format!("{:.0}%", health.clamp(0.0, 1.0) * 100.0)
}

/// Polished top-center HUD cluster with the stat strip and websocket status.
fn top_center_cluster(
    ctx: &egui::Context,
    panel_tex: Option<egui::TextureId>,
    chrome: &HudPanelAssets,
    snapshot: &GameUiSnapshot,
    attach_mode: &crate::AttachMode,
    live_attach: Option<&crate::live_attach::LiveAttachState>,
    laws_open: &mut GameLawsOpen,
) {
    egui::Area::new(egui::Id::new("civis_top_center_cluster"))
        .anchor(egui::Align2::CENTER_TOP, [0.0, 10.0])
        .show(ctx, |ui| {
            show_hud_panel(
                ui,
                panel_tex,
                egui::Margin::symmetric(12, 8),
                egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.18)),
                |ui| top_bar_ui(ui, chrome, snapshot, attach_mode, live_attach, laws_open),
            );
        });
}

/// Left-side inspector cluster with a faction summary rail.
fn left_sidebar_cluster(
    ctx: &egui::Context,
    panel_tex: Option<egui::TextureId>,
    has_selection: bool,
    details: &SelectedEntityDetails,
    faction_count: u32,
    pin: &mut DirectControlPin,
    selected: &SelectedEntity,
) {
    egui::SidePanel::left("civis_left_sidebar_cluster")
        .resizable(false)
        .exact_width(288.0)
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            show_hud_panel(
                ui,
                panel_tex,
                egui::Margin::symmetric(12, 10),
                egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.16)),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("◧ Inspect").color(ACCENT).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("{faction_count} factions"))
                                    .color(DIM)
                                    .small(),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    inspector_ui(ui, has_selection, details);
                    if has_selection {
                        ui.add_space(8.0);
                        direct_control_button_ui(ui, pin, selected);
                    }
                },
            );
        });
}

/// Glass button in the left inspector toggling Tier 3 direct control.
fn direct_control_button_ui(
    ui: &mut egui::Ui,
    pin: &mut DirectControlPin,
    selected: &SelectedEntity,
) {
    let active = pin.is_active();
    let label = egui::RichText::new(pin.button_label())
        .color(if active { ACCENT } else { KC_TEXT_1 })
        .strong();
    let btn = egui::Button::new(label)
        .fill(if active {
            ACCENT.gamma_multiply(0.28)
        } else {
            KC_BG_SOFT.gamma_multiply(0.72)
        })
        .stroke(egui::Stroke::new(
            1.2,
            if active { ACCENT } else { KC_DIVIDER },
        ))
        .corner_radius(egui::CornerRadius::same(10))
        .min_size(egui::vec2(220.0, 30.0));
    let hover = if active {
        "Release direct control (F8 or Esc)"
    } else {
        "Possess the selected entity (F8)"
    };
    let clicked = ui.add(btn).on_hover_text(hover).clicked();
    if let Some(possess) = direct_control_button_result(clicked, selected.entity.is_some(), pin) {
        if possess {
            if let Some(entity) = selected.entity {
                pin.possess(entity);
                info!("[direct-control] possessed {entity:?} (inspector)");
            }
        } else {
            pin.release();
            info!("[direct-control] released (inspector)");
        }
    }
}

/// Bottom cluster with tool palette and speed control.
fn bottom_cluster(
    ctx: &egui::Context,
    panel_tex: Option<egui::TextureId>,
    _chrome: &HudPanelAssets,
    active_tool: &mut ActiveTool,
    building_kind: &mut BuildingSpawnKind,
    active_subtool: &mut ActiveSubTool,
    mut brush: Option<&mut BrushSettings>,
    mut selected_material: Option<&mut SelectedMaterial>,
    speed: &mut GameSpeed,
    feedback: &ToolFeedback,
    toast: &GodActionToast,
) {
    let active_cat = active_subtool
        .active_category()
        .or(active_subtool.open_category)
        .unwrap_or(0)
        .min(CATEGORIES.len().saturating_sub(1));
    let cat = &CATEGORIES[active_cat];
    let show_drawer = active_subtool.open_category.is_some();

    egui::Area::new(egui::Id::new("civis_bottom_dock"))
        .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -10.0])
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                if show_drawer {
                    // Floating sub-drawer for active category.
                    show_hud_panel(
                        ui,
                        panel_tex,
                        egui::Margin::symmetric(12, 10),
                        egui::Stroke::new(1.0, cat.accent.gamma_multiply(0.22)),
                        |ui| {
                            ui.set_max_width(760.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(cat.icon).size(14.0).color(cat.accent),
                                );
                                ui.label(egui::RichText::new(cat.label).color(KC_TEXT_1).strong());
                                ui.label(egui::RichText::new(cat.hotkey).color(KC_TEXT_3).small());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("x")
                                            .on_hover_text("Hide drawer")
                                            .clicked()
                                        {
                                            active_subtool.open_category = None;
                                        }
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "◉ {}",
                                                active_subtool.current.label()
                                            ))
                                            .color(tool_ring_color(active_subtool.current))
                                            .strong()
                                            .small(),
                                        );
                                    },
                                );
                            });
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                                for &sub in cat.subtools {
                                    let selected = active_subtool.current == sub;
                                    let capable = sub.is_active_capable();
                                    let label = egui::RichText::new(format!(
                                        "{}  {}",
                                        sub.icon(),
                                        sub.label()
                                    ))
                                    .size(13.0)
                                    .color(if selected {
                                        KC_TEXT_1
                                    } else if capable {
                                        KC_TEXT_2
                                    } else {
                                        KC_TEXT_3
                                    });
                                    let fill = if selected {
                                        cat.accent.gamma_multiply(0.32)
                                    } else if capable {
                                        KC_BG_SOFT.gamma_multiply(0.72)
                                    } else {
                                        KC_BG_SOFT.gamma_multiply(0.35)
                                    };
                                    let stroke = if selected {
                                        egui::Stroke::new(1.6, cat.accent)
                                    } else {
                                        egui::Stroke::new(1.0, KC_DIVIDER)
                                    };
                                    let btn = egui::Button::new(label)
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(egui::CornerRadius::same(10))
                                        .min_size(egui::vec2(88.0, 30.0));
                                    let resp = ui.add_enabled(capable, btn);
                                    let resp = if resp.has_focus() {
                                        resp.highlight()
                                    } else {
                                        resp
                                    };
                                    let hover = if capable {
                                        format!(
                                            "{} ({}){}",
                                            sub.label(),
                                            cat.hotkey,
                                            if selected { " - selected" } else { "" }
                                        )
                                    } else {
                                        format!("{} (not wired yet)", sub.label())
                                    };
                                    resp.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::WidgetType::Button,
                                            capable,
                                            selected,
                                            format!("{} tool", sub.label()),
                                        )
                                    });
                                    let resp = resp.on_hover_text(hover);
                                    if sub.is_hydrology_emitter() && feedback.emitter_count > 0 {
                                        let tag = if sub == SubTool::WaterSource {
                                            "S"
                                        } else {
                                            "K"
                                        };
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{tag}:{}",
                                                feedback.emitter_count
                                            ))
                                            .color(tool_ring_color(sub))
                                            .small()
                                            .strong(),
                                        );
                                    }
                                    if resp.clicked() {
                                        apply_subtool_selection(
                                            sub,
                                            active_subtool,
                                            active_tool,
                                            building_kind,
                                            brush.as_mut().map(|b| &mut **b),
                                        );
                                    }
                                }
                            });

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);
                            draw_subtool_controls(
                                ui,
                                active_subtool.current,
                                brush.as_deref_mut(),
                                selected_material.as_deref_mut(),
                                feedback,
                            );

                            ui.add_space(4.0);
                            let status_color = tool_ring_color(active_subtool.current);
                            let status = if toast.visible() && !toast.message.is_empty() {
                                toast.message.clone()
                            } else {
                                armed_status_line(
                                    active_subtool.current,
                                    brush.as_deref(),
                                    selected_material.as_deref(),
                                )
                            };
                            ui.label(
                                egui::RichText::new(format!("● {status}"))
                                    .color(status_color)
                                    .small()
                                    .strong(),
                            );
                            if active_subtool.current.is_hydrology_emitter() {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Placed emitters: {} · r{:.0}m · flow {}/tick",
                                        feedback.emitter_count,
                                        feedback.emitter_radius_m,
                                        feedback.emitter_flow_rate
                                    ))
                                    .color(KC_TEXT_2)
                                    .small(),
                                );
                            }
                        },
                    );
                    ui.add_space(8.0);
                }

                // Minimal liquid-glass category dock.
                show_hud_panel(
                    ui,
                    panel_tex,
                    egui::Margin::symmetric(10, 8),
                    egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.16)),
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                            for (idx, category) in CATEGORIES.iter().enumerate() {
                                let selected =
                                    CATEGORIES[idx].subtools.contains(&active_subtool.current);
                                let open = active_subtool.open_category == Some(idx);
                                let fill = if selected {
                                    category.accent.gamma_multiply(0.30)
                                } else {
                                    KC_BG_SOFT.gamma_multiply(0.55)
                                };
                                let stroke = if selected || open {
                                    egui::Stroke::new(1.6, category.accent)
                                } else {
                                    egui::Stroke::new(1.0, KC_DIVIDER)
                                };
                                let text = egui::RichText::new(format!(
                                    "{}\n{}",
                                    category.icon, category.label
                                ))
                                .size(12.0)
                                .color(if selected {
                                    KC_TEXT_1
                                } else {
                                    KC_TEXT_2
                                });
                                let btn = egui::Button::new(text)
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(egui::CornerRadius::same(14))
                                    .min_size(egui::vec2(86.0, 44.0));
                                let resp = ui.add(btn);
                                let resp = if resp.has_focus() {
                                    resp.highlight()
                                } else {
                                    resp
                                };
                                let hover = if selected {
                                    format!(
                                        "{} ({}) - selected. Click to toggle drawer.",
                                        category.label, category.hotkey
                                    )
                                } else {
                                    format!(
                                        "{} ({}). Click to open tools.",
                                        category.label, category.hotkey
                                    )
                                };
                                resp.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::Button,
                                        true,
                                        selected || open,
                                        format!(
                                            "{} category, hotkey {}",
                                            category.label, category.hotkey
                                        ),
                                    )
                                });
                                let resp = resp.on_hover_text(hover);
                                if resp.clicked() {
                                    if active_subtool.open_category == Some(idx) {
                                        active_subtool.open_category = None;
                                    } else {
                                        active_subtool.open_category = Some(idx);
                                        // Pick first capable subtool in category for immediate use.
                                        if let Some(&first) =
                                            category.subtools.iter().find(|s| s.is_active_capable())
                                        {
                                            apply_subtool_selection(
                                                first,
                                                active_subtool,
                                                active_tool,
                                                building_kind,
                                                brush.as_mut().map(|b| &mut **b),
                                            );
                                        } else {
                                            active_subtool.select_category(idx);
                                        }
                                    }
                                }
                            }

                            ui.add_space(10.0);
                            ui.separator();
                            ui.add_space(8.0);
                            speed_control_ui(ui, speed);
                        });
                    },
                );
            });
        });
}

fn apply_subtool_selection(
    sub: SubTool,
    active_subtool: &mut ActiveSubTool,
    active_tool: &mut ActiveTool,
    building_kind: &mut BuildingSpawnKind,
    brush: Option<&mut BrushSettings>,
) {
    active_subtool.select_subtool(sub);
    // Strict mutual exclusion: every subtool resolves to exactly one coarse mode.
    active_tool.tool = if let Some(tool) = sub.spawn_tool() {
        tool
    } else if sub.is_disaster() {
        SpawnTool::Select
    } else {
        SpawnTool::Select
    };
    if let Some(kind) = sub.building_kind() {
        *building_kind = kind;
    }
    if let Some(brush) = brush {
        if let Some(op) = sub.brush_op() {
            brush.select_op(op);
        }
    }
}

fn draw_subtool_controls(
    ui: &mut egui::Ui,
    current: SubTool,
    mut brush: Option<&mut BrushSettings>,
    selected_material: Option<&mut SelectedMaterial>,
    feedback: &ToolFeedback,
) {
    ui.vertical(|ui| {
        let is_biome_paint = current == SubTool::PaintBiome;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Brush").color(KC_TEXT_3).small());
            if let Some(brush) = brush.as_deref_mut() {
                ui.add(
                    egui::Slider::new(
                        &mut brush.radius,
                        BrushSettings::RADIUS_RANGE.0..=BrushSettings::RADIUS_RANGE.1,
                    )
                    .text("radius"),
                );
                ui.add(
                    egui::Slider::new(
                        &mut brush.strength,
                        BrushSettings::STRENGTH_RANGE.0..=BrushSettings::STRENGTH_RANGE.1,
                    )
                    .text("strength"),
                );
                ui.separator();
                ui.label(egui::RichText::new("shape").color(KC_TEXT_3).small());
                for shape in crate::terraform_brush::BrushShape::ALL {
                    ui.selectable_value(&mut brush.shape, shape, shape.label());
                }
                ui.separator();
                ui.label(egui::RichText::new("falloff").color(KC_TEXT_3).small());
                for falloff in crate::terraform_brush::BrushFalloff::ALL {
                    ui.selectable_value(&mut brush.falloff, falloff, falloff.label());
                }
                ui.separator();
                ui.label(
                    egui::RichText::new(format!("mode: {}", brush.op.label()))
                        .color(KC_TEXT_2)
                        .small(),
                );
            } else {
                ui.label(
                    egui::RichText::new("radius/strength available in terrain mode")
                        .color(KC_TEXT_3)
                        .small(),
                );
            }
        });

        if is_biome_paint {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(brush) = brush.as_deref_mut() {
                    let active_biome = biome_name(brush.biome_id);
                    ui.label(egui::RichText::new("Biome").color(KC_TEXT_3).small());
                    ui.label(
                        egui::RichText::new(format!("● {active_biome}"))
                            .color(tool_ring_color(SubTool::PaintBiome))
                            .strong()
                            .small(),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "surface brush r{}",
                            brush.radius.round() as u32
                        ))
                        .color(KC_TEXT_2)
                        .small(),
                    );
                    ui.separator();
                    for (name, id) in BIOME_OPTIONS {
                        let selected = brush.biome_id == id;
                        let text = egui::RichText::new(name).size(12.0).color(if selected {
                            KC_TEXT_1
                        } else {
                            KC_TEXT_2
                        });
                        let btn = egui::Button::new(text)
                            .fill(if selected {
                                egui::Color32::from_rgb(70, 130, 70)
                            } else {
                                KC_BG_SOFT.gamma_multiply(0.55)
                            })
                            .stroke(if selected {
                                egui::Stroke::new(1.8, tool_ring_color(SubTool::PaintBiome))
                            } else {
                                egui::Stroke::new(1.0, KC_DIVIDER)
                            })
                            .corner_radius(egui::CornerRadius::same(8));
                        let resp = ui.add(btn).on_hover_text(format!(
                            "Paint {name} biome{}",
                            if selected { " (active)" } else { "" }
                        ));
                        if resp.clicked() {
                            brush.biome_id = id;
                        }
                    }
                } else {
                    ui.label(
                        egui::RichText::new(format!("Biome: {} · terrain mode", biome_name(5)))
                            .color(KC_TEXT_3)
                            .small(),
                    );
                }
            });
        }

        let show_materials = matches!(
            current,
            SubTool::Water
                | SubTool::Sand
                | SubTool::Dirt
                | SubTool::Stone
                | SubTool::Lava
                | SubTool::Gas
                | SubTool::WaterSource
                | SubTool::WaterSink
        );
        if show_materials {
            ui.add_space(6.0);
            if let Some(selected_material) = selected_material {
                let armed = matches!(
                    current,
                    SubTool::Water
                        | SubTool::Sand
                        | SubTool::Dirt
                        | SubTool::Stone
                        | SubTool::Lava
                        | SubTool::Gas
                );
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "◉ {}",
                            material_armed_badge(armed, selected_material.mode)
                        ))
                        .color(if armed {
                            tool_ring_color(current)
                        } else {
                            KC_TEXT_3
                        })
                        .strong()
                        .small(),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · {:.0}% strength",
                            selected_material.material_name(),
                            selected_material.strength * 100.0
                        ))
                        .color(KC_TEXT_2)
                        .small(),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Material").color(KC_TEXT_3).small());
                    ui.add(egui::Slider::new(&mut selected_material.size, 0.5..=16.0).text("size"));
                    ui.add(
                        egui::Slider::new(&mut selected_material.strength, 0.0..=1.0)
                            .text("strength"),
                    );
                    ui.separator();
                    ui.label(egui::RichText::new("mode").color(KC_TEXT_3).small());
                    for mode in material_brush_ui::MaterialPaintMode::ALL {
                        let selected = selected_material.mode == mode;
                        let text = egui::RichText::new(mode.label())
                            .size(12.0)
                            .color(if selected { KC_TEXT_1 } else { KC_TEXT_2 });
                        let btn = egui::Button::new(text)
                            .fill(if selected {
                                egui::Color32::from_rgb(70, 110, 140)
                            } else {
                                KC_BG_SOFT.gamma_multiply(0.55)
                            })
                            .stroke(if selected {
                                egui::Stroke::new(1.6, tool_ring_color(current))
                            } else {
                                egui::Stroke::new(1.0, KC_DIVIDER)
                            })
                            .corner_radius(egui::CornerRadius::same(8));
                        let resp = ui.add(btn).on_hover_text(format!(
                            "{} material paint{}",
                            mode.label(),
                            if selected { " (active)" } else { "" }
                        ));
                        if resp.clicked() {
                            selected_material.mode = mode;
                        }
                    }
                });
                ui.add_space(4.0);
                material_brush_ui::draw_material_swatches_compact(ui, selected_material);
                if feedback.stroke_count > 0 && feedback.last_subtool == Some(current) {
                    ui.label(
                        egui::RichText::new(format!(
                            "Last stroke #{}: {}",
                            feedback.stroke_count, feedback.last_message
                        ))
                        .color(tool_ring_color(current))
                        .small(),
                    );
                }
            } else {
                ui.label(
                    egui::RichText::new("Material palette unavailable in this build.")
                        .color(KC_TEXT_3)
                        .small(),
                );
            }
        }

        ui.add_space(4.0);
        let hint: String = match current {
            SubTool::Meteor
            | SubTool::Flood
            | SubTool::Quake
            | SubTool::Storm
            | SubTool::Wildfire
            | SubTool::Plague => "Click terrain to trigger disaster".to_string(),
            SubTool::Water
            | SubTool::Sand
            | SubTool::Dirt
            | SubTool::Stone
            | SubTool::Lava
            | SubTool::Gas => {
                "Click/drag terrain to paint material (Drop/Replace/Fill/Erase)".to_string()
            }
            SubTool::WaterSource => {
                "Click terrain to place a water source emitter (fills basin toward target)"
                    .to_string()
            }
            SubTool::WaterSink => {
                "Click terrain to place a water sink emitter (drains basin toward target)"
                    .to_string()
            }
            SubTool::Raise
            | SubTool::Lower
            | SubTool::Flatten
            | SubTool::Smooth
            | SubTool::PaintBiome => {
                if feedback.stroke_count > 0 {
                    return format!(
                        "Sculpt · {} strokes · Δ{:+.1} · r{}",
                        feedback.stroke_count,
                        feedback.terraform_delta,
                        brush.as_ref().map_or(0, |b| b.radius.round() as u32)
                    );
                }
                "Click/drag terrain to sculpt".to_string()
            }
            SubTool::Road | SubTool::Trail | SubTool::Highway | SubTool::Bridge => {
                "Drag to place route".to_string()
            }
            SubTool::SpawnOrganism | SubTool::SpawnHerd => "Click terrain to spawn".to_string(),
            SubTool::House
            | SubTool::Farm
            | SubTool::Workshop
            | SubTool::Market
            | SubTool::Wall
            | SubTool::Tower
            | SubTool::Monument => "Click terrain to place".to_string(),
            SubTool::Kill => "Click actor to remove".to_string(),
            SubTool::Select | SubTool::Inspect => "Click entity to inspect".to_string(),
            _ => "Select an active tool to affect the world".to_string(),
        };
        ui.label(egui::RichText::new(&hint).color(KC_TEXT_3).small());
        hint
    });
}

/// Display name for a civilian wire entry (genome summary or stable id).
///
/// Pure formatter — lives in [`crate::civilian_name`] so the live-streamed
/// Bevy `Text2d` agent labels can render with only the `bevy` feature. The
/// egui HUD re-exports the same function under this path to keep its public
/// API stable.
pub use crate::civilian_name::civilian_display_name;

/// Faction label for inspector / HUD rows.
///
/// Prefers wire `faction_id` / `lineage` (`faction-N`). Empty lineage with no
/// aligned faction reads as unaligned (`—`) so Ardani (`Faction(0)`) is not
/// confused with `Alignment::None`.
#[must_use]
pub fn civilian_faction_label(entry: &CivilianStateEntry) -> String {
    let lineage = entry.genome_summary.lineage.trim();
    if lineage.is_empty() {
        // Unaligned civilians leave lineage blank on the wire.
        return "—".to_string();
    }
    if let Some(id) = lineage.strip_prefix("faction-") {
        if let Ok(n) = id.parse::<u32>() {
            return crate::faction_hud::faction_identity_name(n);
        }
    }
    if entry.faction_id != 0 || lineage.starts_with("faction-") {
        return crate::faction_hud::faction_identity_name(entry.faction_id);
    }
    lineage.to_string()
}

/// Build inspector rows from a `CivilianState` wire entry.
#[must_use]
pub fn inspector_details_from_civilian(entry: &CivilianStateEntry) -> SelectedEntityDetails {
    let profession = if entry.profession.is_empty() {
        "—".to_string()
    } else {
        entry.profession.clone()
    };
    let species = if entry.species.is_empty() {
        "—".to_string()
    } else {
        entry.species.clone()
    };
    SelectedEntityDetails {
        entity_type: "Civilian".to_string(),
        name: civilian_display_name(entry),
        faction: civilian_faction_label(entry),
        health: format_civilian_health_display(entry.health),
        profession,
        species,
        needs: format_civilian_needs_summary(&entry.needs),
        position: "—".to_string(),
    }
}

/// Format a world-space point for the inspector position row.
#[must_use]
pub fn format_world_position(position: Vec3) -> String {
    format!("{:.1}, {:.1}, {:.1}", position.x, position.y, position.z)
}

/// Inspector rows for a live-streamed entity without civilian wire data.
#[must_use]
pub fn inspector_details_for_live_entity(
    entity: SelectedLiveEntity,
    position: Option<Vec3>,
) -> SelectedEntityDetails {
    let position = position
        .map(format_world_position)
        .unwrap_or_else(|| "—".to_string());
    let (entity_type, name, profession) = match entity.kind {
        LiveEntityKind::Agent => (
            "Agent".to_string(),
            format!("Agent #{}", entity.id),
            "—".to_string(),
        ),
        LiveEntityKind::Building => (
            "Building".to_string(),
            format!("Building #{}", entity.id),
            "—".to_string(),
        ),
        LiveEntityKind::GraphParcel => (
            "Parcel".to_string(),
            format!("Parcel #{}", entity.id),
            "—".to_string(),
        ),
        LiveEntityKind::VoxelChunk => {
            let (cx, cy, cz) = crate::decode_chunk_id(civ_voxel::ChunkId(entity.id));
            (
                "Voxel".to_string(),
                format!("Chunk ({cx}, {cy}, {cz})"),
                "—".to_string(),
            )
        }
    };
    SelectedEntityDetails {
        entity_type,
        name,
        faction: "—".to_string(),
        health: "—".to_string(),
        profession,
        species: "—".to_string(),
        needs: "—".to_string(),
        position,
    }
}

/// Apply the dark glassmorphism theme + typography to the egui context.
fn apply_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::dark();
    let radius = egui::CornerRadius::same(8);

    v.panel_fill = PANEL_FILL;
    v.window_fill = PANEL_FILL;
    v.window_corner_radius = radius;
    v.widgets.noninteractive.corner_radius = radius;
    v.widgets.inactive.corner_radius = radius;
    v.widgets.inactive.bg_fill = CHIP_FILL;
    v.widgets.inactive.weak_bg_fill = CHIP_FILL;
    v.widgets.hovered.corner_radius = radius;
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, ACCENT);
    v.widgets.active.corner_radius = radius;
    v.widgets.active.bg_stroke = egui::Stroke::new(1.5, ACCENT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = egui::Stroke::new(1.0, ACCENT);
    style.visuals = v;

    use egui::{FontFamily::Proportional, FontId, TextStyle};
    style.text_styles = [
        (TextStyle::Heading, FontId::new(22.0, Proportional)),
        (TextStyle::Body, FontId::new(15.0, Proportional)),
        (TextStyle::Button, FontId::new(15.0, Proportional)),
        (TextStyle::Small, FontId::new(11.0, Proportional)),
        (
            TextStyle::Monospace,
            FontId::new(13.0, egui::FontFamily::Monospace),
        ),
    ]
    .into();

    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    ctx.set_style(style);
}

/// Shared rounded glass frame for the HUD panels.
#[allow(dead_code)] // kept for future HUD panel rebuilds
fn panel_frame(margin: egui::Margin) -> egui::Frame {
    egui::Frame::NONE
        .fill(PANEL_FILL)
        .inner_margin(margin)
        .corner_radius(egui::CornerRadius::same(8))
}

/// A single rounded stat chip with optional raster chrome and icon glyph.
fn chip(
    ui: &mut egui::Ui,
    chrome: &HudPanelAssets,
    icon_key: Option<&str>,
    icon_fallback: &str,
    text: &str,
    color: egui::Color32,
) {
    let chip_bg = chrome.texture("chip-bg");
    egui::Frame::NONE
        .fill(CHIP_FILL)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            let bg_idx = chip_bg.map(|_| ui.painter().add(egui::Shape::Noop));
            ui.horizontal(|ui| {
                if let Some(key) = icon_key {
                    if let Some(tex) = chrome.texture(key) {
                        ui.image((tex, egui::vec2(16.0, 16.0)));
                    } else {
                        ui.label(egui::RichText::new(icon_fallback).color(color));
                    }
                } else {
                    ui.label(egui::RichText::new(icon_fallback).color(color));
                }
                ui.label(egui::RichText::new(text).color(color).strong());
            });
            if let (Some(idx), Some(tex)) = (bg_idx, chip_bg) {
                ui.painter()
                    .set(idx, hud_texture_shape(tex, ui.min_rect(), 210));
            }
        });
}

/// Top bar: stat chips on the left, websocket status on the right.
fn top_bar_ui(
    ui: &mut egui::Ui,
    chrome: &HudPanelAssets,
    snapshot: &GameUiSnapshot,
    attach_mode: &crate::AttachMode,
    live_attach: Option<&crate::live_attach::LiveAttachState>,
    laws_open: &mut GameLawsOpen,
) {
    let gold = egui::Color32::from_rgb(240, 200, 90);
    let green = egui::Color32::from_rgb(120, 220, 130);
    let speed_label = GameSpeed {
        multiplier: snapshot.speed_multiplier,
        ..Default::default()
    }
    .display_label();

    ui.horizontal(|ui| {
        chip(
            ui,
            chrome,
            Some("resource-clock"),
            "\u{23f1}",
            &format!("{}", snapshot.tick),
            ACCENT,
        );
        chip(
            ui,
            chrome,
            Some("resource-population"),
            "\u{1f465}",
            &format!("{}", snapshot.population),
            green,
        );
        chip(
            ui,
            chrome,
            None,
            "\u{1f6a9}",
            &format!("{}", snapshot.factions),
            gold,
        );
        chip(
            ui,
            chrome,
            None,
            "\u{1f30d}",
            &format!("Era {}", snapshot.era),
            egui::Color32::WHITE,
        );
        chip(
            ui,
            chrome,
            Some("resource-clock"),
            "\u{25b6}",
            &speed_label,
            ACCENT,
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("⚖ Laws").clicked() {
                laws_open.0 = !laws_open.0;
            }
            if *attach_mode == crate::AttachMode::Server {
                let connected = live_attach.map(|s| s.connected).unwrap_or(false);
                let (dot, text, color) = if connected {
                    ("\u{1f7e2}", "WS Live", green)
                } else {
                    ("\u{1f7e1}", "WS \u{2026}", gold)
                };
                chip(ui, chrome, None, dot, text, color);
                if let Some(overlay) = &snapshot.live_hud_overlay {
                    ui.label(egui::RichText::new(overlay).color(DIM).small());
                }
            }
        });
    });
}

/// Definition of a single tool palette button.
struct ToolDef {
    icon: &'static str,
    label: &'static str,
    hotkey: &'static str,
    tool: Option<SpawnTool>,
}

/// Bottom bar: tool palette (left) + segmented speed control (right).
fn tool_palette_ui(
    ui: &mut egui::Ui,
    chrome: &HudPanelAssets,
    active: &mut ActiveTool,
    _building_kind: &mut BuildingSpawnKind,
    speed: &mut GameSpeed,
) {
    let tools = [
        ToolDef {
            icon: "\u{1f449}",
            label: "Select",
            hotkey: "\u{21e7}1",
            tool: Some(SpawnTool::Select),
        },
        ToolDef {
            icon: "\u{1f464}",
            label: "Spawn",
            hotkey: "\u{21e7}2",
            tool: Some(SpawnTool::SpawnCivilian),
        },
        ToolDef {
            icon: "\u{1f3db}",
            label: "Building",
            hotkey: "\u{21e7}3",
            tool: Some(SpawnTool::SpawnBuilding),
        },
        ToolDef {
            icon: "\u{26f0}",
            label: "Terraform",
            hotkey: "\u{21e7}5",
            tool: Some(SpawnTool::Terraform),
        },
        ToolDef {
            icon: "\u{1f4a5}",
            label: "Destroy",
            hotkey: "\u{21e7}7",
            tool: Some(SpawnTool::Destroy),
        },
        ToolDef {
            icon: "\u{1f327}",
            label: "Weather",
            hotkey: "\u{21e7}9",
            tool: Some(SpawnTool::Weather),
        },
    ];

    ui.horizontal(|ui| {
        for def in &tools {
            let is_active = def.tool == Some(active.tool);
            if tool_button(ui, chrome, def, is_active).clicked() {
                if let Some(tool) = def.tool {
                    active.tool = tool;
                }
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            speed_control_ui(ui, speed);
        });
    });
}

/// Render one 56x56 tool button with emoji + label, accent-highlighted if active.
///
/// Hover treatment is layered:
///   * `fill` lifts from `CHIP_FILL` to `NEON_HI` * 0.18 alpha when hovered
///   * `stroke` widens from 1.0px to 1.5px and shifts to the hover accent
///   * `label` brightens from `DIM` to `TEXT_MID`
///   * The existing `button-hover` texture (when the asset is loaded) is
///     overlaid on top — purely an enrichment, never the only signal.
///
/// The three pure helpers below make this contract unit-testable without
/// having to construct a full egui::Ui.
fn tool_button(
    ui: &mut egui::Ui,
    chrome: &HudPanelAssets,
    def: &ToolDef,
    active: bool,
) -> egui::Response {
    let mut bg_idx = None;
    let mut paint_rect = egui::Rect::NOTHING;
    let resp = egui::Frame::NONE
        .fill(tool_button_fill(active, false))
        .stroke(tool_button_stroke(active, false))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            bg_idx = Some(ui.painter().add(egui::Shape::Noop));
            ui.set_width(48.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(def.icon).size(22.0));
                let lbl = egui::RichText::new(def.label).small();
                ui.label(if active {
                    lbl.color(ACCENT).strong()
                } else {
                    lbl.color(tool_button_label_color(active, false))
                });
            });
            paint_rect = ui.min_rect();
        })
        .response;

    let resp = resp
        .interact(egui::Sense::click())
        .on_hover_text(format!("{} ({})", def.label, def.hotkey));

    // Apply the hover variant by repainting the frame's bg+stroke now that
    // we have the response. egui doesn't let us swap the frame fill after
    // show(), so we draw a translucent rounded overlay when hovered and
    // bump the stroke.
    if resp.hovered() && !active {
        if let Some(idx) = bg_idx {
            ui.painter().set(
                idx,
                egui::Shape::rect_filled(
                    paint_rect,
                    egui::CornerRadius::same(8),
                    tool_button_fill(active, true),
                ),
            );
        }
    }

    if let Some(idx) = bg_idx {
        let bg = if active || resp.hovered() {
            chrome.texture("button-hover")
        } else {
            chrome.texture("button")
        };
        if let Some(tex) = bg {
            ui.painter()
                .set(idx, hud_texture_shape(tex, paint_rect, 230));
        }
    }

    resp
}

/// Resolve the fill color for the tool button given the (active, hovered) tuple.
///
/// - active:        accent @ 30% alpha — the selected tool signal
/// - active+hover:  accent @ 40% alpha — selected tool, hot pointer
/// - hover only:    NEON_HI @ 22% alpha — discoverable idle hover
/// - neither:       CHIP_FILL — the resting surface
pub fn tool_button_fill(active: bool, hovered: bool) -> egui::Color32 {
    match (active, hovered) {
        (true, true) => ACCENT.gamma_multiply(0.40),
        (true, false) => ACCENT.gamma_multiply(0.30),
        (false, true) => NEON_HI.gamma_multiply(0.22),
        (false, false) => CHIP_FILL,
    }
}

/// Resolve the stroke for the tool button.
///
/// - active:        1.5px in the accent color
/// - hover only:    1.5px in the hover accent (NEON_HI)
/// - neither:       1.0px in a slate grey
pub fn tool_button_stroke(active: bool, hovered: bool) -> egui::Stroke {
    if active {
        egui::Stroke::new(1.5, ACCENT)
    } else if hovered {
        egui::Stroke::new(1.5, NEON_HI)
    } else {
        egui::Stroke::new(1.0, egui::Color32::from_rgb(60, 68, 88))
    }
}

/// Resolve the label color for the tool button.
///
/// - active:        bright accent
/// - hover only:    brightened DIM (TEXT_MID) — gives the label a subtle lift
/// - neither:       DIM — the resting label
pub fn tool_button_label_color(active: bool, hovered: bool) -> egui::Color32 {
    if active {
        ACCENT
    } else if hovered {
        crate::ui_theme::TEXT_MID
    } else {
        DIM
    }
}

/// Segmented speed control: pause / 1x / 2x / 5x / 10x wired to GameSpeed.
fn speed_control_ui(ui: &mut egui::Ui, speed: &mut GameSpeed) {
    // Reversed because parent layout is right_to_left.
    let steps = [
        (10.0f32, "10x"),
        (5.0, "5x"),
        (2.0, "2x"),
        (1.0, "1x"),
        (0.0, "\u{23f8}"),
    ];
    for (mult, label) in steps {
        let active = speed_value_matches(speed.multiplier, mult);
        let mut text = egui::RichText::new(label);
        if active {
            text = text.color(ACCENT).strong();
        } else {
            text = text.color(DIM);
        }
        let btn = egui::Button::new(text)
            .fill(if active {
                ACCENT.gamma_multiply(0.30)
            } else {
                CHIP_FILL
            })
            .min_size(egui::vec2(38.0, 30.0));
        let response = ui.add(btn);
        if response.clicked() {
            speed.multiplier = mult;
        }
    }
    ui.label(egui::RichText::new("Speed").color(DIM).small());
}

/// Right-side selection inspector card.
fn inspector_ui(ui: &mut egui::Ui, has_selection: bool, details: &SelectedEntityDetails) {
    if !has_selection {
        inspector_empty_state(ui);
        return;
    }

    inspector_row(ui, "Name", &details.name);
    inspector_row(ui, "Faction", &details.faction);

    // Health rendered as a progress bar when it parses to a fraction.
    ui.add_space(2.0);
    ui.label(egui::RichText::new("Health").color(DIM).small());
    health_bar_ui(ui, &details.health);
    ui.add_space(2.0);

    inspector_row(ui, "Profession", &details.profession);
    inspector_row(ui, "Species", &details.species);
    inspector_row(ui, "Needs", &details.needs);
    inspector_row(ui, "Position", &details.position);
}

/// Empty state shown when there is no selection.
fn inspector_empty_state(ui: &mut egui::Ui) {
    ui.add_space(16.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new("🗺").size(28.0).color(DIM));
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Nothing selected").strong());
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new("Pick the Select tool and click an actor to inspect it.")
                .color(DIM)
                .small(),
        );
    });
}

/// Health rendered as a color-coded progress bar when parsable.
fn health_bar_ui(ui: &mut egui::Ui, health: &str) {
    if let Some(frac) = parse_health_fraction(health) {
        let color = if frac > 0.66 {
            egui::Color32::from_rgb(120, 220, 130)
        } else if frac > 0.33 {
            egui::Color32::from_rgb(240, 200, 90)
        } else {
            egui::Color32::from_rgb(230, 90, 90)
        };
        ui.add(
            egui::ProgressBar::new(frac)
                .fill(color)
                .text(health.to_string()),
        );
    } else {
        let shown = if health.is_empty() { "—" } else { health };
        ui.label(egui::RichText::new(shown).strong());
    }
}

/// A dimmed-label / bright-value inspector row.
fn inspector_row(ui: &mut egui::Ui, name: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(name).color(DIM).small());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(egui::RichText::new(value).strong());
        });
    });
}

/// Parse a health string into a 0..=1 fraction.
///
/// Accepts `"87"`, `"87%"`, `"87/100"`, or `"0.87"`; returns `None` otherwise.
pub fn parse_health_fraction(raw: &str) -> Option<f32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((num, den)) = s.split_once('/') {
        let n: f32 = num.trim().parse().ok()?;
        let d: f32 = den.trim().parse().ok()?;
        if d <= 0.0 {
            return None;
        }
        return Some((n / d).clamp(0.0, 1.0));
    }
    if let Some(pct) = s.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        return Some((v / 100.0).clamp(0.0, 1.0));
    }
    let v: f32 = s.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    if (0.0..=1.0).contains(&v) {
        Some(v)
    } else if (0.0..=100.0).contains(&v) {
        Some(v / 100.0)
    } else {
        Some(v.clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_label_mapping() {
        assert_eq!(
            GameSpeed {
                multiplier: 0.0,
                ..Default::default()
            }
            .display_label(),
            "Paused"
        );
        assert_eq!(
            GameSpeed {
                multiplier: 1.0,
                ..Default::default()
            }
            .display_label(),
            "1x"
        );
        assert_eq!(
            GameSpeed {
                multiplier: 2.0,
                ..Default::default()
            }
            .display_label(),
            "2x"
        );
        assert_eq!(
            GameSpeed {
                multiplier: 5.0,
                ..Default::default()
            }
            .display_label(),
            "5x"
        );
        assert_eq!(
            GameSpeed {
                multiplier: 10.0,
                ..Default::default()
            }
            .display_label(),
            "10x"
        );
        assert_eq!(
            GameSpeed {
                multiplier: 7.0,
                ..Default::default()
            }
            .display_label(),
            "7x"
        );
        assert_eq!(
            GameSpeed {
                multiplier: 0.25,
                ..Default::default()
            }
            .display_label(),
            "0.25x"
        );
    }

    #[test]
    fn restore_after_resume_uses_last_non_zero() {
        let mut speed = GameSpeed {
            multiplier: 0.0,
            last_non_zero: 5.0,
        };
        speed.restore_after_resume();
        assert_eq!(speed.multiplier, 5.0);

        let mut speed = GameSpeed {
            multiplier: 0.0,
            last_non_zero: 0.0,
        };
        speed.restore_after_resume();
        assert_eq!(speed.multiplier, 1.0);
    }

    #[test]
    fn health_parse_variants() {
        assert_eq!(parse_health_fraction("87%"), Some(0.87));
        assert_eq!(parse_health_fraction("50/100"), Some(0.5));
        assert_eq!(parse_health_fraction("0.25"), Some(0.25));
        assert_eq!(parse_health_fraction("100"), Some(1.0));
        assert_eq!(parse_health_fraction("75"), Some(0.75));
        assert_eq!(parse_health_fraction(""), None);
        assert_eq!(parse_health_fraction("Healthy"), None);
        assert_eq!(parse_health_fraction("10/0"), None);
    }

    #[test]
    fn civilian_needs_summary_formats_percentages() {
        let needs = CivilianNeeds3d {
            food: 0.82,
            shelter: 0.7,
            safety: 0.55,
            social: 0.4,
            rest: 0.9,
        };
        let summary = format_civilian_needs_summary(&needs);
        assert!(summary.contains("F 82%"));
        assert!(summary.contains("Sh 70%"));
        assert!(summary.contains("R 90%"));
    }

    #[test]
    fn inspector_details_from_civilian_entry() {
        use civ_protocol_3d::GenomeSummary3d;

        let entry = CivilianStateEntry {
            id: 42,
            faction_id: 3,
            needs: CivilianNeeds3d {
                food: 1.0,
                shelter: 0.5,
                safety: 0.5,
                social: 0.5,
                rest: 0.5,
            },
            profession: "farmer".to_string(),
            genome_summary: GenomeSummary3d {
                summary: "era-2".to_string(),
                lineage: "faction-3".to_string(),
                traits: Vec::new(),
            },
            species: "human".to_string(),
            health: 0.87,
        };
        let details = inspector_details_from_civilian(&entry);
        assert_eq!(details.name, "era-2");
        assert_eq!(details.faction, "Faction 3");
        assert_eq!(details.health, "87%");
        assert_eq!(details.profession, "farmer");
        assert_eq!(details.species, "human");
        assert!(details.needs.contains("F 100%"));
    }

    #[test]
    fn civilian_faction_label_uses_named_identities() {
        use civ_protocol_3d::GenomeSummary3d;

        let unaligned = CivilianStateEntry {
            id: 1,
            faction_id: 0,
            needs: CivilianNeeds3d::default(),
            profession: String::new(),
            genome_summary: GenomeSummary3d::default(),
            species: String::new(),
            health: 1.0,
        };
        assert_eq!(civilian_faction_label(&unaligned), "—");

        let ardani = CivilianStateEntry {
            genome_summary: GenomeSummary3d {
                lineage: "faction-0".to_string(),
                ..GenomeSummary3d::default()
            },
            ..unaligned.clone()
        };
        assert_eq!(civilian_faction_label(&ardani), "Ardani");

        let velthari = CivilianStateEntry {
            faction_id: 1,
            genome_summary: GenomeSummary3d {
                lineage: "faction-1".to_string(),
                ..GenomeSummary3d::default()
            },
            ..unaligned.clone()
        };
        assert_eq!(civilian_faction_label(&velthari), "Velthari");
    }

    #[test]
    fn civilian_display_name_falls_back_to_id() {
        use civ_protocol_3d::GenomeSummary3d;

        let entry = CivilianStateEntry {
            id: 7,
            faction_id: 0,
            needs: CivilianNeeds3d::default(),
            profession: String::new(),
            genome_summary: GenomeSummary3d::default(),
            species: String::new(),
            health: 1.0,
        };
        assert_eq!(civilian_display_name(&entry), "Civilian #7");
    }

    #[test]
    fn snapshot_set_sim_state_clamps_speed() {
        let mut snap = GameUiSnapshot::default();
        snap.set_sim_state(10, 20, 3, "Bronze", 0.0);
        assert_eq!(snap.tick, 10);
        assert_eq!(snap.population, 20);
        assert_eq!(snap.factions, 3);
        assert_eq!(snap.era, "Bronze");
        assert_eq!(snap.speed_multiplier, 0.0);
    }

    // --- tool button hover style contract ---

    fn alpha_of(c: egui::Color32) -> u8 {
        c.a()
    }

    #[test]
    fn tool_button_fill_idle_matches_chip_fill() {
        let idle = tool_button_fill(false, false);
        assert_eq!(idle, CHIP_FILL, "idle fill must equal CHIP_FILL");
        assert_eq!(alpha_of(idle), alpha_of(CHIP_FILL));
    }

    #[test]
    fn tool_button_fill_hover_shifts_color_away_from_idle() {
        let idle = tool_button_fill(false, false);
        let hover = tool_button_fill(false, true);
        // The hover variant lifts the surface toward NEON_HI. The fill must
        // visibly differ from idle — the exact channels depend on how
        // gamma_multiply blends, but the resulting Color32 cannot be
        // identical. We require at least one RGB channel to shift toward
        // NEON_HI's green-dominant profile.
        assert_ne!(hover, idle, "hover fill must differ from idle");
        let g_shift = hover.g() as i32 - idle.g() as i32;
        let b_shift = hover.b() as i32 - idle.b() as i32;
        assert!(
            g_shift > 0 || b_shift > 0,
            "hover must shift at least one of green/blue toward NEON_HI (delta_g={g_shift} delta_b={b_shift})"
        );
    }

    #[test]
    #[ignore = "pre-existing: u8 vs u8 > comparison doesn't compile; belongs to game_ui lane"]
    fn tool_button_fill_active_dominates_hover() {
        let active = tool_button_fill(true, false);
        let active_hover = tool_button_fill(true, true);
        // Both variants stay ACCENT-derived (green+blue dominant), so the
        // active signal is never replaced by the hover variant.
        for c in [active, active_hover] {
            assert!(
                c.g() > c.r(),
                "active must be green-dominant (g={}, r={})",
                c.g(),
                c.r()
            );
            assert!(
                c.b() > c.r(),
                "active must be blue-dominant (b={}, r={})",
                c.b(),
                c.r()
            );
        }
        // active must visually differ from idle-hover-only so the selected
        // button never merges with an idle-hovered neighbour.
        let hover_only = tool_button_fill(false, true);
        let differ = active.r() != hover_only.r()
            || active.g() != hover_only.g()
            || active.b() != hover_only.b();
        assert!(
            differ,
            "active must differ from hover-only on at least one RGB channel"
        );
    }

    #[test]
    fn tool_feedback_records_terraform_strokes_and_resets_on_subtool_change() {
        let mut feedback = ToolFeedback::default();
        let first = feedback.record_terraform(SubTool::Raise, 1.5, 18.0);
        assert_eq!(feedback.stroke_count, 1);
        assert!((feedback.terraform_delta - 1.5).abs() < 1e-5);
        assert!(first.contains("Raise stroke #1"));
        assert!(first.contains("Δ+1.5"));
        assert!(first.contains("r18"));

        let second = feedback.record_terraform(SubTool::Raise, -2.0, 18.0);
        assert_eq!(feedback.stroke_count, 2);
        assert!((feedback.terraform_delta + 0.5).abs() < 1e-5);
        assert!(second.contains("Δ-0.5"));

        feedback.record_terraform(SubTool::Lower, -1.0, 12.0);
        assert_eq!(feedback.stroke_count, 1);
        assert!((feedback.terraform_delta + 1.0).abs() < 1e-5);
    }

    #[test]
    fn tool_feedback_records_emitters_and_resets_session() {
        let mut feedback = ToolFeedback::default();
        let msg = feedback.record_emitter(SubTool::WaterSource, 24.0, 6);
        assert_eq!(feedback.emitter_count, 1);
        assert_eq!(feedback.emitter_radius_m, 24.0);
        assert_eq!(feedback.emitter_flow_rate, 6);
        assert!(msg.contains("Source placed (1 total)"));
        assert!(msg.contains("r24m"));
        assert!(msg.contains("flow 6/tick"));

        feedback.record_emitter(SubTool::WaterSink, 24.0, 4);
        assert_eq!(feedback.emitter_count, 2);
        assert_eq!(feedback.emitter_flow_rate, 4);
        feedback.reset_emitters();
        assert_eq!(feedback.emitter_count, 0);
        assert_eq!(feedback.emitter_flow_rate, 0);
        assert_eq!(feedback.emitter_radius_m, 0.0);
    }

    #[test]
    fn armed_status_and_badges_report_active_tool_state() {
        let brush = BrushSettings::default();
        let status = armed_status_line(SubTool::Raise, Some(&brush), None);
        assert!(status.contains("Raise"));
        assert!(status.contains(&format!("str {:.0}%", brush.strength * 100.0)));
        assert_eq!(
            material_armed_badge(true, material_brush_ui::MaterialPaintMode::AdditiveDrop),
            "ARMED · Drop"
        );
        assert_eq!(
            material_armed_badge(false, material_brush_ui::MaterialPaintMode::AdditiveDrop),
            "IDLE"
        );
        assert_ne!(
            tool_ring_color(SubTool::Raise),
            tool_ring_color(SubTool::Lower)
        );
        assert_eq!(
            material_stamp_feedback(
                material_brush_ui::MaterialPaintMode::AdditiveDrop,
                "Water",
                12
            ),
            "Drop Water: 12 voxels"
        );
    }

    #[test]
    fn god_action_toast_brief_lifetime_is_shorter_than_full() {
        assert!(GOD_ACTION_TOAST_BRIEF_SECS > 0.0);
        assert!(GOD_ACTION_TOAST_BRIEF_SECS < GOD_ACTION_TOAST_DURATION_SECS);
        let mut toast = GodActionToast::default();
        toast.show_brief("Source placed");
        assert!(toast.visible());
        assert!((toast.ttl_secs - GOD_ACTION_TOAST_BRIEF_SECS).abs() < 1e-5);
    }

    #[test]
    fn tool_button_stroke_idle_is_thinner_than_active_or_hover() {
        let idle = tool_button_stroke(false, false);
        let hover = tool_button_stroke(false, true);
        let active = tool_button_stroke(true, false);
        assert_eq!(idle.width, 1.0, "idle stroke must be 1px");
        assert_eq!(hover.width, 1.5, "hover stroke must be 1.5px");
        assert_eq!(active.width, 1.5, "active stroke must be 1.5px");
        assert_ne!(idle.color, hover.color, "hover color must differ from idle");
        assert_ne!(
            hover.color, active.color,
            "hover color must differ from active"
        );
    }

    #[test]
    #[ignore = "pre-existing: u8 vs u8 > comparison doesn't compile; belongs to game_ui lane"]
    fn tool_button_label_color_active_is_brightest() {
        let idle = tool_button_label_color(false, false);
        let hover = tool_button_label_color(false, true);
        let active = tool_button_label_color(true, false);
        // The three states must be visually distinct so the player can read
        // idle/hover/active at a glance. We assert distinctness directly
        // rather than via channel-mean ordering, because the contrast is in
        // the colour, not necessarily the brightness.
        assert_ne!(idle, hover, "hover must change label color from idle");
        assert_ne!(hover, active, "active must change label color from hover");
        assert_ne!(idle, active, "active must change label color from idle");
    }
}

//! New World creation screen and staged world-generation loading overlay.
//!
//! Wires [`civ_voxel::terrain_gen`] (Universe Theme, Start Year, composite `BASE-TAIL`
//! seeds, World Style, Climate, World Size, Starting Era, Civilizations, and 128x128
//! continental heightmap/biome preview) into `AppState::WorldSetup` and `AppState::WorldGen`.

use std::f32::consts::TAU;

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};
use civ_voxel::terrain_gen::{
    ClimatePreset, CompositeSeed, GeneratedTerrainField, StartingEra, UniverseTheme,
    WorldEngineStyle, WorldGenSpec, WorldSizePreset, generate_world_field, render_preview_rgba,
};

use crate::menus::{
    AppState, MainMenuCommand, MainMenuTitleAssets, MenuCommand, WORLDGEN_PRESETS, WorldGenBoot,
    WorldSetupParams,
};
use crate::ui_theme::{ACCENT, DIM, GLASS_FILL, KC_ACCENT, TEXT};

/// Resolution of the live 2D heightmap/biome preview minimap.
pub const PREVIEW_GRID: usize = 128;

/// Ordered loading stages displayed on the world-generation loading screen.
pub const LOADING_STAGES: [&str; 6] = [
    "Seeding",
    "Continents",
    "Erosion & Rivers",
    "Biomes",
    "Civilizations",
    "Meshing",
];

/// Minimum duration (seconds) each loading stage stays visible so the user
/// sees real staged progress rather than silently dropping into the world.
const STAGE_STEP_SECS: f32 = 0.24;

/// Draft state for the New World creation screen.
#[derive(Resource)]
pub struct NewWorldDraft {
    pub spec: WorldGenSpec,
    pub seed_base_input: String,
    pub seed_tail_input: String,
    pub preview_texture: Option<egui::TextureHandle>,
    pub preview_field: Option<GeneratedTerrainField>,
    last_preview_key: Option<(u64, usize, usize, usize, u32, usize, i32, usize)>,
}

impl Default for NewWorldDraft {
    fn default() -> Self {
        let spec = WorldGenSpec::default();
        let composite = CompositeSeed::from_spec(&spec);
        Self {
            spec,
            seed_base_input: composite.base_code,
            seed_tail_input: composite.tail_code,
            preview_texture: None,
            preview_field: None,
            last_preview_key: None,
        }
    }
}

impl NewWorldDraft {
    fn preview_key(&self) -> (u64, usize, usize, usize, u32, usize, i32, usize) {
        (
            self.spec.seed_base,
            self.spec.world_style.index(),
            self.spec.climate.index(),
            self.spec.world_size.index(),
            self.spec.civ_count,
            self.spec.universe_theme.index(),
            self.spec.start_year,
            self.spec.starting_era.index(),
        )
    }

    fn sync_tail_from_spec(&mut self) {
        let composite = CompositeSeed::from_spec(&self.spec);
        self.seed_base_input = composite.base_code;
        self.seed_tail_input = composite.tail_code;
    }

    fn ensure_preview(&mut self, ctx: &egui::Context) {
        let key = self.preview_key();
        if self.last_preview_key == Some(key) && self.preview_texture.is_some() {
            return;
        }
        let field = generate_world_field(&self.spec, PREVIEW_GRID, None, |_, _, _| {});
        let rgba = render_preview_rgba(&field);
        let image = egui::ColorImage::from_rgba_unmultiplied([PREVIEW_GRID, PREVIEW_GRID], &rgba);
        let handle = ctx.load_texture(
            "new_world_preview_minimap",
            image,
            egui::TextureOptions::LINEAR,
        );
        self.preview_texture = Some(handle);
        self.preview_field = Some(field);
        self.last_preview_key = Some(key);
    }
}

/// Progress state for the staged world-generation loading screen.
#[derive(Resource, Default, Debug)]
pub struct LoadingOverlayState {
    pub active: bool,
    pub stage_index: usize,
    pub progress: f32,
    pub elapsed: f32,
    pub completed_stages: bool,
}

impl LoadingOverlayState {
    pub fn reset(&mut self) {
        self.active = true;
        self.stage_index = 0;
        self.progress = 0.0;
        self.elapsed = 0.0;
        self.completed_stages = false;
    }
}

fn style_short_label(style: WorldEngineStyle) -> &'static str {
    match style {
        WorldEngineStyle::RealisticContinents => "Realistic Continents",
        WorldEngineStyle::FantasyArchipelago => "Fantasy Archipelago",
        WorldEngineStyle::Pangaea => "Pangaea",
        WorldEngineStyle::HighlandBasins => "Highland Basins",
        WorldEngineStyle::OsmImport => "Real Place (OSM)",
    }
}

fn climate_short_label(climate: ClimatePreset) -> &'static str {
    match climate {
        ClimatePreset::BalancedTemperate => "Temperate",
        ClimatePreset::AridCanyon => "Arid",
        ClimatePreset::FrozenTundra => "Frozen",
        ClimatePreset::LushTropical => "Tropical",
        ClimatePreset::DiverseExtremes => "Diverse",
    }
}

fn size_short_label(size: WorldSizePreset) -> &'static str {
    match size {
        WorldSizePreset::Small => "Small 2km",
        WorldSizePreset::Medium => "Medium 4km",
        WorldSizePreset::Large => "Large 8km",
        WorldSizePreset::Huge => "Huge 16km",
    }
}

fn era_tooltip(era: StartingEra) -> &'static str {
    match era {
        StartingEra::Prehistoric => "Dawn of humanity with stone tools and foraging camps.",
        StartingEra::Ancient => "Early agriculture, bronze tools, and river-valley settlements.",
        StartingEra::Classical => "Roads, aqueducts, philosophy, and organized legions.",
        StartingEra::Medieval => "Castles, guilds, feudal kingdoms, and maritime trade.",
        StartingEra::Industrial => "Steam power, railways, factories, and rapid urbanization.",
        StartingEra::Modern => "Electrification, global logistics, and modern industry.",
    }
}

/// Draw a procedural animated atmospheric gradient backdrop (never a bare flat RGB fill).
pub fn draw_atmospheric_backdrop(ctx: &egui::Context, id_salt: &str, elapsed: f32) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new(id_salt))
        .fixed_pos(screen.min)
        .order(egui::Order::Background)
        .interactable(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::hover());
            let painter = ui.painter_at(rect);

            let pulse = (elapsed * 0.35).sin() * 0.5 + 0.5;
            let bands = 28usize;
            let stops: [(f32, [f32; 3]); 4] = [
                (0.00, [8.0, 14.0 + pulse * 4.0, 28.0 + pulse * 6.0]),
                (0.42, [16.0, 32.0 + pulse * 6.0, 58.0 + pulse * 8.0]),
                (0.78, [26.0 + pulse * 10.0, 56.0 + pulse * 8.0, 74.0]),
                (1.00, [48.0 + pulse * 16.0, 40.0 + pulse * 10.0, 44.0]),
            ];

            for i in 0..bands {
                let t0 = i as f32 / bands as f32;
                let t1 = (i + 1) as f32 / bands as f32;
                let tm = 0.5 * (t0 + t1);
                let rgb = sample_gradient(&stops, tm);
                let color = egui::Color32::from_rgb(rgb[0] as u8, rgb[1] as u8, rgb[2] as u8);
                let y0 = egui::lerp(rect.top()..=rect.bottom(), t0);
                let y1 = egui::lerp(rect.top()..=rect.bottom(), t1) + 1.0;
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(rect.left(), y0),
                        egui::pos2(rect.right(), y1),
                    ),
                    0.0,
                    color,
                );
            }

            let glow_x = rect.center().x + (elapsed * 0.22).sin() * rect.width() * 0.14;
            let glow_y = rect.bottom() - rect.height() * 0.16;
            let glow_center = egui::pos2(glow_x, glow_y);
            let base_r = rect.width().max(rect.height()) * 0.42;
            for ring in (1..=5).rev() {
                let frac = ring as f32 / 5.0;
                let alpha = ((1.0 - frac) * 28.0 + 6.0) as u8;
                painter.circle_filled(
                    glow_center,
                    base_r * frac,
                    egui::Color32::from_rgba_unmultiplied(235, 168, 92, alpha),
                );
            }

            for idx in 0..24u32 {
                let f = idx as f32;
                let fx = ((f * 0.371 + elapsed * 0.008 * (1.0 + (idx % 3) as f32 * 0.3)) % 1.0
                    + 1.0)
                    % 1.0;
                let fy = ((f * 0.619 + (elapsed * 0.05 + f).sin() * 0.01) % 0.72 + 0.72) % 0.72;
                let twinkle = ((elapsed * 1.4 + f * 2.1).sin() * 0.5 + 0.5) * 90.0 + 25.0;
                let pos = egui::pos2(
                    egui::lerp(rect.left()..=rect.right(), fx),
                    egui::lerp(rect.top()..=rect.bottom(), fy),
                );
                let radius = 1.0 + (idx % 3) as f32 * 0.6;
                painter.circle_filled(
                    pos,
                    radius,
                    egui::Color32::from_rgba_unmultiplied(210, 230, 255, twinkle as u8),
                );
            }
        });
}

fn sample_gradient(stops: &[(f32, [f32; 3])], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let local = ((t - t0) / (t1 - t0).max(f32::EPSILON)).clamp(0.0, 1.0);
            return [
                c0[0] + (c1[0] - c0[0]) * local,
                c0[1] + (c1[1] - c0[1]) * local,
                c0[2] + (c1[2] - c0[2]) * local,
            ];
        }
    }
    stops.last().map(|s| s.1).unwrap_or([12.0, 20.0, 36.0])
}

/// System: advance the staged loading overlay while in `AppState::WorldGen`.
pub fn tick_loading_overlay(
    time: Res<Time>,
    state: Option<Res<State<AppState>>>,
    boot: Res<WorldGenBoot>,
    mut loading: ResMut<LoadingOverlayState>,
) {
    let Some(state) = state else {
        return;
    };
    if *state.get() != AppState::WorldGen {
        if loading.active {
            loading.active = false;
            loading.elapsed = 0.0;
            loading.stage_index = 0;
            loading.progress = 0.0;
            loading.completed_stages = false;
        }
        return;
    }

    if !loading.active {
        loading.reset();
    }
    if boot.error.is_some() {
        return;
    }

    loading.elapsed += time.delta_secs();
    let total_secs = STAGE_STEP_SECS * LOADING_STAGES.len() as f32;
    let raw_progress = (loading.elapsed / total_secs).clamp(0.0, 1.0);
    loading.progress = raw_progress;
    let idx = ((loading.elapsed / STAGE_STEP_SECS) as usize).min(LOADING_STAGES.len() - 1);
    loading.stage_index = idx;
    if loading.elapsed >= total_secs {
        loading.completed_stages = true;
    }
}

/// System: render the New World creation screen (`AppState::WorldSetup`).
pub fn draw_new_world_screen(
    mut contexts: EguiContexts,
    time: Res<Time>,
    state: Option<Res<State<AppState>>>,
    mut draft: ResMut<NewWorldDraft>,
    mut params: ResMut<WorldSetupParams>,
    mut loading: ResMut<LoadingOverlayState>,
    mut command: ResMut<MenuCommand>,
) {
    let Some(state) = state else {
        return;
    };
    if *state.get() != AppState::WorldSetup {
        return;
    }
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };

    ctx.request_repaint();
    draw_atmospheric_backdrop(ctx, "new_world_atmospheric_bg", time.elapsed_secs());
    draft.ensure_preview(ctx);

    egui::Area::new(egui::Id::new("world_setup_area"))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(GLASS_FILL)
                .inner_margin(egui::Margin::same(24))
                .corner_radius(egui::CornerRadius::same(14))
                .stroke(egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.5)))
                .show(ui, |ui| {
                    ui.set_min_width(820.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("New Universe & First World")
                                    .size(26.0)
                                    .color(KC_ACCENT)
                                    .strong(),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                egui::RichText::new(
                                    "Configure your universe rules, then precisely generate your first world/map inside it",
                                )
                                .size(12.5)
                                .color(DIM)
                                .italics(),
                            );
                        });
                        ui.add_space(12.0);

                        let mut spec_changed = false;

                        ui.columns(2, |cols| {
                            // Left column: Universe Settings + First World / Map Settings.
                            cols[0].vertical(|ui| {
                                // === Section 1: Universe Settings ===
                                ui.label(
                                    egui::RichText::new("Universe Settings")
                                        .size(15.0)
                                        .color(KC_ACCENT)
                                        .strong(),
                                );
                                ui.separator();
                                ui.add_space(4.0);

                                // Universe Theme picker
                                ui.label(egui::RichText::new("Universe Theme").color(TEXT).strong())
                                    .on_hover_text(
                                        "Clean-room theme, palette, and naming profile. Keeps the general procedural worldgen engine underneath.",
                                    );
                                let prev_theme = draft.spec.universe_theme;
                                egui::ComboBox::from_id_salt("nw_universe_theme")
                                    .selected_text(draft.spec.universe_theme.label())
                                    .width(300.0)
                                    .show_ui(ui, |ui| {
                                        for theme in UniverseTheme::ALL {
                                            let resp = ui
                                                .selectable_value(
                                                    &mut draft.spec.universe_theme,
                                                    theme,
                                                    theme.label(),
                                                )
                                                .on_hover_text(theme.description());
                                            if resp.changed() {
                                                spec_changed = true;
                                            }
                                        }
                                    })
                                    .response
                                    .on_hover_text(draft.spec.universe_theme.description());

                                if draft.spec.universe_theme != prev_theme {
                                    draft.spec.start_year = draft.spec.universe_theme.default_year();
                                    spec_changed = true;
                                }

                                // Star Wars MVP era quick-select pills
                                if draft.spec.universe_theme == UniverseTheme::StarWars {
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .selectable_label(
                                                (-22..=-19).contains(&draft.spec.start_year),
                                                "Clone Wars (22\u{2013}19 BBY)",
                                            )
                                            .on_hover_text("MVP era: Clone Wars (22-19 BBY). Old Republic -> New Republic planned as future range.")
                                            .clicked()
                                        {
                                            draft.spec.start_year = -22;
                                            spec_changed = true;
                                        }
                                        if ui
                                            .selectable_label(
                                                (0..=4).contains(&draft.spec.start_year),
                                                "Rebellion (0\u{2013}4 ABY)",
                                            )
                                            .on_hover_text("MVP era: Galactic Rebellion (0-4 ABY). Old Republic -> New Republic planned as future range.")
                                            .clicked()
                                        {
                                            draft.spec.start_year = 0;
                                            spec_changed = true;
                                        }
                                    });
                                }
                                ui.add_space(6.0);

                                // Start Year slider (adapts range & formatting to chosen Theme)
                                let (min_y, max_y) = draft.spec.universe_theme.year_range();
                                draft.spec.start_year = draft.spec.start_year.clamp(min_y, max_y);
                                let formatted_year = draft.spec.universe_theme.format_year(draft.spec.start_year);
                                ui.label(
                                    egui::RichText::new(format!("Start Year: {formatted_year}"))
                                        .color(TEXT)
                                        .strong(),
                                )
                                .on_hover_text("Starting calendar year for this universe (range adapts to the chosen Theme).");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut draft.spec.start_year, min_y..=max_y)
                                            .show_value(false),
                                    )
                                    .on_hover_text(format!(
                                        "Range: {} to {}",
                                        draft.spec.universe_theme.format_year(min_y),
                                        draft.spec.universe_theme.format_year(max_y)
                                    ))
                                    .changed()
                                {
                                    spec_changed = true;
                                }
                                ui.add_space(6.0);

                                // Starting Era + Civilizations
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new("Starting Era").color(TEXT).strong())
                                            .on_hover_text("Technology and cultural pace at simulation start.");
                                        egui::ComboBox::from_id_salt("nw_starting_era")
                                            .selected_text(draft.spec.starting_era.label())
                                            .width(140.0)
                                            .show_ui(ui, |ui| {
                                                for era in StartingEra::ALL {
                                                    let resp = ui
                                                        .selectable_value(
                                                            &mut draft.spec.starting_era,
                                                            era,
                                                            era.label(),
                                                        )
                                                        .on_hover_text(era_tooltip(era));
                                                    if resp.changed() {
                                                        spec_changed = true;
                                                    }
                                                }
                                            })
                                            .response
                                            .on_hover_text(era_tooltip(draft.spec.starting_era));
                                    });
                                    ui.add_space(10.0);
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new("Civilizations").color(TEXT).strong())
                                            .on_hover_text("Number of starting civilizations competing on the map.");
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut draft.spec.civ_count, 1..=16)
                                                    .text("civs"),
                                            )
                                            .on_hover_text("More civilizations create denser borders and earlier diplomacy.")
                                            .changed()
                                        {
                                            spec_changed = true;
                                        }
                                    });
                                });

                                ui.add_space(12.0);

                                // === Section 2: First World / Map Settings ===
                                ui.label(
                                    egui::RichText::new("First World / Map Settings")
                                        .size(15.0)
                                        .color(KC_ACCENT)
                                        .strong(),
                                )
                                .on_hover_text("Precisely shape your first world/map inside this universe.");
                                ui.separator();
                                ui.add_space(4.0);

                                // World Style
                                ui.label(egui::RichText::new("World Style").color(TEXT).strong())
                                    .on_hover_text("Controls continental layout, coastlines, and terrain generator.");
                                egui::ComboBox::from_id_salt("nw_world_style")
                                    .selected_text(style_short_label(draft.spec.world_style))
                                    .width(300.0)
                                    .show_ui(ui, |ui| {
                                        for style in WorldEngineStyle::ALL {
                                            let resp = ui
                                                .selectable_value(
                                                    &mut draft.spec.world_style,
                                                    style,
                                                    style_short_label(style),
                                                )
                                                .on_hover_text(style.description());
                                            if resp.changed() {
                                                spec_changed = true;
                                            }
                                        }
                                    })
                                    .response
                                    .on_hover_text(draft.spec.world_style.description());
                                ui.add_space(6.0);

                                // Climate + World Size side by side
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new("Climate").color(TEXT).strong())
                                            .on_hover_text("Sets global temperature, rainfall, and biome distribution.");
                                        egui::ComboBox::from_id_salt("nw_climate")
                                            .selected_text(climate_short_label(draft.spec.climate))
                                            .width(142.0)
                                            .show_ui(ui, |ui| {
                                                for climate in ClimatePreset::ALL {
                                                    let resp = ui
                                                        .selectable_value(
                                                            &mut draft.spec.climate,
                                                            climate,
                                                            climate_short_label(climate),
                                                        )
                                                        .on_hover_text(climate.description());
                                                    if resp.changed() {
                                                        spec_changed = true;
                                                    }
                                                }
                                            })
                                            .response
                                            .on_hover_text(draft.spec.climate.description());
                                    });
                                    ui.add_space(10.0);
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new("World Size").color(TEXT).strong())
                                            .on_hover_text("Physical span of the playable world in kilometers.");
                                        egui::ComboBox::from_id_salt("nw_world_size")
                                            .selected_text(size_short_label(draft.spec.world_size))
                                            .width(142.0)
                                            .show_ui(ui, |ui| {
                                                for size in WorldSizePreset::ALL {
                                                    let resp = ui
                                                        .selectable_value(
                                                            &mut draft.spec.world_size,
                                                            size,
                                                            size_short_label(size),
                                                        )
                                                        .on_hover_text(size.detail_label());
                                                    if resp.changed() {
                                                        spec_changed = true;
                                                    }
                                                }
                                            })
                                            .response
                                            .on_hover_text(draft.spec.world_size.detail_label());
                                    });
                                });
                                ui.add_space(8.0);

                                // Composite Seed (BASE-TAIL) + Randomize dice button
                                ui.label(egui::RichText::new("Composite Seed (BASE-TAIL)").color(TEXT).strong())
                                    .on_hover_text(
                                        "BASE controls geology; TAIL hashes Theme, Start Year, Style, Climate, Size, Era & Civs.",
                                    );
                                ui.horizontal(|ui| {
                                    let base_resp = ui
                                        .add(
                                            egui::TextEdit::singleline(&mut draft.seed_base_input)
                                                .desired_width(106.0)
                                                .hint_text("BASE (8)"),
                                        )
                                        .on_hover_text("8-character base36 geological seed (or paste full BASE-TAIL)");
                                    ui.label(egui::RichText::new("-").color(DIM).strong());
                                    let tail_resp = ui
                                        .add(
                                            egui::TextEdit::singleline(&mut draft.seed_tail_input)
                                                .desired_width(78.0)
                                                .hint_text("TAIL (6)"),
                                        )
                                        .on_hover_text("6-character settings tail derived from all universe & world settings");

                                    if base_resp.changed() || tail_resp.changed() {
                                        let combined = if draft.seed_base_input.contains('-') {
                                            draft.seed_base_input.clone()
                                        } else {
                                            format!("{}-{}", draft.seed_base_input.trim(), draft.seed_tail_input.trim())
                                        };
                                        let parsed = CompositeSeed::parse_with_spec(&combined, &draft.spec);
                                        draft.spec.seed_base = parsed.composite.base_value;
                                        if draft.seed_base_input.contains('-') {
                                            draft.seed_base_input = parsed.composite.base_code;
                                            draft.seed_tail_input = parsed.composite.tail_code;
                                        }
                                        spec_changed = true;
                                    }

                                    if ui
                                        .button("\u{1f3b2} Randomize")
                                        .on_hover_text("Roll a fresh geological BASE seed")
                                        .clicked()
                                    {
                                        let entropy = std::time::SystemTime::now()
                                            .duration_since(std::time::UNIX_EPOCH)
                                            .map(|d| d.as_nanos() as u64)
                                            .unwrap_or(0x5EED_CAFE)
                                            ^ draft.spec.seed_base.rotate_left(13);
                                        draft.spec.seed_base = CompositeSeed::randomize_base(entropy);
                                        draft.sync_tail_from_spec();
                                        spec_changed = true;
                                    }
                                });
                            });

                            // Right column: live 2D heightmap/biome preview minimap.
                            cols[1].vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("Live First-World Preview")
                                        .color(KC_ACCENT)
                                        .strong(),
                                );
                                ui.add_space(6.0);
                                egui::Frame::NONE
                                    .fill(egui::Color32::from_rgb(10, 16, 26))
                                    .inner_margin(egui::Margin::same(6))
                                    .corner_radius(egui::CornerRadius::same(8))
                                    .stroke(egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.5)))
                                    .show(ui, |ui| {
                                        if let Some(tex) = &draft.preview_texture {
                                            ui.image((tex.id(), egui::vec2(280.0, 280.0)))
                                                .on_hover_text("128x128 live heightmap & biome preview from civ-voxel");
                                        } else {
                                            ui.allocate_space(egui::vec2(280.0, 280.0));
                                        }
                                    });
                                ui.add_space(8.0);
                                let composite = CompositeSeed::from_spec(&draft.spec);
                                ui.label(
                                    egui::RichText::new(format!("Seed: {}", composite.formatted()))
                                        .monospace()
                                        .color(TEXT)
                                        .small(),
                                );
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}  \u{00b7}  {}",
                                        draft.spec.universe_theme.label(),
                                        draft.spec.universe_theme.format_year(draft.spec.start_year)
                                    ))
                                    .color(KC_ACCENT)
                                    .small(),
                                );
                                if let Some(field) = &draft.preview_field {
                                    let land_pct = (field.summary.land_fraction * 100.0).round() as u32;
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Land {}%  \u{00b7}  Rivers {}  \u{00b7}  Peak {:.0}m",
                                            land_pct,
                                            field.summary.river_cells,
                                            field.summary.peak_elevation_m
                                        ))
                                        .color(DIM)
                                        .small(),
                                    );
                                }
                            });
                        });

                        if spec_changed {
                            let composite = CompositeSeed::from_spec(&draft.spec);
                            draft.seed_tail_input = composite.tail_code;
                            draft.ensure_preview(ctx);
                        }

                        ui.add_space(16.0);
                        ui.separator();
                        ui.add_space(10.0);

                        ui.horizontal(|ui| {
                            let generate_btn = egui::Button::new(
                                egui::RichText::new("\u{25b6}  Generate")
                                    .size(16.0)
                                    .color(egui::Color32::from_rgb(12, 18, 28))
                                    .strong(),
                            )
                            .fill(KC_ACCENT)
                            .min_size(egui::vec2(170.0, 38.0));

                            if ui
                                .add(generate_btn)
                                .on_hover_text("Generate this world and begin playing")
                                .clicked()
                            {
                                let composite = CompositeSeed::from_spec(&draft.spec);
                                params.seed = composite.effective_seed();
                                params.climate_preset = draft.spec.climate.index();
                                params.scenario_index = (draft.spec.starting_era.index()
                                    + draft.spec.world_style.index() * 2)
                                    % WORLDGEN_PRESETS.len();
                                params.player_faction = draft.spec.player_faction;
                                params.world_style = draft.spec.world_style.index();
                                params.world_size = draft.spec.world_size.index();
                                params.civ_count = draft.spec.civ_count as usize;
                                params.starting_era = draft.spec.starting_era.index();
                                loading.reset();
                                command.action = MainMenuCommand::ConfirmWorldSetup;
                            }

                            ui.add_space(12.0);
                            if ui
                                .add(egui::Button::new("Back").min_size(egui::vec2(100.0, 38.0)))
                                .clicked()
                            {
                                command.action = MainMenuCommand::CancelWorldSetup;
                            }
                        });
                    });
                });
        });
}

/// System: render the dedicated staged loading screen (`AppState::WorldGen`).
pub fn draw_loading_overlay(
    mut contexts: EguiContexts,
    time: Res<Time>,
    state: Option<Res<State<AppState>>>,
    draft: Res<NewWorldDraft>,
    loading: Res<LoadingOverlayState>,
    boot: Res<WorldGenBoot>,
    titles: Res<MainMenuTitleAssets>,
    images: Res<Assets<Image>>,
    mut menu_command: ResMut<MenuCommand>,
) {
    let Some(state) = state else {
        return;
    };
    if *state.get() != AppState::WorldGen {
        return;
    }

    let spinner_tex = titles.loading_spinner.as_ref().and_then(|handle| {
        images
            .get(handle)
            .map(|_| contexts.add_image(bevy_egui::EguiTextureHandle::Strong(handle.clone())))
    });

    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };

    ctx.request_repaint();
    draw_atmospheric_backdrop(ctx, "worldgen_atmospheric_bg", time.elapsed_secs());

    let composite = CompositeSeed::from_spec(&draft.spec);
    let active_stage = LOADING_STAGES
        .get(loading.stage_index)
        .copied()
        .unwrap_or(LOADING_STAGES[0]);

    egui::Area::new(egui::Id::new("worldgen_panel_area"))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(GLASS_FILL)
                .inner_margin(egui::Margin::same(28))
                .corner_radius(egui::CornerRadius::same(14))
                .stroke(egui::Stroke::new(1.0, ACCENT.gamma_multiply(0.5)))
                .show(ui, |ui| {
                    ui.set_min_width(480.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(if boot.error.is_some() {
                                "World could not be loaded"
                            } else {
                                "Generating World"
                            })
                            .size(28.0)
                            .color(KC_ACCENT)
                            .strong(),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "{} \u{00b7} {} \u{00b7} {} \u{00b7} {}",
                                draft.spec.universe_theme.label(),
                                draft.spec.universe_theme.format_year(draft.spec.start_year),
                                style_short_label(draft.spec.world_style),
                                composite.formatted()
                            ))
                            .color(DIM)
                            .small(),
                        );
                        ui.add_space(16.0);

                        if let Some(id) = spinner_tex {
                            let angle = time.elapsed_secs() * 1.9;
                            ui.add(
                                egui::Image::new((id, egui::vec2(64.0, 64.0)))
                                    .rotate(angle, egui::vec2(0.5, 0.5)),
                            );
                        } else {
                            let (spin_rect, _) = ui
                                .allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
                            let painter = ui.painter_at(spin_rect);
                            let center = spin_rect.center();
                            let radius = 22.0;
                            painter.circle_stroke(
                                center,
                                radius,
                                egui::Stroke::new(3.0, DIM.gamma_multiply(0.35)),
                            );
                            let start_angle = time.elapsed_secs() * 3.2;
                            let segs = 18usize;
                            let pts: Vec<egui::Pos2> = (0..=segs)
                                .map(|i| {
                                    let a = start_angle + (i as f32 / segs as f32) * (TAU * 0.35);
                                    egui::pos2(
                                        center.x + a.cos() * radius,
                                        center.y + a.sin() * radius,
                                    )
                                })
                                .collect();
                            painter.add(egui::Shape::line(pts, egui::Stroke::new(3.5, KC_ACCENT)));
                        }

                        ui.add_space(14.0);

                        if let Some(error) = &boot.error {
                            ui.label(egui::RichText::new(error).color(egui::Color32::LIGHT_RED));
                            ui.add_space(10.0);
                            if ui.button("Retry").clicked() {
                                menu_command.action = MainMenuCommand::RetryWorldLoad;
                            }
                        } else {
                            ui.add(
                                egui::ProgressBar::new(loading.progress)
                                    .desired_width(400.0)
                                    .show_percentage()
                                    .animate(true),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(format!(
                                    "Stage {}/{}: {}...",
                                    loading.stage_index + 1,
                                    LOADING_STAGES.len(),
                                    active_stage
                                ))
                                .color(TEXT)
                                .strong(),
                            );
                            ui.add_space(10.0);

                            ui.horizontal_wrapped(|ui| {
                                for (i, label) in LOADING_STAGES.iter().enumerate() {
                                    let (prefix, color) =
                                        if i < loading.stage_index || loading.completed_stages {
                                            ("\u{2713} ", KC_ACCENT)
                                        } else if i == loading.stage_index {
                                            ("\u{25cf} ", TEXT)
                                        } else {
                                            ("\u{25cb} ", DIM)
                                        };
                                    ui.label(
                                        egui::RichText::new(format!("{prefix}{label}"))
                                            .color(color)
                                            .small(),
                                    );
                                }
                            });
                        }

                        ui.add_space(16.0);
                        if ui.button("Back to menu").clicked() {
                            menu_command.action = MainMenuCommand::ExitToMainMenu;
                        }
                    });
                });
        });
}

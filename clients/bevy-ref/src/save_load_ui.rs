#![cfg(all(feature = "bevy", feature = "egui"))]

//! Save-slot browser panel for FR-CIV-SAVE-001 and FR-CIV-SAVE-002.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass};
use civ_engine::{
    delete_slot, list_slots, load_from_slot, save_bundle::SaveBundleError, save_to_slot,
    CivSaveBundle, SaveSlotEntry,
};

use crate::sim_bridge::SimState;
use crate::ui_theme::{liquid_glass_frame, GLASS_FILL, KC_ACCENT, RADIUS_PANEL};
use crate::{
    live_attach::LiveAttachBridge,
    live_stream::ServerBridge,
    menus::{AppState, GameUiMode, WorldGenBoot},
    outcome_overlay::{begin_player_session, OutcomeOverlayState, OutcomeSessionGate},
};

/// Panel visibility, cached slot rows, and transient save/load status.
#[derive(Resource, Debug)]
pub struct SaveLoadPanel {
    /// Whether the slot browser is currently visible.
    pub visible: bool,
    /// Name entered in the Save As field.
    pub draft_name: String,
    /// Last known slot rows.
    pub slots: Vec<SaveSlotEntry>,
    /// Last user-visible status line.
    pub last_status: String,
    refresh_requested: bool,
}

impl Default for SaveLoadPanel {
    fn default() -> Self {
        Self {
            visible: false,
            draft_name: "slot-1".to_string(),
            slots: Vec::new(),
            last_status: String::new(),
            refresh_requested: true,
        }
    }
}

/// One-frame flag so `toggle_pause` does not also resume the simulation on the
/// same Escape that closes the Save/Load browser.
#[derive(Resource, Default)]
pub(crate) struct SaveLoadEscapeBlock(pub bool);

/// Registers the save/load slot browser.
pub struct SaveLoadUiPlugin;

impl Plugin for SaveLoadUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SaveLoadPanel>()
            .init_resource::<SaveLoadEscapeBlock>()
            .add_systems(Update, clear_save_load_escape_block.before(crate::menus::toggle_pause))
            .add_systems(
                EguiPrimaryContextPass,
                (refresh_slots_when_needed, render_save_slot_browser).chain(),
            );
    }
}

fn clear_save_load_escape_block(mut block: ResMut<SaveLoadEscapeBlock>) {
    block.0 = false;
}

/// Default saves folder relative to the process run directory.
#[must_use]
pub fn default_saves_dir() -> PathBuf {
    PathBuf::from("saves")
}

/// Slot rows prepared for UI display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveSlotRow {
    /// Slot name without extension.
    pub name: String,
    /// Engine tick read from save metadata, if any.
    pub tick: Option<u64>,
}

/// Build sorted browser rows from a save-slot directory.
pub fn build_slot_rows(saves_dir: &Path) -> Result<Vec<SaveSlotRow>, SaveBundleError> {
    let mut rows: Vec<_> = list_slots(saves_dir)?
        .into_iter()
        .map(|entry| SaveSlotRow {
            name: entry.name,
            tick: (entry.tick > 0).then_some(entry.tick),
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

fn refresh_slots_when_needed(mut panel: ResMut<SaveLoadPanel>) {
    if !panel.visible && !panel.refresh_requested {
        return;
    }
    if !panel.refresh_requested {
        return;
    }
    let saves_dir = default_saves_dir();
    match std::fs::create_dir_all(&saves_dir).and_then(|_| {
        list_slots(&saves_dir)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err.to_string()))
    }) {
        Ok(slots) => {
            panel.slots = slots;
            panel.refresh_requested = false;
        }
        Err(err) => {
            panel.last_status = format!("Could not read saves: {err}");
            panel.refresh_requested = false;
        }
    }
}

enum SaveSlotAction {
    SaveAs(String),
    Load(String),
    Fork(String),
    Delete(String),
    Refresh,
}

/// Compute a fresh `<name>-fork` (or `<name>-fork-2`, ...) slot name not yet
/// present in `existing`.
#[must_use]
pub fn next_fork_name(source_name: &str, existing: &[SaveSlotEntry]) -> String {
    let base = format!("{source_name}-fork");
    if !existing.iter().any(|s| s.name == base) {
        return base;
    }
    let mut idx = 2u32;
    loop {
        let candidate = format!("{source_name}-fork-{idx}");
        if !existing.iter().any(|s| s.name == candidate) {
            return candidate;
        }
        idx += 1;
    }
}

/// Duplicate an existing save slot into a fresh `<name>-fork` slot on disk.
pub fn fork_save_slot(saves_dir: &Path, source_name: &str) -> Result<String, SaveBundleError> {
    let existing = list_slots(saves_dir)?;
    let fork_name = next_fork_name(source_name, &existing);
    let dir_path = saves_dir.join(format!("{source_name}.civsave"));
    let loaded = if CivSaveBundle::is_save_dir(&dir_path) {
        CivSaveBundle::load_dir(&dir_path)?
    } else {
        load_from_slot(saves_dir, source_name)?
    };
    save_to_slot(saves_dir, &fork_name, &loaded)?;
    Ok(fork_name)
}

fn render_save_slot_browser(
    mut contexts: EguiContexts,
    mut panel: ResMut<SaveLoadPanel>,
    sim: Option<ResMut<SimState>>,
    bridge: Option<Res<LiveAttachBridge>>,
    server_bridge: Option<Res<ServerBridge>>,
    gate: Option<ResMut<OutcomeSessionGate>>,
    overlay: Option<ResMut<OutcomeOverlayState>>,
    boot: Option<ResMut<WorldGenBoot>>,
    game_mode: Option<ResMut<GameUiMode>>,
    next_state: Option<ResMut<NextState<AppState>>>,
    mut escape_block: ResMut<SaveLoadEscapeBlock>,
) {
    if !panel.visible {
        return;
    }
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };

    let mut open = panel.visible;
    let mut action = None;
    let has_local_sim = sim.is_some();

    crate::ui_theme::ensure_theme_applied(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        panel.visible = false;
        escape_block.0 = true;
        return;
    }
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("save_load_docked_backdrop"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            crate::ui_theme::scrim(ui.painter(), rect, 185);
        });

    let shell_w = (screen.width() * 0.62).clamp(320.0, 780.0).min(screen.width());
    let shell_h = (screen.height() * 0.72).clamp(240.0, 620.0).min(screen.height());

    egui::Area::new(egui::Id::new("save_load_docked_shell"))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            liquid_glass_frame(egui::Margin::same(20), RADIUS_PANEL)
                .fill(GLASS_FILL)
                .show(ui, |ui| {
                    ui.set_min_size(egui::vec2(shell_w, shell_h));
                    ui.set_max_size(egui::vec2(shell_w, shell_h));
                    ui.horizontal(|ui| {
                        crate::ui_theme::section_header(
                            ui,
                            "SAVE / LOAD",
                            Some("Local save slots in saves/"),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::ui_theme::pill_button(
                                ui,
                                "Back",
                                crate::ui_theme::PillVariant::Secondary,
                                egui::vec2(84.0, 32.0),
                            )
                            .on_hover_text("Close save/load panel (Esc)")
                            .clicked()
                            {
                                open = false;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    crate::ui_theme::hairline(ui);
                    ui.add_space(8.0);
                    save_slot_browser_ui(ui, &mut panel, has_local_sim, &mut action);
                });
        });

    panel.visible = open;

    if let Some(action) = action {
        apply_save_slot_action(
            action,
            &mut panel,
            sim,
            bridge.as_deref(),
            server_bridge.as_deref(),
            gate,
            overlay,
            boot,
            game_mode,
            next_state,
        );
    }
}

fn save_slot_browser_ui(
    ui: &mut egui::Ui,
    panel: &mut SaveLoadPanel,
    has_local_sim: bool,
    action: &mut Option<SaveSlotAction>,
) {
    ui.label(egui::RichText::new("Local saves").color(KC_ACCENT).strong());
    ui.label(egui::RichText::new("saves/").monospace().small());
    ui.add_space(8.0);

    egui::ScrollArea::vertical()
        .max_height(260.0)
        .show(ui, |ui| {
            if panel.slots.is_empty() {
                ui.label(egui::RichText::new("No save slots yet.").italics());
            }
            for slot in &panel.slots {
                save_slot_row(ui, slot, has_local_sim, action);
            }
        });

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.add(
            egui::TextEdit::singleline(&mut panel.draft_name)
                .desired_width(220.0)
                .hint_text("slot name"),
        );
        if ui
            .add_enabled(has_local_sim, egui::Button::new("Save As"))
            .clicked()
        {
            *action = Some(SaveSlotAction::SaveAs(panel.draft_name.clone()));
        }
        if ui.button("Refresh").clicked() {
            *action = Some(SaveSlotAction::Refresh);
        }
    });

    if !has_local_sim {
        ui.label(
            egui::RichText::new("Local simulation state is not available in this mode.").small(),
        );
    }
    if !panel.last_status.is_empty() {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(&panel.last_status).small());
    }
}

fn save_slot_row(
    ui: &mut egui::Ui,
    slot: &SaveSlotEntry,
    has_local_sim: bool,
    action: &mut Option<SaveSlotAction>,
) {
    liquid_glass_frame(egui::Margin::symmetric(10, 8), 8)
        .fill(GLASS_FILL.gamma_multiply(1.08))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(&slot.name).strong());
                    let tick = if slot.tick > 0 {
                        format!("tick {}", slot.tick)
                    } else {
                        "tick unavailable".to_string()
                    };
                    ui.label(egui::RichText::new(tick).monospace().small());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if crate::ui_theme::pill_button(
                        ui,
                        "Delete",
                        crate::ui_theme::PillVariant::Danger,
                        egui::vec2(72.0, 28.0),
                    )
                    .clicked()
                    {
                        *action = Some(SaveSlotAction::Delete(slot.name.clone()));
                    }
                    ui.add_space(4.0);
                    if crate::ui_theme::pill_button(
                        ui,
                        "Fork",
                        crate::ui_theme::PillVariant::Secondary,
                        egui::vec2(64.0, 28.0),
                    )
                    .clicked()
                    {
                        *action = Some(SaveSlotAction::Fork(slot.name.clone()));
                    }
                    ui.add_space(4.0);
                    ui.add_enabled_ui(has_local_sim, |ui| {
                        if crate::ui_theme::pill_button(
                            ui,
                            "Load",
                            crate::ui_theme::PillVariant::Primary,
                            egui::vec2(72.0, 28.0),
                        )
                        .clicked()
                        {
                            *action = Some(SaveSlotAction::Load(slot.name.clone()));
                        }
                    });
                });
            });
        });
    ui.add_space(6.0);
}

fn apply_save_slot_action(
    action: SaveSlotAction,
    panel: &mut SaveLoadPanel,
    sim: Option<ResMut<SimState>>,
    bridge: Option<&LiveAttachBridge>,
    server_bridge: Option<&ServerBridge>,
    gate: Option<ResMut<OutcomeSessionGate>>,
    overlay: Option<ResMut<OutcomeOverlayState>>,
    #[allow(unused_mut)] mut boot: Option<ResMut<WorldGenBoot>>,
    #[allow(unused_mut)] mut game_mode: Option<ResMut<GameUiMode>>,
    #[allow(unused_mut)] mut next_state: Option<ResMut<NextState<AppState>>>,
) {
    let saves_dir = default_saves_dir();
    if let Err(err) = std::fs::create_dir_all(&saves_dir) {
        panel.last_status = format!("Could not create saves/: {err}");
        return;
    }

    match action {
        SaveSlotAction::SaveAs(name) => {
            if let Some(bridge) = server_bridge {
                bridge.send_rpc(
                    "save.slot",
                    serde_json::json!({ "name": name, "action": "save" }),
                );
            }
            let Some(sim) = sim else {
                panel.last_status = "No local simulation to save.".to_string();
                return;
            };
            match save_to_slot(&saves_dir, &name, &sim.0) {
                Ok(()) => {
                    panel.last_status = format!("Saved {name}");
                    panel.refresh_requested = true;
                }
                Err(err) => panel.last_status = format!("Save failed: {err}"),
            }
        }
        SaveSlotAction::Load(name) => {
            if let Some(bridge) = server_bridge {
                bridge.send_rpc(
                    "save.slot",
                    serde_json::json!({ "name": name, "action": "load" }),
                );
            }
            let Some(mut sim) = sim else {
                panel.last_status = "No local simulation to load into.".to_string();
                return;
            };
            match load_from_slot(&saves_dir, &name) {
                Ok(loaded) => {
                    sim.0 = loaded;
                    panel.last_status = format!("Loaded {name}");
                    panel.visible = false;
                    panel.refresh_requested = true;
                    if let (Some(mut gate), Some(mut overlay)) = (gate, overlay) {
                        begin_player_session(
                            bridge.map(|bridge| &bridge.client),
                            &mut gate,
                            &mut overlay,
                        );
                    }
                    if let Some(mut boot) = boot {
                        boot.elapsed = 0.0;
                        boot.scene_clear_pending = false;
                    }
                    if let Some(mut mode) = game_mode {
                        *mode = GameUiMode::Playing;
                    }
                    if let Some(mut next_state) = next_state {
                        next_state.set(AppState::Playing);
                    }
                }
                Err(err) => panel.last_status = format!("Load failed: {err}"),
            }
        }
        SaveSlotAction::Fork(name) => match fork_save_slot(&saves_dir, &name) {
            Ok(fork_name) => {
                panel.last_status = format!("Forked {name} -> {fork_name}");
                panel.refresh_requested = true;
            }
            Err(err) => panel.last_status = format!("Fork failed: {err}"),
        },
        SaveSlotAction::Delete(name) => match delete_slot(&saves_dir, &name) {
            Ok(true) => {
                panel.last_status = format!("Deleted {name}");
                panel.refresh_requested = true;
            }
            Ok(false) => panel.last_status = format!("Slot not found: {name}"),
            Err(err) => panel.last_status = format!("Delete failed: {err}"),
        },
        SaveSlotAction::Refresh => {
            if let Some(bridge) = server_bridge {
                bridge.send_rpc("save.list", serde_json::json!({}));
            }
            panel.refresh_requested = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_slot_rows_sorts_fake_slots_by_name() {
        let dir = std::env::temp_dir().join(format!("civis-save-ui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp saves dir");
        std::fs::write(dir.join("zeta.civsave.zst"), b"not a real save").expect("zeta");
        std::fs::write(dir.join("alpha.civsave.zst"), b"not a real save").expect("alpha");

        let rows = build_slot_rows(&dir).expect("rows");
        let names: Vec<_> = rows.into_iter().map(|row| row.name).collect();

        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names, vec!["alpha".to_string(), "zeta".to_string()]);
    }
}

#![cfg(all(feature = "bevy", feature = "egui", not(feature = "voxel")))]

//! Machine-grade headless Bevy `App` E2E coverage for the Tier 3 tool chain.
//!
//! Every scenario drives the real update systems with synthetic `ButtonInput`
//! and `CursorMarker` resources via `ScheduleRunnerPlugin::run_once()`. No
//! window, OS cursor, focus or egui context is touched, so the suite is
//! deterministic and runs on CI headless runners.

#[cfg(test)]
mod tests {
    use bevy::app::{App, ScheduleRunnerPlugin};
    use bevy::ecs::message::Messages;
    use bevy::input::InputSystems;
    use bevy::input::mouse::{MouseMotion, MouseWheel};
    use bevy::prelude::*;
    use std::time::Duration;

    use crate::camera::{camera_input, CameraRig};
    use crate::direct_control::{
        camera_pan_suppressed, DirectControlPin, DirectControlPlugin,
    };
    use crate::game_ui::SelectedEntity;
    use crate::hydrology_overlay::{
        spawn_hydrology_emitter_on_click, tick_hydrology_emitters, HydrologyEmitter,
        HydrologyOverlayState, HydrologyWaterSurface, WATER_DISK_RADIUS_M,
    };
    use crate::settings_ui::GameSettings;
    use crate::spawn_tools::{ActiveTool, CursorMarker, PointerOverUi, SpawnTool};
    use crate::terraform_brush::{
        emit_terraform_edits, apply_terraform_edits_to_surface_mesh, BrushFalloff, BrushOp,
        BrushSettings, BrushShape, BrushStroke, TerraformEditRequest,
    };
    use crate::terrain::{self, SandboxTerrain, SandboxTerrainKind};
    use crate::tool_categories::{ActiveSubTool, SubTool};
    use civ_voxel::hydrology::EmitterKind;

    const CENTER: Vec3 = Vec3::ZERO;

    fn headless_app() -> App {
        let mut app = App::new();
        app.add_plugins(ScheduleRunnerPlugin::run_once())
            .insert_resource(Time::<()>::default())
            .insert_resource(PendingInput::default())
            .insert_resource(ButtonInput::<KeyCode>::default())
            .insert_resource(ButtonInput::<MouseButton>::default())
            .insert_resource(ActiveTool::default())
            .insert_resource(ActiveSubTool::default())
            .insert_resource(CursorMarker::default())
            .insert_resource(PointerOverUi::default())
            .insert_resource(Messages::<MouseMotion>::default())
            .insert_resource(Messages::<MouseWheel>::default())
            .init_resource::<GameSettings>()
            .init_resource::<CameraRig>()
            .init_resource::<SelectedEntity>()
            .init_resource::<DirectControlPin>();
        // Production systems read ButtonInput in PreUpdate/Update after Bevy's
        // input clearing. Register synthetic-input application at the same point.
        app.add_systems(
            PreUpdate,
            apply_pending_input.after(InputSystems),
        );
        app
    }

    #[derive(Resource, Default)]
    struct PendingInput {
        mouse_button: Option<MouseButton>,
        keys: Vec<KeyCode>,
    }

    fn apply_pending_input(
        pending: Res<PendingInput>,
        mut mouse: ResMut<ButtonInput<MouseButton>>,
        mut keys: ResMut<ButtonInput<KeyCode>>,
    ) {
        mouse.reset_all();
        if let Some(button) = pending.mouse_button {
            mouse.press(button);
        }
        keys.reset_all();
        for &key in &pending.keys {
            keys.press(key);
        }
    }

    fn press_mouse(app: &mut App, button: MouseButton) {
        app.world_mut().resource_mut::<PendingInput>().mouse_button = Some(button);
    }

    fn press_keys(app: &mut App, keys: &[KeyCode]) {
        app.world_mut().resource_mut::<PendingInput>().keys = keys.to_vec();
    }

    fn advance(app: &mut App, dt: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        app.update();
    }

    fn reset_field() {
        terrain::reset_active_field();
    }

    fn terraform_app(brush: BrushSettings) -> App {
        reset_field();
        let mut app = headless_app();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .insert_resource(brush)
            .init_resource::<BrushStroke>()
            .insert_resource(Messages::<TerraformEditRequest>::default())
            .add_systems(
                Update,
                (
                    emit_terraform_edits,
                    apply_terraform_edits_to_surface_mesh.after(emit_terraform_edits),
                ),
            );
        let mesh = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(terrain::snapshot_active_field().surface_mesh());
        app.world_mut().spawn((
            SandboxTerrain(SandboxTerrainKind::Surface),
            Mesh3d(mesh),
        ));
        app.world_mut()
            .resource_mut::<CursorMarker>()
            .position = Some(CENTER);
        app
    }

    fn brush_with_op(op: BrushOp) -> BrushSettings {
        BrushSettings {
            op,
            radius: 20.0,
            strength: 8.0,
            falloff: BrushFalloff::Hard,
            shape: BrushShape::Circle,
            continuous: false,
            biome_id: 7,
            ..BrushSettings::default()
        }
    }

    #[test]
    fn e2e_terraform_raise_and_lower_mutate_active_field() {
        let mut app = terraform_app(brush_with_op(BrushOp::Raise));
        app.world_mut()
            .resource_mut::<ActiveTool>()
            .tool = SpawnTool::Terraform;
        app.world_mut()
            .resource_mut::<ActiveSubTool>()
            .current = SubTool::Raise;

        let before = terrain::snapshot_active_field();
        let (cx, cz) = before.world_to_cell(CENTER.x, CENTER.z).unwrap();
        let initial = before.height_at(cx, cz);

        press_mouse(&mut app, MouseButton::Left);
        advance(&mut app, 0.016);

        let raised = terrain::snapshot_active_field().height_at(cx, cz);
        assert!(raised > initial + 0.5, "Raise must lift the active field: {initial} -> {raised}");

        app.world_mut()
            .resource_mut::<BrushSettings>()
            .op = BrushOp::Lower;
        app.world_mut()
            .resource_mut::<ActiveSubTool>()
            .current = SubTool::Lower;
        press_mouse(&mut app, MouseButton::Left);
        advance(&mut app, 0.016);

        let lowered = terrain::snapshot_active_field().height_at(cx, cz);
        assert!(lowered < raised - 0.5, "Lower must carve the active field: {raised} -> {lowered}");
        reset_field();
    }

    #[test]
    fn e2e_terraform_paint_biome_mutates_active_field() {
        let mut app = terraform_app(brush_with_op(BrushOp::DropBiome));
        app.world_mut()
            .resource_mut::<ActiveTool>()
            .tool = SpawnTool::Terraform;
        app.world_mut()
            .resource_mut::<ActiveSubTool>()
            .current = SubTool::PaintBiome;

        let before = terrain::snapshot_active_field();
        let (cx, cz) = before.world_to_cell(CENTER.x, CENTER.z).unwrap();
        let original_biome = before.biome_at(cx, cz);
        let target_biome = if original_biome == 7 { 9 } else { 7 };

        app.world_mut()
            .resource_mut::<BrushSettings>()
            .biome_id = target_biome;
        press_mouse(&mut app, MouseButton::Left);
        advance(&mut app, 0.016);

        let after = terrain::snapshot_active_field();
        assert_eq!(after.biome_at(cx, cz), target_biome);
        assert_eq!(after.height_at(cx, cz), before.height_at(cx, cz));
        reset_field();
    }

    fn hydrology_app() -> App {
        reset_field();
        let mut app = headless_app();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<HydrologyOverlayState>()
            .add_systems(
                Update,
                (
                    spawn_hydrology_emitter_on_click,
                    tick_hydrology_emitters.after(spawn_hydrology_emitter_on_click),
                ),
            );
        app.world_mut()
            .resource_mut::<CursorMarker>()
            .position = Some(CENTER);
        app
    }

    fn water_surface_y(app: &mut App, emitter_entity: Entity) -> Option<f32> {
        let water = app.world().get::<HydrologyEmitter>(emitter_entity)?.water_entity?;
        let mut surfaces = app.world_mut().query::<(&HydrologyWaterSurface, &Transform)>();
        surfaces
            .iter(app.world())
            .find(|(marker, _)| marker.emitter == emitter_entity)
            .map(|(_, t)| t.translation.y)
            .or_else(|| app.world().get::<Transform>(water).map(|t| t.translation.y))
    }

    #[test]
    fn e2e_water_source_fills_water_surface() {
        let mut app = hydrology_app();
        app.world_mut()
            .resource_mut::<ActiveSubTool>()
            .current = SubTool::WaterSource;

        press_mouse(&mut app, MouseButton::Left);
        advance(&mut app, 0.016);

        let mut emitters = app.world_mut().query::<&HydrologyEmitter>();
        let emitter = emitters.single(app.world()).expect("one emitter").clone();
        assert_eq!(emitter.kind, EmitterKind::Source);
        assert_eq!(emitter.water_radius, WATER_DISK_RADIUS_M);
        let start_y = emitter.water_y;
        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<HydrologyEmitter>>()
            .single(app.world())
            .expect("one emitter entity");
        assert!(app
            .world()
            .get::<HydrologyWaterSurface>(emitter.water_entity.unwrap())
            .is_some());
        assert!(water_surface_y(&mut app, entity).is_some());

        // Advance several emitter ticks (0.75s repeating timer).
        for _ in 0..6 {
            advance(&mut app, 0.8);
        }
        let after = app.world().get::<HydrologyEmitter>(entity).unwrap().clone();
        assert!(after.water_y > start_y, "source water surface must rise: {start_y} -> {}", after.water_y);
        assert!(after.water_y <= after.target_water_y + 0.001);
        let surface_y = water_surface_y(&mut app, entity).unwrap();
        assert!((surface_y - after.water_y - crate::hydrology_overlay::WATER_SURFACE_EPS).abs() < 0.01);
        reset_field();
    }

    #[test]
    fn e2e_water_sink_drains_water_surface() {
        let mut app = hydrology_app();
        app.world_mut()
            .resource_mut::<ActiveSubTool>()
            .current = SubTool::WaterSink;

        press_mouse(&mut app, MouseButton::Left);
        advance(&mut app, 0.016);

        let mut emitters = app.world_mut().query::<&HydrologyEmitter>();
        let emitter = emitters.single(app.world()).expect("one emitter").clone();
        assert_eq!(emitter.kind, EmitterKind::Sink);
        let start_y = emitter.water_y;
        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<HydrologyEmitter>>()
            .single(app.world())
            .expect("one emitter entity");
        assert!(app
            .world()
            .get::<HydrologyWaterSurface>(emitter.water_entity.unwrap())
            .is_some());

        for _ in 0..6 {
            advance(&mut app, 0.8);
        }
        let after = app.world().get::<HydrologyEmitter>(entity).unwrap().clone();
        assert!(after.water_y < start_y, "sink water surface must fall: {start_y} -> {}", after.water_y);
        assert!(after.water_y >= after.target_water_y - 0.001);
        let surface_y = water_surface_y(&mut app, entity).unwrap();
        assert!((surface_y - after.water_y - crate::hydrology_overlay::WATER_SURFACE_EPS).abs() < 0.01);
        reset_field();
    }

    #[test]
    fn e2e_direct_control_wasd_moves_entity_and_suppresses_camera_pan() {
        reset_field();
        let mut app = headless_app();
        app.add_plugins(DirectControlPlugin)
            .add_systems(Update, camera_input);
        let entity = app
            .world_mut()
            .spawn(Transform::from_xyz(0.0, 0.0, 0.0))
            .id();
        app.world_mut()
            .resource_mut::<SelectedEntity>()
            .entity = Some(entity);

        press_keys(&mut app, &[KeyCode::F8]);
        advance(&mut app, 0.1);
        let pin = *app.world().resource::<DirectControlPin>();
        assert_eq!(pin.entity, Some(entity));
        assert_eq!(pin.button_label(), "Release (F8)");
        assert!(camera_pan_suppressed(Some(&pin)));

        let start_pos = app.world().get::<Transform>(entity).unwrap().translation;
        let rig_before = *app.world().resource::<CameraRig>();
        press_keys(&mut app, &[KeyCode::KeyW]);
        advance(&mut app, 0.25);
        let moved = app.world().get::<Transform>(entity).unwrap().translation;
        let rig_after = *app.world().resource::<CameraRig>();

        assert!((moved.x - start_pos.x).abs() + (moved.z - start_pos.z).abs() > 1.0);
        assert!((moved.y - terrain::terrain_height(moved.x, moved.z)).abs() < 0.001);
        assert!(
            (rig_after.target - moved).length() < 0.001,
            "camera target must lock to possessed entity"
        );
        assert!(
            (rig_after.target.x - rig_before.target.x).abs() < 10.0
                || (rig_after.target - moved).length() < 0.001,
            "camera must not WASD-pan independently while pinned"
        );

        // Escape releases the pin; camera panning resumes afterwards.
        press_keys(&mut app, &[KeyCode::Escape]);
        advance(&mut app, 0.1);
        assert_eq!(app.world().resource::<DirectControlPin>().entity, None);
        assert_eq!(app.world().resource::<DirectControlPin>().button_label(), "Direct Control (F8)");
        assert!(!camera_pan_suppressed(Some(app.world().resource::<DirectControlPin>())));

        let released_pos = app.world().get::<Transform>(entity).unwrap().translation;
        let released_rig = *app.world().resource::<CameraRig>();
        press_keys(&mut app, &[KeyCode::KeyW]);
        advance(&mut app, 0.25);
        let idle_pos = app.world().get::<Transform>(entity).unwrap().translation;
        let panning_rig = *app.world().resource::<CameraRig>();
        assert!((idle_pos - released_pos).length() < 0.001);
        assert!((panning_rig.target - released_rig.target).length() > 1.0);
    }
}

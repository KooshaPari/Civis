//! Civis Bevy standalone sandbox — composes library plugins and shared terrain/atmosphere modules.

use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use bevy::render::view::NoIndirectDrawing;
#[cfg(feature = "models")]
use civ_bevy_ref::animation::ActorAnimationPlugin;
#[cfg(feature = "models")]
use civ_bevy_ref::gltf_models::GltfModelsPlugin;
#[cfg(feature = "egui")]
use civ_bevy_ref::graphics_settings::GraphicsSettingsPlugin;
#[cfg(feature = "gi")]
use civ_bevy_ref::lighting_gi::SolariGiPlugin;
use civ_bevy_ref::menus::AppState;
#[cfg(feature = "voxel")]
use civ_bevy_ref::ocean::OceanPlugin;
#[cfg(feature = "egui")]
use civ_bevy_ref::settings_ui::{AntiAliasing, GameSettings, SettingsPlugin};
use civ_bevy_ref::{
    atmosphere::{
        animate_water, attach_camera_atmosphere, setup_atmosphere, update_lighting, DayNightCycle,
        WaterSurface,
    },
    camera::{camera_input, update_camera, CameraRig},
    decorations::{animate_foliage_wind, spawn_decorations_for_active_field, SandboxDecoration},
    gpu_features::GpuFeaturesPlugin,
    live_attach::LiveAttachPlugin,
    native_backend::native_render_plugin,
    native_window_lifecycle::NativeWindowLifecyclePlugin,
    post_fx::PostFxSettings,
    resolve_attach_mode_from_env,
    terrain::{
        active_water_level, active_world_size, bedrock_underside_mesh_for_size,
        install_generated_field, refresh_sandbox_terrain_mesh, terrain_edge_skirt_mesh,
        terrain_mesh, SandboxTerrain, SandboxTerrainKind, TerrainMeshDirty,
    },
    AttachMode,
};

fn main() {
    civ_bevy_ref::install_crash_handler();

    // Apply AAA Graphics API combo from settings.ron (or Windows DX12 default).
    #[cfg(feature = "egui")]
    {
        civ_bevy_ref::settings_ui::GameSettings::apply_boot_render_engine();
    }
    #[cfg(not(feature = "egui"))]
    if std::env::var_os(civ_bevy_ref::native_backend::BACKEND_ENV).is_none() {
        #[cfg(target_os = "windows")]
        {
            std::env::set_var(civ_bevy_ref::native_backend::BACKEND_ENV, "dx12");
        }
    }

    let attach_mode = resolve_attach_mode_from_env();

    if let Err(message) = civ_bevy_ref::preflight::run_startup_preflight(attach_mode) {
        eprintln!("{message}");
        std::process::exit(1);
    }

    let window_title = match attach_mode {
        AttachMode::Standalone => "Civis — Bevy standalone".to_string(),
        AttachMode::Server => "Civis — Bevy standalone (live attach)".to_string(),
    };

    let mut app = App::new();
    app.insert_resource(DayNightCycle::default())
        .insert_resource(CameraRig::default())
        .insert_resource(attach_mode)
        .init_resource::<TerrainMeshDirty>()
        .add_plugins(
            DefaultPlugins
                .set(bevy::asset::AssetPlugin {
                    // Resolve assets for both a source checkout and a copied
                    // standalone build. Bevy otherwise anchors the asset root
                    // to `target/*`, which makes a playable dev build report
                    // every texture/UI asset as missing.
                    file_path: standalone_asset_root(),
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: window_title,
                        ..default()
                    }),
                    ..default()
                })
                .set(native_render_plugin()),
        )
        .add_plugins(GpuFeaturesPlugin)
        .add_plugins(NativeWindowLifecyclePlugin)
        // Frame diagnostics: emit `FrameTime` + `SystemInformation` once per
        // second at INFO so the 90s frame-budget profile has a measurable
        // signal. See `docs/audits/frame-budget-baseline-2026-06-10.md`.
        .add_plugins(bevy::diagnostic::FrameTimeDiagnosticsPlugin::default())
        .add_plugins(bevy::diagnostic::LogDiagnosticsPlugin::default())
        .add_plugins(civ_bevy_ref::frame_budget::FrameBudgetPlugin)
        // Civis app/window icon (graphite + neon voxel-world glyph). Sets the
        // embedded icon on the primary winit window at startup.
        .add_plugins(civ_bevy_ref::window_icon::WindowIconPlugin)
        .add_plugins(civ_bevy_ref::sim_bridge::SimBridgePlugin)
        .add_plugins(civ_bevy_ref::post_fx::PostFxPlugin)
        // Phase 6.1 — custom GPU compute SSAO + Bloom passes. See
        // `civ_postfx` module docs.
        .add_plugins(civ_bevy_ref::civ_postfx::CivPostFxPlugin);
    // The audio plugin lives behind the `audio` feature; gate it so the bin
    // compiles even when the feature is disabled (e.g. `client-bins`-only).
    #[cfg(feature = "audio")]
    {
        app.add_plugins(civ_bevy_ref::audio::CivisAudioPlugin);
    }
    let app = app
        .add_plugins(civ_bevy_ref::game_ui::GameUiPlugin)
        .add_plugins(civ_bevy_ref::direct_control::DirectControlPlugin)
        .add_plugins(civ_bevy_ref::emergence_dashboard::EmergenceDashboardPlugin)
        .add_plugins(civ_bevy_ref::tech_tree_ui::TechTreeUiPlugin)
        .add_plugins(civ_bevy_ref::diplomacy_ui::DiplomacyUiPlugin)
        .add_plugins(civ_bevy_ref::event_feed::EventFeedPlugin)
        .add_plugins(civ_bevy_ref::sandbox_event_feed::SandboxEventFeedPlugin)
        .add_plugins(civ_bevy_ref::menus::MenusPlugin)
        .add_plugins(civ_bevy_ref::save_load_ui::SaveLoadUiPlugin)
        .add_plugins(civ_bevy_ref::spawn_tools::SpawnToolsPlugin)
        .add_plugins(civ_bevy_ref::minimap::MinimapPlugin)
        .init_resource::<civ_bevy_ref::game_ui::GameUiSnapshot>()
        .add_systems(Startup, setup_atmosphere)
        .add_systems(Startup, setup_camera)
        // Rebuild sandbox terrain from the active NewWorldDraft when world generation starts.
        // This ensures the 3D world matches the preview minimap/settings and provides a
        // LocalTerrainReady marker for the WorldGen -> Playing readiness gate.
        .add_systems(
            OnEnter(AppState::WorldGen),
            rebuild_sandbox_world.run_if(in_sandbox_attach_mode),
        )
        .add_systems(Update, (attach_camera_atmosphere, camera_input))
        // The title screen covers the viewport with `title-bg.png`. Running the
        // animated world systems behind it costs ~2 FPS on the main menu, so
        // gate them on Playing. Paused keeps the last rendered frame, which the
        // blur/glass panels read correctly.
        .add_systems(
            Update,
            (
                update_camera,
                animate_water,
                update_lighting,
                animate_foliage_wind,
                refresh_sandbox_terrain_mesh,
            )
                .run_if(in_state(AppState::Playing)),
        );
    #[cfg(feature = "egui")]
    {
        app.add_plugins((SettingsPlugin, GraphicsSettingsPlugin))
            .add_systems(Startup, sync_post_fx_from_settings)
            .add_systems(
                Update,
                sync_post_fx_from_settings.run_if(resource_changed::<GameSettings>),
            );
    }

    #[cfg(feature = "vfx")]
    {
        app.add_plugins(civ_bevy_ref::vfx::VfxPlugin);
    }

    #[cfg(feature = "models")]
    {
        app.add_plugins((GltfModelsPlugin, ActorAnimationPlugin));
    }

    #[cfg(feature = "gi")]
    {
        app.add_plugins(SolariGiPlugin);
    }

    if attach_mode == AttachMode::Standalone {
        #[cfg(feature = "pbr-textures")]
        app.add_plugins(civ_bevy_ref::materials::BiomeMaterialsPlugin);
    }

    // Perception layer: CS2-style terrain overlays + Tab nearby-counts HUD + inspect.
    #[cfg(feature = "egui")]
    app.add_plugins(civ_bevy_ref::info_views::InfoViewsPlugin);
    #[cfg(feature = "egui")]
    app.add_plugins(civ_bevy_ref::inspect::InspectPlugin);
    #[cfg(feature = "egui")]
    app.add_plugins(civ_bevy_ref::entity_inspector::EntityInspectorPlugin);

    // Event-feed / toast notifications.
    #[cfg(feature = "egui")]
    app.add_plugins(civ_bevy_ref::notifications::NotificationsPlugin);

    // Terrain sculpting brush (raise/lower/flatten); bevy-only, no egui needed.
    #[cfg(feature = "bevy")]
    app.add_plugins(civ_bevy_ref::terraform_brush::TerraformBrushPlugin);

    // God-game disaster actions (meteor/flood/quake/storm/wildfire) that mutate
    // the voxel world; bevy-only, gated systems handle egui/voxel internally.
    #[cfg(feature = "bevy")]
    app.add_plugins(civ_bevy_ref::disaster_tools::DisasterToolsPlugin);

    // Two-tier hydrology: ploppable WaterSource/WaterSink emitters + terraform-only
    // catchment/equilibrium heatmap (gizmos + small HUD readout).
    #[cfg(all(feature = "bevy", feature = "egui"))]
    app.add_plugins(civ_bevy_ref::hydrology_overlay::HydrologyOverlayPlugin);

    // Material brush palette + voxel paint (Powder-Toy-style); bevy+egui.
    #[cfg(feature = "egui")]
    app.add_plugins(civ_bevy_ref::material_brush_ui::MaterialBrushPlugin);

    #[cfg(feature = "egui")]
    app.add_plugins(civ_bevy_ref::game_laws::GameLawsPlugin);

    // Gameplay HUD + live-stream overlays require LiveStreamScene from LiveAttach.
    // Register them only in server attach mode (see block below).

    // Shell overlays that work in both sandbox and live attach.
    #[cfg(feature = "egui")]
    {
        app.add_plugins((
            civ_bevy_ref::tutorial::TutorialPlugin,
            civ_bevy_ref::controls_help::ControlsHelpPlugin,
            civ_bevy_ref::perf_hud::PerfHudPlugin,
            civ_bevy_ref::scenario_objectives::ScenarioObjectivesPlugin,
            civ_bevy_ref::replay_controls::ReplayControlsPlugin,
            civ_bevy_ref::AgentNeedsPlugin,
        ));
    }

    // P-VM-3: real volumetric voxel material world (replaces the heightmap).
    // `voxel_stream` takes precedence: when enabled, the camera-driven streaming
    // sandbox owns the world instead of the bounded dense `VoxelSimPlugin`.
    #[cfg(all(feature = "voxel", not(feature = "voxel_stream")))]
    app.add_plugins(civ_bevy_ref::voxel_sim::VoxelSimPlugin);

    // OceanPlugin — wraps bevy_water::WaterPlugin.  Gated on `voxel` (which
    // pulls bevy_water).  Two modes:
    //
    // • voxel + voxel_stream  → full mode (OceanPlugin::default): WaterPlugin
    //   + WaterSettings + wave-plane spawn.  VoxelStreamPlugin does NOT spawn
    //   a water plane, so OceanPlugin owns the surface here.
    //
    // • voxel only (VoxelSimPlugin active) → thin mode (water_plugin_only):
    //   registers WaterPlugin shader infrastructure but skips the spawn because
    //   VoxelSimPlugin::spawn_bevy_water_plane already owns the wave surface.
    #[cfg(all(feature = "voxel", feature = "voxel_stream"))]
    app.add_plugins(OceanPlugin::default());
    #[cfg(all(feature = "voxel", not(feature = "voxel_stream")))]
    app.add_plugins(OceanPlugin::water_plugin_only());

    // FR-CIV-VOXEL-020: camera-driven chunk streaming over the 20mi voxel world.
    #[cfg(feature = "voxel_stream")]
    app.add_plugins(civ_bevy_ref::voxel_stream::VoxelStreamPlugin);

    if attach_mode == AttachMode::Server {
        app.add_plugins(LiveAttachPlugin);
        // Live HUD / god tools need LiveBridge + LiveStreamScene from LiveAttach.
        #[cfg(feature = "egui")]
        {
            app.add_plugins((
                civ_bevy_ref::gameplay_hud::GameplayHudPlugin,
                civ_bevy_ref::faction_hud::FactionHudPlugin,
                civ_bevy_ref::world_faction_glyphs::WorldFactionGlyphsPlugin,
                civ_bevy_ref::god_panel::GodPanelPlugin,
                civ_bevy_ref::god_actions::GodActionsPlugin,
                civ_bevy_ref::holocron_panel::HolocronPanelPlugin,
                civ_bevy_ref::party_actions::PartyActionsPlugin,
            ));
        }
    }

    // Bounded native launch smoke: `CIVIS_SMOKE_FRAMES=N` exits after N Update ticks
    // (preflight already printed). Used by `just civis-3d-standalone-smoke`.
    if let Some(frames) = smoke_frames_from_env() {
        app.insert_resource(SmokeExitAfter { frames })
            .add_systems(Update, exit_after_smoke_frames);
    }

    app.run();
}

fn standalone_asset_root() -> String {
    if let Some(root) = std::env::var_os("CIVIS_ASSET_ROOT") {
        return root.to_string_lossy().into_owned();
    }

    let cwd = std::env::current_dir().ok();
    let exe = std::env::current_exe().ok();
    let candidates = asset_root_candidates(cwd.as_deref(), exe.as_deref());

    candidates
        .into_iter()
        .find(|path| {
            path.is_dir()
                && path.join("ui").join("title-bg.png").is_file()
                && path.join("icons").join("tool_spawn.png").is_file()
        })
        .unwrap_or_else(|| std::path::PathBuf::from("assets"))
        .to_string_lossy()
        .into_owned()
}

fn asset_root_candidates(
    cwd: Option<&std::path::Path>,
    exe: Option<&std::path::Path>,
) -> Vec<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Some(cwd) = cwd {
        candidates.push(cwd.join("clients").join("bevy-ref").join("assets"));
        candidates.push(cwd.join("assets"));
    }
    if let Some(exe) = exe {
        let exe_dir = exe.parent().unwrap_or(exe);
        // Packaged layout: civ-standalone.exe beside the source-style client
        // tree, without requiring CIVIS_ASSET_ROOT at runtime.
        candidates.push(exe_dir.join("clients").join("bevy-ref").join("assets"));
        candidates.push(exe_dir.join("assets"));
    }
    candidates
}

#[cfg(test)]
mod asset_root_tests {
    use super::asset_root_candidates;

    #[test]
    fn packaged_client_tree_is_checked_beside_executable() {
        let package_dir = std::path::PathBuf::from("dist");
        let executable = package_dir.join("civ-standalone.exe");
        let candidates = asset_root_candidates(None, Some(&executable));

        assert_eq!(
            candidates[0],
            package_dir.join("clients").join("bevy-ref").join("assets")
        );
        assert_eq!(candidates[1], package_dir.join("assets"));
    }

    #[test]
    fn checkout_tree_precedes_packaged_fallbacks() {
        let checkout = std::path::PathBuf::from("checkout");
        let package_dir = std::path::PathBuf::from("dist");
        let executable = package_dir.join("civ-standalone.exe");
        let candidates = asset_root_candidates(Some(&checkout), Some(&executable));

        assert_eq!(
            candidates[0],
            checkout.join("clients").join("bevy-ref").join("assets")
        );
        assert_eq!(candidates[1], checkout.join("assets"));
        assert_eq!(
            candidates[2],
            package_dir.join("clients").join("bevy-ref").join("assets")
        );
    }
}

/// How many Update frames to run before exiting (native smoke).
#[derive(Resource, Debug, Clone, Copy)]
struct SmokeExitAfter {
    frames: u32,
}

fn smoke_frames_from_env() -> Option<u32> {
    let raw = std::env::var("CIVIS_SMOKE_FRAMES").ok()?;
    let n: u32 = raw.trim().parse().ok()?;
    (n > 0).then_some(n)
}

fn exit_after_smoke_frames(budget: Res<SmokeExitAfter>, mut frames: Local<u32>) {
    *frames += 1;
    if *frames >= budget.frames {
        eprintln!(
            "[smoke] civ-standalone exiting after {} Update frame(s)",
            budget.frames
        );
        // The interactive runner tears down the primary Egui context after
        // AppExit is observed, which can race bevy_egui's multipass output
        // finalization. Smoke mode only needs a bounded launch assertion.
        std::process::exit(0);
    }
}

#[cfg(feature = "egui")]
fn sync_post_fx_from_settings(settings: Res<GameSettings>, mut post_fx: ResMut<PostFxSettings>) {
    let graphics = &settings.graphics;
    post_fx.aces = graphics.tonemapping_enabled;
    post_fx.tonemapping = graphics.tonemapping_enabled;
    post_fx.color_grading = graphics.color_grading_enabled;
    post_fx.bloom = graphics.bloom;
    post_fx.ssao = graphics.ssao_enabled;
    post_fx.ssr = graphics.ssr_enabled;
    post_fx.volumetric_fog = graphics.volumetric_fog_enabled;
    post_fx.taa = graphics.anti_aliasing == AntiAliasing::TAA;
}

fn in_sandbox_attach_mode(mode: Res<AttachMode>) -> bool {
    *mode == AttachMode::Standalone
}

fn setup_camera(mut commands: Commands) {
    commands.spawn((
        Camera3d::default(),
        // Bevy 0.18's DX12 GPU-culling multi-draw path asserts when this
        // mixed sandbox scene is first populated. Keep normal rendering and
        // preprocessing, but issue direct draws for the standalone camera.
        NoIndirectDrawing,
        horizon_distance_fog_component(),
        Transform::from_xyz(0.0, 90.0, 150.0).looking_at(Vec3::new(0.0, 12.0, 0.0), Vec3::Y),
    ));
}

fn horizon_distance_fog_component() -> bevy::pbr::DistanceFog {
    civ_bevy_ref::atmosphere::horizon_distance_fog()
}

fn rebuild_sandbox_world(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    draft: Res<civ_bevy_ref::new_world_ui::NewWorldDraft>,
    old_terrain: Query<Entity, With<SandboxTerrain>>,
    old_decor: Query<Entity, With<SandboxDecoration>>,
    old_water: Query<Entity, With<WaterSurface>>,
) {
    for e in &old_terrain {
        commands.entity(e).despawn();
    }
    for e in &old_decor {
        commands.entity(e).despawn();
    }
    for e in &old_water {
        commands.entity(e).despawn();
    }

    let field = civ_voxel::terrain_gen::generate_world_field(
        &draft.spec,
        draft.spec.world_size.grid_res(),
        None,
        |_, _, _| {},
    );
    install_generated_field(&field);
    let world_size = active_world_size();
    let water_level = active_water_level();

    let terrain = terrain_mesh();
    let terrain_mat = civ_bevy_ref::pbr_materials::procedural_pom_material(
        &mut images,
        &mut materials,
        civ_bevy_ref::pbr_materials::ProceduralSurfaceKind::Terrain,
    );
    commands.spawn((
        SandboxTerrain(SandboxTerrainKind::Surface),
        Mesh3d(meshes.add(terrain)),
        civ_bevy_ref::menus::LocalTerrainReady,
        MeshMaterial3d(terrain_mat),
        Transform::from_xyz(0.0, 0.0, 0.0),
    ));

    // Watertight side skirts down to bedrock y=-4.0 (no boundary gaps).
    commands.spawn((
        SandboxTerrain(SandboxTerrainKind::Skirt),
        Mesh3d(meshes.add(terrain_edge_skirt_mesh())),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.28, 0.24, 0.20),
            perceptual_roughness: 0.96,
            ..default()
        })),
        Transform::IDENTITY,
    ));

    // Flat dark bedrock underside with glowing emissive lava veins.
    let bedrock_mat =
        civ_bevy_ref::terrain::bedrock_underside_material(&mut images, &mut materials);
    commands.spawn((
        SandboxTerrain(SandboxTerrainKind::Bedrock),
        Mesh3d(meshes.add(bedrock_underside_mesh_for_size(world_size))),
        MeshMaterial3d(bedrock_mat),
        Transform::IDENTITY,
    ));

    spawn_sandbox_water(
        &mut commands,
        &mut meshes,
        &mut materials,
        world_size,
        water_level,
    );
    spawn_decorations_for_active_field(&mut commands, &mut meshes, &mut images, &mut materials);
}

fn spawn_sandbox_water(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    world_size: f32,
    water_level: f32,
) {
    // Inner playable-area water (matches terrain bounds).
    commands.spawn((
        SandboxTerrain(SandboxTerrainKind::Water),
        Mesh3d(meshes.add(Cuboid::new(world_size, 0.2, world_size))),
        MeshMaterial3d(materials.add(StandardMaterial {
            // Luminous shallow-water azure, distinct from sand and grass.
            base_color: Color::srgba(0.14, 0.50, 0.78, 0.68),
            alpha_mode: AlphaMode::Blend,
            perceptual_roughness: 0.05,
            reflectance: 0.78,
            metallic: 0.0,
            ..default()
        })),
        // Exact bounds; slightly below sea level to avoid z-fighting or gaps.
        Transform::from_xyz(0.0, water_level - 0.12, 0.0),
        WaterSurface,
    ));

    // Infinite-feeling outer ocean horizon: extends far beyond the map so the
    // world never reads as a floating square island cut off against void.
    let horizon = (world_size * 8.0).max(world_size + 2000.0);
    commands.spawn((
        SandboxTerrain(SandboxTerrainKind::Water),
        Mesh3d(meshes.add(Cuboid::new(horizon, 0.18, horizon))),
        MeshMaterial3d(materials.add(StandardMaterial {
            // Sunlit deep-water blue with crisp sky reflections to the horizon.
            base_color: Color::srgba(0.10, 0.38, 0.68, 0.96),
            perceptual_roughness: 0.04,
            reflectance: 0.85,
            metallic: 0.0,
            ..default()
        })),
        // Slightly lower than inner water to avoid z-fighting at the seam.
        Transform::from_xyz(0.0, water_level - 0.22, 0.0),
    ));
}

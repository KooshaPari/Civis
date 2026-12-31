use std::borrow::Cow;

use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::pbr::wireframe::{Wireframe, WireframeColor, WireframePlugin};
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, RelativeCursorPosition};
use bevy_egui::{egui, EguiContexts};
#[cfg(feature = "models")]
use civ_bevy_ref::animation::ActorAnimationPlugin;
use civ_bevy_ref::atmosphere::{
    animate_water, log_startup_lighting, setup_atmosphere, update_lighting, MoonLight,
};
#[cfg(feature = "egui")]
use civ_bevy_ref::diplomacy_ui::{DiplomacyBridge, DiplomacyUiPlugin};
#[cfg(feature = "models")]
use civ_bevy_ref::gltf_models::GltfModelsPlugin;
#[cfg(feature = "egui")]
use civ_bevy_ref::graphics_settings::GraphicsSettingsPlugin;
#[cfg(feature = "gi")]
use civ_bevy_ref::lighting_gi::SolariGiPlugin;
use civ_bevy_ref::live_stream::ServerBridge;
#[cfg(feature = "egui")]
use civ_bevy_ref::settings_ui::{GameSettings, KeyBinding, SettingsPlugin};
#[cfg(not(feature = "egui"))]
use civ_bevy_ref::spawn_tools::{GameSettings, KeyBinding};
#[cfg(feature = "egui")]
use civ_bevy_ref::{
    bevy_render::{apply_chunk_material, spawn_default_scene, CHUNK_WIREFRAME_LINE_COLOR},
    chunk_fade_complete, chunk_raycast_terrain, chunk_to_minimap_uv,
    civ_postfx::CivPostFxPlugin,
    emergence_dashboard::EmergenceDashboardPlugin,
    event_feed::{EventFeed, EventFeedPlugin},
    faction_hud::FactionHudPlugin,
    focused_chunk_at_grid,
    game_ui::GameUiPlugin,
    god_panel::GodPanelPlugin,
    gpu_features::GpuFeaturesPlugin,
    live_focus::{
        compute_live_scene_focus, minimap_uv_to_world_xz, LiveSceneFocus, LIVE_FOCUS_LERP_SPEED,
    },
    live_minimap::{
        chunk_centre_world_xz, live_building_dot_color, minimap_bounds_from_keys,
        minimap_chunk_signature, spawn_minimap_dot, world_minimap_uv, MinimapDotLayout,
        MinimapFocusRect, LIVE_MINIMAP_AGENT_COLOR, LIVE_MINIMAP_CAMERA_COLOR,
        LIVE_MINIMAP_CHUNK_FOCUSED_COLOR, LIVE_MINIMAP_CHUNK_LOADED_COLOR, LIVE_MINIMAP_DOT,
        LIVE_MINIMAP_GRAPH_DOT_SCALE,
    },
    live_pick::{LivePickPlugin, LiveSelection},
    live_stream::{
        apply_agent_appearance_frame_with_labels_and_eye, apply_building_diff_frame,
        apply_civilian_state_frame, apply_climate_frame, apply_event_feed_frame,
        apply_faction_state_frame, apply_voxel_delta_frame, apply_water_deltas_for_frame,
        default_stream_meshes, default_water_meshes, format_event_feed_message, latest_climate,
        push_event_feed_to_hud_summary, sync_agent_labels_from_civilians, AgentLabelConfig,
        LiveAgentTag, LiveBridge, LiveBuildingTag, LiveChunkFade, LiveChunkTag, LiveGraphParcelTag,
        LiveStreamMeshes, LiveStreamScene, LiveWaterMeshes, StreamCulling, LIVE_CHUNK_BASE_COLOR,
        LIVE_CHUNK_EDGE,
    },
    menus::{AppState, MainMenuSaves, MenuCommand},
    minimap::MinimapRoot,
    minimap_uv_to_chunk_grid,
    native_backend::native_render_plugin,
    native_window_lifecycle::NativeWindowLifecyclePlugin,
    post_fx::PostFxPlugin,
    presentation_ambient_brightness, presentation_ambient_color_rgb, presentation_clear_color_rgb,
    presentation_day_factor_target, resolve_live_ws_url,
    save_load_ui::SaveLoadUiPlugin,
    ws_client::{WsClient, WsClientConfig},
    CameraTarget, DebugRender, EmergenceHudData, LiveHudSnapshot, MenusPlugin, MinimapBounds,
    MusicCues, OutcomeProgressHud, PerfHudPlugin, TutorialPlugin, VOXEL_CHUNK_EDGE,
};
use civ_protocol_3d::Frame3d;
use civ_voxel::ChunkId;

const CHUNK_BASE_COLOR: [f32; 3] = LIVE_CHUNK_BASE_COLOR;
const ORBIT_DRAG_SENSITIVITY: f32 = 0.005;
const ORBIT_SCROLL_SENSITIVITY: f32 = 2.0;
const ORBIT_KEYBOARD_DISTANCE_STEP: f32 = 4.0;
const ORBIT_PAN_SPEED: f32 = 12.0;
const ORBIT_RAISE_SPEED: f32 = 10.0;
const ORBIT_YAW_SPEED: f32 = 1.5;
const MIN_ORBIT_ELEVATION: f32 = 0.05;
const MIN_ORBIT_DISTANCE: f32 = 8.0;
const MAX_ORBIT_DISTANCE: f32 = 200.0;
const MINIMAP_SIZE: f32 = 160.0;
const MINIMAP_DOT: f32 = LIVE_MINIMAP_DOT;
const MINIMAP_INSET: f32 = 6.0;
const MINIMAP_HUD_LAYOUT: MinimapDotLayout = MinimapDotLayout::InsetHud {
    panel_size: MINIMAP_SIZE,
    inset: MINIMAP_INSET,
    plot_margin_dot: MINIMAP_DOT,
};
#[derive(Resource, Default)]
struct SaveListState {
    /// Requested one-time save list query.
    pub queried: bool,
}

#[derive(Resource, Debug, Clone, Copy)]
struct OrbitCamera {
    centre: [f32; 3],
    azimuth: f32,
    elevation: f32,
    distance: f32,
}

impl OrbitCamera {
    fn from_target(target: CameraTarget) -> Self {
        Self {
            centre: target.centre,
            azimuth: target.azimuth_rad,
            elevation: target.elevation_rad,
            distance: target.distance,
        }
    }

    fn as_target(&self) -> CameraTarget {
        CameraTarget {
            centre: self.centre,
            distance: self.distance,
            azimuth_rad: self.azimuth,
            elevation_rad: self.elevation,
        }
    }

    fn reset(&mut self) {
        *self = Self::from_target(CameraTarget::default());
    }

    fn adjust_distance(&mut self, delta: f32) {
        self.distance = (self.distance + delta).clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
    }

    fn pan_centre(&mut self, right: f32, forward: f32) {
        let sin = self.azimuth.sin();
        let cos = self.azimuth.cos();
        self.centre[0] += right * cos + forward * sin;
        self.centre[2] += -right * sin + forward * cos;
    }

    fn raise_centre(&mut self, delta: f32) {
        self.centre[1] = (self.centre[1] + delta).clamp(0.0, 256.0);
    }
}

#[derive(Resource)]
struct HudState {
    snapshot: LiveHudSnapshot,
    text: Entity,
}

#[derive(Component)]
struct HudText;

#[derive(Component)]
struct MinimapPanel;

#[derive(Component)]
struct MinimapDots;

#[derive(Component)]
struct MinimapCameraDot;

#[derive(Resource)]
struct MinimapUi {
    dots: Entity,
    camera_dot: Entity,
}

#[derive(Resource)]
struct ScenePresentation {
    is_day: bool,
    day_factor: f32,
}

impl Default for ScenePresentation {
    fn default() -> Self {
        Self {
            is_day: true,
            day_factor: 1.0,
        }
    }
}

#[derive(Resource, Default)]
struct MinimapCache {
    chunk_keys: Vec<u64>,
    chunk_signature: u128,
    agent_count: usize,
    building_count: usize,
    graph_count: usize,
    bounds: Option<MinimapBounds>,
    focus: Option<LiveSceneFocus>,
    focused_chunk: Option<ChunkId>,
    building_provenance: Option<civ_protocol_3d::BuildingProvenance>,
    use_focus_bounds: bool,
}

#[derive(Resource, Default)]
struct MinimapPopup {
    /// Pending right-click tile coords; None when popup is closed.
    pending: Option<(i32, i32)>,
}

/// Live-client sim speed mirror for the HUD (RPC-driven; Space/Esc pause is shell-owned).
#[derive(Resource, Default)]
struct SimSpeedState {
    multiplier: u32,
}

#[derive(Resource, Default)]
struct EmergencePollTimer(f32);

fn main() {
    civ_bevy_ref::install_crash_handler();

    let mut app = App::new();
    app.add_plugins((
        DefaultPlugins
            .set(AssetPlugin {
                file_path: concat!(env!("CARGO_MANIFEST_DIR"), "/assets").into(),
                ..default()
            })
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Civis 3D - Bevy reference (live)".to_string(),
                    ..default()
                }),
                ..default()
            })
            .set(native_render_plugin()),
        WireframePlugin::default(),
        PostFxPlugin,
        CivPostFxPlugin,
        GpuFeaturesPlugin,
        LivePickPlugin,
        civ_bevy_ref::frame_budget::FrameBudgetPlugin,
        NativeWindowLifecyclePlugin,
    ));
    #[cfg(feature = "audio")]
    app.add_plugins(civ_bevy_ref::audio::CivisAudioPlugin);
    #[cfg(feature = "egui")]
    app.add_plugins((
        FactionHudPlugin,
        civ_bevy_ref::world_faction_glyphs::WorldFactionGlyphsPlugin,
        SaveLoadUiPlugin,
        TutorialPlugin,
        civ_bevy_ref::controls_help::ControlsHelpPlugin,
        PerfHudPlugin,
        EventFeedPlugin,
    ));
    #[cfg(feature = "egui")]
    app.add_plugins((
        EmergenceDashboardPlugin,
        civ_bevy_ref::AgentNeedsPlugin,
        DiplomacyUiPlugin,
        GodPanelPlugin,
        civ_bevy_ref::god_actions::GodActionsPlugin,
        civ_bevy_ref::holocron_panel::HolocronPanelPlugin,
        civ_bevy_ref::outcome_overlay::OutcomeOverlayPlugin,
        civ_bevy_ref::party_actions::PartyActionsPlugin,
        civ_bevy_ref::scenario_objectives::ScenarioObjectivesPlugin,
        civ_bevy_ref::replay_controls::ReplayControlsPlugin,
        MenusPlugin,
        GameUiPlugin,
    ));
    #[cfg(feature = "egui")]
    app.init_resource::<LiveStreamScene>()
        .insert_resource(civ_bevy_ref::resolve_attach_mode_from_env())
        .init_resource::<LiveSceneFocus>()
        .init_resource::<MinimapPopup>()
        .init_resource::<SimSpeedState>()
        .init_resource::<EmergencePollTimer>()
        .init_resource::<EmergenceHudData>()
        .init_resource::<MusicCues>()
        .init_resource::<OutcomeProgressHud>()
        .init_resource::<SaveListState>()
        .init_resource::<MainMenuSaves>()
        .init_resource::<MenuCommand>()
        .init_resource::<civ_bevy_ref::material_brush_ui::SelectedMaterial>()
        .init_resource::<civ_bevy_ref::material_brush_ui::MaterialPaintArmed>()
        .insert_resource(ScenePresentation::default())
        .insert_resource(DebugRender::default())
        .insert_resource(OrbitCamera::from_target(CameraTarget::default()))
        .add_systems(
            Startup,
            (
                setup,
                setup_atmosphere,
                log_startup_lighting.after(setup).after(setup_atmosphere),
            ),
        );
    #[cfg(feature = "egui")]
    {
        app.add_systems(Update, update_mainmenu_saves);
        app.add_systems(
            Update,
            civ_bevy_ref::material_brush_ui::sync_paint_armed_from_tool,
        );
        app.add_systems(
            Update,
            (
                debug_render_input,
                orbit_camera_input,
                minimap_click_focus,
                minimap_popup_ui,
                poll_emergence,
                viewport_chunk_raycast,
                update_orbit_camera_transform,
                apply_live_frames,
                sync_agent_labels_from_civilians.after(apply_live_frames),
                apply_spectator_meta,
                sync_live_hud_stats,
            )
                .chain()
                .run_if(in_state(AppState::Playing)),
        );
        app.add_systems(
            Update,
            (
                sync_live_pick_detail,
                update_live_focus,
                follow_live_orbit_focus,
                sync_chunk_debug_render,
                update_chunk_fade,
                update_hud,
                update_minimap,
                sync_presentation_from_climate.after(apply_live_frames),
                update_presentation_lighting.after(update_lighting),
                animate_water,
                update_lighting,
            )
                .run_if(in_state(AppState::Playing)),
        );
    }
    #[cfg(not(feature = "egui"))]
    {
        app.add_systems(
            Update,
            (
                debug_render_input,
                orbit_camera_input,
                minimap_click_focus,
                minimap_popup_ui,
                poll_emergence,
                viewport_chunk_raycast,
                update_orbit_camera_transform,
                apply_live_frames,
                sync_agent_labels_from_civilians.after(apply_live_frames),
                apply_spectator_meta,
                sync_live_hud_stats,
                sync_live_pick_detail,
                update_live_focus,
                follow_live_orbit_focus,
                sync_chunk_debug_render,
                update_chunk_fade,
                update_hud,
                update_minimap,
                sync_presentation_from_climate.after(apply_live_frames),
                update_presentation_lighting.after(update_lighting),
                animate_water,
                update_lighting,
            )
                .chain(),
        );
    }
    #[cfg(feature = "egui")]
    {
        app.add_plugins((SettingsPlugin, GraphicsSettingsPlugin));
    }

    #[cfg(feature = "models")]
    {
        app.add_plugins((GltfModelsPlugin, ActorAnimationPlugin));
    }

    #[cfg(feature = "gi")]
    {
        app.add_plugins(SolariGiPlugin);
    }

    app.run();
}

fn update_mainmenu_saves(
    bridge: Res<LiveBridge>,
    state: Option<Res<State<AppState>>>,
    mut saves: ResMut<MainMenuSaves>,
    mut query: ResMut<SaveListState>,
) {
    let Some(state) = state else {
        return;
    };
    if *state != AppState::MainMenu {
        return;
    }
    if !query.queried {
        bridge.client.send_rpc_raw(
            r#"{"jsonrpc":"2.0","id":2099,"method":"save.list","params":{}}"#.to_string(),
        );
        query.queried = true;
    }

    let mut preferred = None;
    for entry in bridge.client.poll_save_list() {
        if entry.save_type != "slot" {
            continue;
        }
        match &preferred {
            Some((_, tick)) if entry.tick <= *tick => {}
            _ => preferred = Some((entry.name, entry.tick)),
        }
    }
    saves.can_continue = preferred.is_some();
    saves.preferred_slot = preferred.map(|entry| entry.0);
}

fn apply_spectator_meta(
    bridge: Res<LiveBridge>,
    mut presentation: ResMut<ScenePresentation>,
    mut hud: ResMut<HudState>,
    mut music_cues: ResMut<MusicCues>,
    mut outcome_progress: ResMut<OutcomeProgressHud>,
) {
    for meta in bridge.client.poll_meta() {
        presentation.is_day = meta.is_day;
        music_cues.0 = meta.music_cues;
        if let Some(tick) = meta.tick {
            hud.snapshot.tick = Some(tick);
            hud.snapshot.connected = true;
        }
        outcome_progress.0 = meta.outcome_progress;
    }
    if let Some(rtt) = bridge.client.latest_rtt_ms() {
        hud.snapshot.ws_rtt_ms = Some(rtt);
    }
}

fn sync_live_pick_detail(
    selection: Res<LiveSelection>,
    scene: Res<LiveStreamScene>,
    mut hud: ResMut<HudState>,
) {
    hud.snapshot.pick_detail =
        civ_bevy_ref::live_stream::format_live_pick_hud_line(selection.0, &scene);
}

fn sync_live_hud_stats(
    bridge: Res<LiveBridge>,
    scene: Res<LiveStreamScene>,
    mut hud: ResMut<HudState>,
) {
    let civilians = civ_bevy_ref::live_stream::civilian_hud_count(&scene);
    let factions = civ_bevy_ref::live_stream::faction_hud_count(&scene);
    hud.snapshot.sync_scene_counts(
        scene.chunks.len(),
        scene.agents.len(),
        scene.buildings.len(),
        scene.graph_parcels.len(),
        civilians,
        factions,
    );
    if let Some(rtt) = bridge.client.latest_rtt_ms() {
        hud.snapshot.ws_rtt_ms = Some(rtt);
    }
}

fn live_stream_has_content(scene: &LiveStreamScene) -> bool {
    !scene.chunks.is_empty()
        || !scene.agents.is_empty()
        || !scene.buildings.is_empty()
        || !scene.graph_parcels.is_empty()
}

fn update_live_focus(
    hud: Res<HudState>,
    scene: Res<LiveStreamScene>,
    agents: Query<&Transform, With<LiveAgentTag>>,
    buildings: Query<&Transform, With<LiveBuildingTag>>,
    graph_parcels: Query<&Transform, With<LiveGraphParcelTag>>,
    mut focus: ResMut<LiveSceneFocus>,
) {
    if !hud.snapshot.connected {
        return;
    }

    let next = compute_live_scene_focus(&scene, &agents, &buildings, &graph_parcels);
    if next != *focus {
        *focus = next;
    }
}

fn follow_live_orbit_focus(
    hud: Res<HudState>,
    scene: Res<LiveStreamScene>,
    focus: Res<LiveSceneFocus>,
    time: Res<Time>,
    mut orbit: ResMut<OrbitCamera>,
) {
    if !hud.snapshot.connected || !live_stream_has_content(&scene) {
        return;
    }

    let alpha = (time.delta_secs() * LIVE_FOCUS_LERP_SPEED).clamp(0.0, 1.0);
    orbit.centre[0] += (focus.centre.x - orbit.centre[0]) * alpha;
    orbit.centre[2] += (focus.centre.z - orbit.centre[2]) * alpha;
}

fn update_presentation_lighting(
    time: Res<Time>,
    mut presentation: ResMut<ScenePresentation>,
    mut lights: Query<&mut DirectionalLight, Without<MoonLight>>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut clear: ResMut<ClearColor>,
) {
    let target = presentation_day_factor_target(presentation.is_day);
    let step = (time.delta_secs() * 2.5).clamp(0.0, 1.0);
    presentation.day_factor += (target - presentation.day_factor) * step;

    let day_factor = presentation.day_factor;
    for mut light in &mut lights {
        light.illuminance = 12_000.0 * day_factor;
    }

    let ambient_rgb = presentation_ambient_color_rgb(day_factor);
    ambient.color = Color::srgb(ambient_rgb[0], ambient_rgb[1], ambient_rgb[2]);
    ambient.brightness = presentation_ambient_brightness(day_factor);

    let clear_rgb = presentation_clear_color_rgb(day_factor);
    clear.0 = Color::srgb(clear_rgb[0], clear_rgb[1], clear_rgb[2]);
}

/// FR-CLIENT-render: when the live scene has observed a climate frame, the
/// presentation's `is_day` flag is driven by the snapshot's `day_phase`
/// instead of being a static default. Falls through to the existing
/// `is_day=true` default when no climate frame has been observed yet so
/// pre-snapshot behaviour is preserved.
fn sync_presentation_from_climate(
    scene: Res<LiveStreamScene>,
    mut presentation: ResMut<ScenePresentation>,
) {
    let Some((snap, _)) = latest_climate(&scene) else {
        return;
    };
    presentation.is_day = civ_bevy_ref::presentation_day_factor_from_climate(snap.day_phase) > 0.5;
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    spawn_default_scene(&mut commands);
    commands.insert_resource(default_stream_meshes(&mut meshes));
    // FR-CLIENT-render: parallel to `LiveStreamMeshes`, insert the shared
    // water-surface quad + tinted material handles so the streamed world
    // snapshot can drive water companions on every voxel delta.
    commands.insert_resource(default_water_meshes(&mut meshes, &mut materials));
    let ws_client = WsClient::spawn_with_config(resolve_live_ws_url(), WsClientConfig::default());
    let rpc_sender = ws_client.rpc_sender();
    commands.insert_resource(DiplomacyBridge::new(rpc_sender.clone()));
    commands.insert_resource(ServerBridge::new(rpc_sender));
    commands.insert_resource(LiveBridge { client: ws_client });

    let text = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(8.0),
                left: Val::Px(8.0),
                ..default()
            },
            Text::new(LiveHudSnapshot::default().format_overlay()),
            TextFont::from_font_size(16.0),
            TextColor(Color::srgb(0.9, 0.92, 0.95)),
            HudText,
        ))
        .id();
    commands.insert_resource(HudState {
        snapshot: LiveHudSnapshot::default(),
        text,
    });

    let panel = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(8.0),
                right: Val::Px(8.0),
                width: Val::Px(MINIMAP_SIZE),
                height: Val::Px(MINIMAP_SIZE),
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.03, 0.06, 0.11, 0.88)),
            BorderColor::all(Color::srgba(0.35, 0.42, 0.52, 0.65)),
            MinimapPanel,
            MinimapRoot,
            Interaction::default(),
            RelativeCursorPosition::default(),
        ))
        .id();

    let dots = commands
        .spawn((
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                position_type: PositionType::Relative,
                ..default()
            },
            MinimapDots,
            FocusPolicy::Pass,
        ))
        .id();
    commands.entity(panel).add_child(dots);

    let camera_dot = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: Val::Px(MINIMAP_DOT + 2.0),
                height: Val::Px(MINIMAP_DOT + 2.0),
                border_radius: BorderRadius::MAX,
                ..default()
            },
            BackgroundColor(LIVE_MINIMAP_CAMERA_COLOR),
            FocusPolicy::Pass,
            MinimapCameraDot,
        ))
        .id();
    commands.entity(panel).add_child(camera_dot);

    commands.insert_resource(MinimapUi { dots, camera_dot });
    commands.insert_resource(MinimapCache::default());
}

fn debug_render_input(keys: Res<ButtonInput<KeyCode>>, mut debug: ResMut<DebugRender>) {
    if keys.just_pressed(KeyCode::F3) {
        debug.toggle_wireframe();
    }
}

fn action_pressed(
    #[cfg(feature = "egui")] settings: Option<&GameSettings>,
    action: &str,
    default: KeyBinding,
    keys: &ButtonInput<KeyCode>,
    mouse_buttons: &ButtonInput<MouseButton>,
) -> bool {
    #[cfg(feature = "egui")]
    {
        settings
            .and_then(|s| s.key_for(action))
            .unwrap_or(default)
            .is_pressed(keys, mouse_buttons)
    }
    #[cfg(not(feature = "egui"))]
    {
        default.is_pressed(keys, mouse_buttons)
    }
}

fn sync_chunk_debug_render(
    debug: Res<DebugRender>,
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    chunks: Query<
        (
            Entity,
            &MeshMaterial3d<StandardMaterial>,
            Option<&LiveChunkFade>,
        ),
        With<LiveChunkTag>,
    >,
) {
    if !debug.is_changed() {
        return;
    }

    for (entity, material, fade) in &chunks {
        if debug.wireframe {
            commands.entity(entity).insert((
                Wireframe,
                WireframeColor {
                    color: CHUNK_WIREFRAME_LINE_COLOR,
                },
            ));
        } else {
            commands
                .entity(entity)
                .remove::<Wireframe>()
                .remove::<WireframeColor>();
        }

        if let Some(material) = materials.get_mut(&material.0) {
            let fade_elapsed = fade.map(|state| state.elapsed);
            apply_chunk_material(material, CHUNK_BASE_COLOR, debug.wireframe, fade_elapsed);
        }
    }
}

fn apply_live_frames(
    mut commands: Commands,
    bridge: Res<LiveBridge>,
    mut scene: ResMut<LiveStreamScene>,
    mut hud: ResMut<HudState>,
    orbit: Res<OrbitCamera>,
    debug: Res<DebugRender>,
    assets: Res<LiveStreamMeshes>,
    water_meshes: Res<LiveWaterMeshes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut feed: ResMut<EventFeed>,
    gpu_quality: Res<civ_bevy_ref::frame_budget::GpuQualityMode>,
) {
    let resets = bridge.client.poll_scene_resets();
    if let Some(reset) = resets.last() {
        for (_id, entity) in scene.chunks.drain() {
            commands.entity(entity).despawn();
        }
        hud.snapshot.tick = Some(reset.tick);
    }
    let frames = bridge.client.poll();
    if !frames.is_empty() {
        hud.snapshot.connected = true;
    }

    let target = orbit.as_target();
    let eye = target.orbit_position();
    let quality = *gpu_quality;
    let culling = StreamCulling {
        eye,
        max_distance: civ_bevy_ref::frame_budget::scaled_cull_distance(orbit.distance, quality),
        gpu_quality: quality,
    };
    let wireframe_color = debug.wireframe.then_some(CHUNK_WIREFRAME_LINE_COLOR);

    for frame in frames {
        hud.snapshot.tick = Some(frame.tick());
        match frame {
            Frame3d::VoxelDelta(delta) => {
                apply_voxel_delta_frame(
                    &mut commands,
                    &mut scene,
                    &mut meshes,
                    &mut materials,
                    culling,
                    debug.as_ref(),
                    &delta,
                    wireframe_color,
                );
                // FR-CLIENT-render: pair the chunk-mesh update with a
                // water-surface companion update so the streamed water
                // plane tracks the chunk's voxel composition on every
                // delta (re-uses the same borrowed payload + culling eye).
                apply_water_deltas_for_frame(
                    &mut commands,
                    &mut scene,
                    water_meshes.as_ref(),
                    culling.eye,
                    culling.max_distance,
                    &delta,
                );
            }
            Frame3d::AgentAppearance(agents) => {
                // FR-CLIENT-render: pass the camera eye so far-away agents
                // get a distance-LOD scale attenuation (otherwise they punch
                // through the terrain near the horizon).
                apply_agent_appearance_frame_with_labels_and_eye(
                    &mut commands,
                    &mut scene,
                    &mut materials,
                    assets.as_ref(),
                    agents,
                    AgentLabelConfig { enabled: true },
                    Some(eye),
                );
            }
            Frame3d::BuildingDiff(building) => apply_building_diff_frame(
                &mut commands,
                &mut scene,
                &mut materials,
                assets.as_ref(),
                building,
            ),
            Frame3d::CivilianState(civilian) => apply_civilian_state_frame(&mut scene, civilian),
            Frame3d::FactionState(faction) => apply_faction_state_frame(&mut scene, faction),
            Frame3d::EventFeed(ref event_frame) => {
                for msg in &event_frame.events {
                    debug!(
                        "event feed (tick {}): {}",
                        event_frame.tick,
                        format_event_feed_message(msg),
                    );
                }
                push_event_feed_to_hud_summary(&mut hud.snapshot, event_frame);
                apply_event_feed_frame(&mut feed, event_frame.clone());
            }
            // FR-CLIENT-render: route the streamed climate frame into the
            // live scene (was previously dropped). Downstream sky/sun/
            // ambient systems consume it via `latest_climate(&scene)`.
            Frame3d::Climate(climate) => apply_climate_frame(&mut scene, climate),
        }
    }
}

fn orbit_camera_input(
    time: Res<Time>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut motion_events: MessageReader<MouseMotion>,
    mut scroll_events: MessageReader<MouseWheel>,
    #[cfg(feature = "egui")] settings: Option<Res<GameSettings>>,
    mut orbit: ResMut<OrbitCamera>,
    minimap: Query<&Interaction, With<MinimapPanel>>,
    #[cfg(feature = "egui")] mut egui_contexts: Query<&mut bevy_egui::EguiContext>,
) {
    #[cfg(feature = "egui")]
    {
        let mut wants_pointer = false;
        let mut wants_keyboard = false;
        for mut egui_ctx in egui_contexts.iter_mut() {
            let ctx = egui_ctx.get_mut();
            wants_pointer |= ctx.wants_pointer_input() || ctx.is_pointer_over_area();
            wants_keyboard |= ctx.wants_keyboard_input();
        }
        if wants_pointer {
            motion_events.clear();
            scroll_events.clear();
        }
        if wants_keyboard {
            return;
        }
    }
    let minimap_active = minimap
        .single()
        .map(|interaction| *interaction != Interaction::None)
        .unwrap_or(false);

    let configured_rotate = {
        #[cfg(feature = "egui")]
        {
            settings
                .as_deref()
                .and_then(|s| s.key_for(civ_bevy_ref::settings_ui::ACTION_CAMERA_ROTATE))
                .unwrap_or(KeyBinding::Mouse(MouseButton::Right))
        }
        #[cfg(not(feature = "egui"))]
        {
            KeyBinding::Mouse(MouseButton::Right)
        }
    };
    let rotate_pressed = civ_bevy_ref::camera::orbit_gesture(
        configured_rotate,
        &keys,
        &mouse_buttons,
    );

    if rotate_pressed && !minimap_active {
        for event in motion_events.read() {
            orbit.azimuth -= event.delta.x * ORBIT_DRAG_SENSITIVITY;
            orbit.elevation = (orbit.elevation - event.delta.y * ORBIT_DRAG_SENSITIVITY).clamp(
                MIN_ORBIT_ELEVATION,
                std::f32::consts::FRAC_PI_2 - MIN_ORBIT_ELEVATION,
            );
        }
    } else {
        motion_events.clear();
    }

    for event in scroll_events.read() {
        let scroll = match event.unit {
            MouseScrollUnit::Line => event.y,
            MouseScrollUnit::Pixel => event.y * 0.05,
        };
        orbit.adjust_distance(-scroll * ORBIT_SCROLL_SENSITIVITY);
    }

    let reset_pressed = {
        #[cfg(feature = "egui")]
        {
            settings
                .as_ref()
                .and_then(|s| s.key_for(civ_bevy_ref::settings_ui::ACTION_CAMERA_RESET))
                .unwrap_or(KeyBinding::Key(KeyCode::Home))
                .is_just_pressed(&keys, &mouse_buttons)
        }
        #[cfg(not(feature = "egui"))]
        {
            keys.just_pressed(KeyCode::Home)
        }
    };
    if reset_pressed {
        orbit.reset();
    }

    let zoom_in = {
        #[cfg(feature = "egui")]
        {
            settings
                .as_ref()
                .and_then(|s| s.key_for(civ_bevy_ref::settings_ui::ACTION_CAMERA_ZOOM_IN))
                .unwrap_or(KeyBinding::Key(KeyCode::NumpadAdd))
                .is_just_pressed(&keys, &mouse_buttons)
        }
        #[cfg(not(feature = "egui"))]
        {
            keys.just_pressed(KeyCode::NumpadAdd)
                || keys.just_pressed(KeyCode::BracketLeft)
        }
    };
    let zoom_out = {
        #[cfg(feature = "egui")]
        {
            settings
                .as_ref()
                .and_then(|s| s.key_for(civ_bevy_ref::settings_ui::ACTION_CAMERA_ZOOM_OUT))
                .unwrap_or(KeyBinding::Key(KeyCode::Minus))
                .is_just_pressed(&keys, &mouse_buttons)
        }
        #[cfg(not(feature = "egui"))]
        {
            keys.just_pressed(KeyCode::Minus)
                || keys.just_pressed(KeyCode::NumpadSubtract)
                || keys.just_pressed(KeyCode::BracketRight)
        }
    };
    if zoom_in {
        orbit.adjust_distance(-ORBIT_KEYBOARD_DISTANCE_STEP);
    }
    if zoom_out {
        orbit.adjust_distance(ORBIT_KEYBOARD_DISTANCE_STEP);
    }

    let pan = ORBIT_PAN_SPEED * time.delta_secs();
    let raise = ORBIT_RAISE_SPEED * time.delta_secs();
    let yaw_step = ORBIT_YAW_SPEED * time.delta_secs();
    let mut right = 0.0;
    let mut forward = 0.0;
    let pan_pressed = |action: &str, fallback: KeyCode| -> bool {
        #[cfg(feature = "egui")]
        {
            settings
                .as_ref()
                .and_then(|s| s.key_for(action))
                .unwrap_or(KeyBinding::Key(fallback))
                .is_pressed(&keys, &mouse_buttons)
        }
        #[cfg(not(feature = "egui"))]
        {
            keys.pressed(fallback)
        }
    };

    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_MOVE_FORWARD,
        KeyCode::KeyW,
    ) {
        forward += pan;
    }
    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_MOVE_BACKWARD,
        KeyCode::KeyS,
    ) {
        forward -= pan;
    }
    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_MOVE_LEFT,
        KeyCode::KeyA,
    ) {
        right -= pan;
    }
    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_MOVE_RIGHT,
        KeyCode::KeyD,
    ) {
        right += pan;
    }
    if right != 0.0 || forward != 0.0 {
        orbit.pan_centre(right, forward);
    }

    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_RAISE,
        KeyCode::KeyR,
    ) {
        orbit.raise_centre(raise);
    }
    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_LOWER,
        KeyCode::KeyF,
    ) {
        orbit.raise_centre(-raise);
    }
    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_ORBIT_LEFT,
        KeyCode::KeyQ,
    ) {
        orbit.azimuth += yaw_step;
    }
    if pan_pressed(
        civ_bevy_ref::settings_ui::ACTION_CAMERA_ORBIT_RIGHT,
        KeyCode::KeyE,
    ) {
        orbit.azimuth -= yaw_step;
    }
}

fn update_orbit_camera_transform(
    orbit: Res<OrbitCamera>,
    mut cameras: Query<&mut Transform, With<Camera3d>>,
) {
    let target = orbit.as_target();
    let eye = target.orbit_position();
    let centre = Vec3::from_array(target.centre);

    for mut transform in &mut cameras {
        *transform = Transform::from_xyz(eye[0], eye[1], eye[2]).looking_at(centre, Vec3::Y);
    }
}

fn update_hud(
    time: Res<Time>,
    selection: Res<LiveSelection>,
    mut hud: ResMut<HudState>,
    mut text: Query<&mut Text, With<HudText>>,
) {
    let fps = 1.0 / time.delta_secs();
    hud.snapshot.fps = if hud.snapshot.fps <= 0.0 {
        fps
    } else {
        hud.snapshot.fps * 0.9 + fps * 0.1
    };
    hud.snapshot.selected_live = selection.0;

    let Ok(mut text) = text.get_mut(hud.text) else {
        return;
    };
    *text = Text::new(hud.snapshot.format_overlay());
}

fn inset_minimap_uv_from_cursor(normalized: Vec2) -> [f32; 2] {
    let px = normalized.x * MINIMAP_SIZE;
    let py = normalized.y * MINIMAP_SIZE;
    let plot_origin = MINIMAP_INSET;
    let plot_size = MINIMAP_SIZE - MINIMAP_INSET * 2.0 - MINIMAP_DOT;
    let span = plot_size.max(f32::EPSILON);
    [
        ((px - plot_origin) / span).clamp(0.0, 1.0),
        ((py - plot_origin) / span).clamp(0.0, 1.0),
    ]
}

fn update_minimap(
    mut commands: Commands,
    scene: Res<LiveStreamScene>,
    focus: Res<LiveSceneFocus>,
    minimap: Res<MinimapUi>,
    orbit: Res<OrbitCamera>,
    hud: Res<HudState>,
    mut cache: ResMut<MinimapCache>,
    children: Query<&Children>,
    mut camera_dot: Query<&mut Node, With<MinimapCameraDot>>,
    agents: Query<&Transform, With<LiveAgentTag>>,
    agents_changed: Query<&Transform, (With<LiveAgentTag>, Changed<Transform>)>,
    buildings: Query<&Transform, With<LiveBuildingTag>>,
    buildings_changed: Query<&Transform, (With<LiveBuildingTag>, Changed<Transform>)>,
    graph_parcels: Query<&Transform, With<LiveGraphParcelTag>>,
    graph_parcels_changed: Query<&Transform, (With<LiveGraphParcelTag>, Changed<Transform>)>,
) {
    let chunk_signature = minimap_chunk_signature(scene.chunks.keys().copied());
    let chunks_changed = chunk_signature != cache.chunk_signature;
    let keys = if chunks_changed {
        let mut keys: Vec<u64> = scene.chunks.keys().copied().collect();
        keys.sort_unstable();
        Cow::Owned(keys)
    } else {
        Cow::Borrowed(cache.chunk_keys.as_slice())
    };
    let agent_count = scene.agents.len();
    let building_count = scene.buildings.len();
    let graph_count = scene.graph_parcels.len();
    let transforms_changed = !agents_changed.is_empty()
        || !buildings_changed.is_empty()
        || !graph_parcels_changed.is_empty();
    let use_focus_bounds = hud.snapshot.connected && live_stream_has_content(&scene);
    let focus_snapshot = use_focus_bounds.then_some(*focus);
    let focused_chunk = hud.snapshot.focused_chunk;
    let building_provenance = scene.building_provenance;
    let new_bounds = minimap_bounds_from_keys(&keys);

    let camera_uv = if let Some(focus) = focus_snapshot {
        Some(MinimapFocusRect {
            centre_x: focus.centre.x,
            centre_z: focus.centre.z,
            half_extent: focus.half_extent,
        })
        .map(|focus_rect| focus_rect.world_to_uv(orbit.centre[0], orbit.centre[2]))
    } else {
        new_bounds.map(|bounds| world_minimap_uv(orbit.centre[0], orbit.centre[2], bounds))
    };

    if let Ok(mut node) = camera_dot.get_mut(minimap.camera_dot) {
        if let Some(uv) = camera_uv {
            let (left, top) = MINIMAP_HUD_LAYOUT.dot_origin(uv, MINIMAP_DOT + 2.0);
            node.left = Val::Px(left);
            node.top = Val::Px(top);
            node.display = Display::Flex;
        } else {
            node.display = Display::None;
        }
    }

    if !chunks_changed
        && agent_count == cache.agent_count
        && building_count == cache.building_count
        && graph_count == cache.graph_count
        && use_focus_bounds == cache.use_focus_bounds
        && focus_snapshot == cache.focus
        && focused_chunk == cache.focused_chunk
        && cache.building_provenance == Some(building_provenance)
        && !transforms_changed
    {
        return;
    }

    if chunks_changed {
        cache.chunk_keys = keys.into_owned();
        cache.chunk_signature = chunk_signature;
    }
    cache.agent_count = agent_count;
    cache.building_count = building_count;
    cache.graph_count = graph_count;
    cache.use_focus_bounds = use_focus_bounds;
    cache.focus = focus_snapshot;
    cache.focused_chunk = focused_chunk;
    cache.building_provenance = Some(building_provenance);
    cache.bounds = new_bounds;

    for child in children
        .get(minimap.dots)
        .into_iter()
        .flat_map(|c| c.iter())
    {
        commands.entity(child).despawn();
    }

    let keys = cache.chunk_keys.as_slice();
    let building_dot = live_building_dot_color(building_provenance);
    let focused = focused_chunk;

    commands.entity(minimap.dots).with_children(|parent| {
        if let Some(focus) = focus_snapshot {
            let focus_rect = MinimapFocusRect {
                centre_x: focus.centre.x,
                centre_z: focus.centre.z,
                half_extent: focus.half_extent,
            };

            for &raw in keys.iter() {
                let (x, z) = chunk_centre_world_xz(ChunkId(raw), LIVE_CHUNK_EDGE);
                let uv = focus_rect.world_to_uv(x, z);
                let dot_color = if focused.map(|id| id.0 == raw).unwrap_or(false) {
                    LIVE_MINIMAP_CHUNK_FOCUSED_COLOR
                } else {
                    LIVE_MINIMAP_CHUNK_LOADED_COLOR
                };
                spawn_minimap_dot(
                    parent,
                    MINIMAP_HUD_LAYOUT,
                    uv,
                    MINIMAP_DOT,
                    dot_color,
                    false,
                );
            }

            for transform in &agents {
                let uv = focus_rect.world_to_uv(transform.translation.x, transform.translation.z);
                spawn_minimap_dot(
                    parent,
                    MINIMAP_HUD_LAYOUT,
                    uv,
                    LIVE_MINIMAP_DOT,
                    LIVE_MINIMAP_AGENT_COLOR,
                    false,
                );
            }

            for transform in &buildings {
                let uv = focus_rect.world_to_uv(transform.translation.x, transform.translation.z);
                spawn_minimap_dot(
                    parent,
                    MINIMAP_HUD_LAYOUT,
                    uv,
                    LIVE_MINIMAP_DOT,
                    building_dot,
                    false,
                );
            }

            for transform in &graph_parcels {
                let uv = focus_rect.world_to_uv(transform.translation.x, transform.translation.z);
                spawn_minimap_dot(
                    parent,
                    MINIMAP_HUD_LAYOUT,
                    uv,
                    LIVE_MINIMAP_DOT * LIVE_MINIMAP_GRAPH_DOT_SCALE,
                    building_dot,
                    false,
                );
            }

            return;
        }

        let Some(bounds) = cache.bounds else {
            return;
        };

        for &raw in keys.iter() {
            let uv = chunk_to_minimap_uv(ChunkId(raw), bounds);
            let dot_color = if focused.map(|id| id.0 == raw).unwrap_or(false) {
                LIVE_MINIMAP_CHUNK_FOCUSED_COLOR
            } else {
                LIVE_MINIMAP_CHUNK_LOADED_COLOR
            };
            spawn_minimap_dot(
                parent,
                MINIMAP_HUD_LAYOUT,
                uv,
                MINIMAP_DOT,
                dot_color,
                false,
            );
        }

        for transform in &agents {
            let uv = world_minimap_uv(transform.translation.x, transform.translation.z, bounds);
            spawn_minimap_dot(
                parent,
                MINIMAP_HUD_LAYOUT,
                uv,
                LIVE_MINIMAP_DOT,
                LIVE_MINIMAP_AGENT_COLOR,
                false,
            );
        }

        for transform in &buildings {
            let uv = world_minimap_uv(transform.translation.x, transform.translation.z, bounds);
            spawn_minimap_dot(
                parent,
                MINIMAP_HUD_LAYOUT,
                uv,
                LIVE_MINIMAP_DOT,
                building_dot,
                false,
            );
        }

        for transform in &graph_parcels {
            let uv = world_minimap_uv(transform.translation.x, transform.translation.z, bounds);
            spawn_minimap_dot(
                parent,
                MINIMAP_HUD_LAYOUT,
                uv,
                LIVE_MINIMAP_DOT * LIVE_MINIMAP_GRAPH_DOT_SCALE,
                building_dot,
                false,
            );
        }
    });
}

fn minimap_click_focus(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    #[cfg(feature = "egui")] settings: Option<Res<GameSettings>>,
    panels: Query<(&Interaction, &RelativeCursorPosition), With<MinimapPanel>>,
    cache: Res<MinimapCache>,
    scene: Res<LiveStreamScene>,
    mut orbit: ResMut<OrbitCamera>,
    mut hud: ResMut<HudState>,
    mut popup: ResMut<MinimapPopup>,
    bridge: Res<LiveBridge>,
) {
    let select_pressed = action_pressed(
        #[cfg(feature = "egui")]
        settings.as_deref(),
        civ_bevy_ref::settings_ui::ACTION_SELECT_OR_PICK,
        KeyBinding::Mouse(MouseButton::Left),
        &keys,
        &mouse,
    );
    if !select_pressed {
        // Right-click: open inspect popup
        if mouse.just_pressed(MouseButton::Right) {
            if let Ok((interaction, cursor)) = panels.single() {
                if *interaction != Interaction::None {
                    if let Some(normalized) = cursor.normalized {
                        let uv = inset_minimap_uv_from_cursor(normalized);
                        let (tx, ty) = if cache.use_focus_bounds {
                            if let Some(focus) = cache.focus {
                                let (x, z) = minimap_uv_to_world_xz(Vec2::new(uv[0], uv[1]), focus);
                                (x as i32, z as i32)
                            } else {
                                (0, 0)
                            }
                        } else if let Some(bounds) = cache.bounds {
                            let (cx, cz) = minimap_uv_to_chunk_grid(
                                inset_minimap_uv_from_cursor(normalized),
                                bounds,
                            );
                            (cx, cz)
                        } else {
                            (0, 0)
                        };
                        popup.pending = Some((tx, ty));
                    }
                }
            }
            return;
        }
        // Suppress unused warning — bridge is available for future left-click RPCs.
        let _ = &bridge;

        if !mouse.just_pressed(MouseButton::Left) {
            return;
        }
    }

    let Ok((interaction, cursor)) = panels.single() else {
        return;
    };
    if *interaction == Interaction::None || cursor.normalized.is_none() {
        return;
    }

    let Some(normalized) = cursor.normalized else {
        return;
    };

    if cache.use_focus_bounds {
        let Some(focus) = cache.focus else {
            return;
        };
        let uv = inset_minimap_uv_from_cursor(normalized);
        let (x, z) = minimap_uv_to_world_xz(Vec2::new(uv[0], uv[1]), focus);
        orbit.centre[0] = x;
        orbit.centre[2] = z;

        let cx = (x / LIVE_CHUNK_EDGE as f32).floor() as i32;
        let cz = (z / LIVE_CHUNK_EDGE as f32).floor() as i32;
        let preferred_cy = (orbit.centre[1] / LIVE_CHUNK_EDGE as f32).floor() as i32;
        let loaded: Vec<u64> = scene.chunks.keys().copied().collect();
        hud.snapshot.focused_chunk = Some(focused_chunk_at_grid(cx, cz, preferred_cy, &loaded));
        return;
    }

    let Some(bounds) = cache.bounds else {
        return;
    };

    let (cx, cz) = minimap_uv_to_chunk_grid(inset_minimap_uv_from_cursor(normalized), bounds);
    orbit.centre[0] = (cx as f32 + 0.5) * LIVE_CHUNK_EDGE as f32;
    orbit.centre[2] = (cz as f32 + 0.5) * LIVE_CHUNK_EDGE as f32;

    let preferred_cy = (orbit.centre[1] / LIVE_CHUNK_EDGE as f32).floor() as i32;
    let loaded: Vec<u64> = scene.chunks.keys().copied().collect();
    hud.snapshot.focused_chunk = Some(focused_chunk_at_grid(cx, cz, preferred_cy, &loaded));
}

fn viewport_chunk_raycast(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    #[cfg(feature = "egui")] settings: Option<Res<GameSettings>>,
    windows: Query<&Window>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    minimap: Query<&Interaction, With<MinimapPanel>>,
    _orbit: Res<OrbitCamera>,
    mut hud: ResMut<HudState>,
) {
    let select_pressed = action_pressed(
        #[cfg(feature = "egui")]
        settings.as_deref(),
        civ_bevy_ref::settings_ui::ACTION_SELECT_OR_PICK,
        KeyBinding::Mouse(MouseButton::Left),
        &keys,
        &mouse,
    );
    if !select_pressed {
        return;
    }

    let minimap_active = minimap
        .single()
        .map(|interaction| *interaction != Interaction::None)
        .unwrap_or(false);
    if minimap_active {
        return;
    }

    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let Ok((camera, transform)) = cameras.single() else {
        return;
    };
    let Ok(ray) = camera.viewport_to_world(transform, cursor) else {
        return;
    };

    let origin = ray.origin.to_array();
    let direction = ray.direction.to_array();
    if let Some(chunk) = chunk_raycast_terrain(origin, direction, VOXEL_CHUNK_EDGE) {
        hud.snapshot.focused_chunk = Some(chunk);
    }
}

fn update_chunk_fade(
    time: Res<Time>,
    debug: Res<DebugRender>,
    mut commands: Commands,
    mut fades: Query<(
        Entity,
        &mut LiveChunkFade,
        &MeshMaterial3d<StandardMaterial>,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if debug.wireframe {
        return;
    }

    for (entity, mut fade, material) in fades.iter_mut() {
        fade.elapsed += time.delta_secs();
        if let Some(material) = materials.get_mut(&material.0) {
            apply_chunk_material(material, fade.base_rgb, false, Some(fade.elapsed));
        }
        if chunk_fade_complete(fade.elapsed) {
            commands.entity(entity).remove::<LiveChunkFade>();
        }
    }
}

fn minimap_popup_ui(
    mut contexts: EguiContexts,
    mut popup: ResMut<MinimapPopup>,
    bridge: Res<LiveBridge>,
    mut orbit: ResMut<OrbitCamera>,
    mut hud: ResMut<HudState>,
    scene: Res<LiveStreamScene>,
) {
    let Some((tx, ty)) = popup.pending else {
        return;
    };
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };
    egui::Window::new("Tile Actions")
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(format!("Tile ({tx}, {ty})"));
            if ui.button("Inspect tile").clicked() {
                let json = format!(
                    r#"{{"jsonrpc":"2.0","id":1,"method":"sim.inspect_tile","params":{{"x":{tx},"y":{ty}}}}}"#
                );
                bridge.client.send_rpc_raw(json);
                popup.pending = None;
            }
            if ui.button("Center camera").clicked() {
                orbit.centre[0] = tx as f32;
                orbit.centre[2] = ty as f32;
                let preferred_cy = (orbit.centre[1] / LIVE_CHUNK_EDGE as f32).floor() as i32;
                let loaded: Vec<u64> = scene.chunks.keys().copied().collect();
                hud.snapshot.focused_chunk = Some(focused_chunk_at_grid(
                    tx / LIVE_CHUNK_EDGE as i32,
                    ty / LIVE_CHUNK_EDGE as i32,
                    preferred_cy,
                    &loaded,
                ));
                popup.pending = None;
            }
            if ui.button("Cancel").clicked() {
                popup.pending = None;
            }
        });
}

fn poll_emergence(
    time: Res<Time>,
    bridge: Res<LiveBridge>,
    mut timer: ResMut<EmergencePollTimer>,
    mut hud: ResMut<HudState>,
    speed: Res<SimSpeedState>,
    mut emergence_res: ResMut<EmergenceHudData>,
) {
    hud.snapshot.speed_multiplier = speed.multiplier;
    // Apply any parsed emergence responses received from the server.
    for em in bridge.client.poll_emergence() {
        let em_clone = em.clone();
        hud.snapshot.emergence = Some(em_clone.clone());
        *emergence_res = em_clone;
        hud.snapshot.emergence = Some(em);
    }
    timer.0 += time.delta_secs();
    if timer.0 < 10.0 {
        return;
    }
    timer.0 = 0.0;
    let json = r#"{"jsonrpc":"2.0","id":3,"method":"emergence.metrics","params":null}"#.to_string();
    bridge.client.send_rpc_raw(json);
}

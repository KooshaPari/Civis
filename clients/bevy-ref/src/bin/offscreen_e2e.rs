//! Machine-grade offscreen GPU E2E harness for the Bevy reference client.
//!
//! Runs on the host GPU with no primary window, no Winit plugin,
//! no OS cursor movement and no focus changes. A render target image is created
//! explicitly and captured via Bevy's `ScreenshotCaptured` readback event; the
//! real rendered pixels are checked for sky/terrain variance. Synthetic
//! `ButtonInput` resources then drive the production terraform, hydrology and
//! direct-control systems through their public plugins.

use std::collections::HashSet;
use std::time::Duration;

use bevy::app::{App, AppExit};
use bevy::asset::{Assets, Handle};
use bevy::camera::{Camera, ClearColorConfig, RenderTarget};
use bevy::ecs::message::Messages;
use bevy::image::Image;
use bevy::input::keyboard::KeyCode;
use bevy::input::mouse::{MouseButton, MouseMotion, MouseWheel};
use bevy::input::ButtonInput;
use bevy::light::{DirectionalLight, GlobalAmbientLight};
use bevy::log::LogPlugin;
use bevy::mesh::{Mesh, Mesh3d};
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::window::{ExitCondition, WindowPlugin};
use bevy_egui::EguiPlugin;
use bevy_egui::prelude::EguiGlobalSettings;

use civ_bevy_ref::camera::CameraRig;
use civ_bevy_ref::direct_control::{DirectControlPin, DirectControlPlugin};
use civ_bevy_ref::game_ui::SelectedEntity;
use civ_bevy_ref::hydrology_overlay::{HydrologyEmitter, HydrologyOverlayPlugin};
use civ_bevy_ref::menus::AppState;
use civ_bevy_ref::settings_ui::GameSettings;
use civ_bevy_ref::spawn_tools::{ActiveTool, CursorMarker, PointerOverUi, SpawnTool};
use civ_bevy_ref::terraform_brush::{
    BrushFalloff, BrushOp, BrushSettings, BrushShape, TerraformBrushPlugin,
};
use civ_bevy_ref::terrain::{self, SandboxTerrain, SandboxTerrainKind};
use civ_bevy_ref::tool_categories::{ActiveSubTool, SubTool};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const WARMUP_FRAMES: u32 = 12;
const CAPTURE_DEADLINE: u32 = 40;
const MAX_FRAMES: u32 = 220;
const CLEAR_COLOR: Color = Color::LinearRgba(bevy::color::LinearRgba {
    red: 0.45,
    green: 0.62,
    blue: 0.88,
    alpha: 1.0,
});
const CENTER: Vec3 = Vec3::ZERO;

#[derive(Resource, Default)]
struct CapturedFrame {
    data: Option<Vec<u8>>,
    width: u32,
    height: u32,
}

#[derive(Resource)]
struct OffscreenTarget(Handle<Image>);

#[derive(Resource, Default, Clone, Copy)]
struct SyntheticInput {
    mouse_press: Option<MouseButton>,
    key_press: Option<KeyCode>,
}

#[derive(Resource)]
struct Driver {
    stage: Stage,
    frames: u32,
    stage_frames: u32,
    screenshot_requested: bool,
    baseline_height: f32,
    raised_height: f32,
    lowered_height: f32,
    emitter_entity: Option<Entity>,
    initial_water_y: f32,
    final_water_y: f32,
    pinned_entity: Option<Entity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Warmup,
    Capture,
    TerraformRaise,
    TerraformLower,
    HydrologySpawn,
    HydrologyTicks,
    DirectControlPin,
    DirectControlRelease,
    Done,
}

impl Driver {
    fn new() -> Self {
        Self {
            stage: Stage::Warmup,
            frames: 0,
            stage_frames: 0,
            screenshot_requested: false,
            baseline_height: 0.0,
            raised_height: 0.0,
            lowered_height: 0.0,
            emitter_entity: None,
            initial_water_y: 0.0,
            final_water_y: 0.0,
            pinned_entity: None,
        }
    }

    fn fail(&self, reason: &str) -> ! {
        panic!(
            "offscreen_e2e FAILED at frame {} stage {:?}: {reason}",
            self.frames, self.stage
        );
    }

    fn transition(&mut self, stage: Stage) {
        self.stage = stage;
        self.stage_frames = 0;
    }
}

fn press_mouse(world: &mut World, button: MouseButton) {
    let mut synthetic = world.resource_mut::<SyntheticInput>();
    synthetic.mouse_press = Some(button);
    synthetic.key_press = None;
}

fn press_key(world: &mut World, key: KeyCode) {
    let mut synthetic = world.resource_mut::<SyntheticInput>();
    synthetic.key_press = Some(key);
    synthetic.mouse_press = None;
}

fn release_inputs(world: &mut World) {
    let mut synthetic = world.resource_mut::<SyntheticInput>();
    synthetic.mouse_press = None;
    synthetic.key_press = None;
}

/// Apply synthetic input in `PreUpdate` after `InputSystems` resets `ButtonInput`,
/// so production `Update` systems observe a real `just_pressed` edge this frame.
fn apply_synthetic_input(world: &mut World) {
    let synthetic = *world.resource::<SyntheticInput>();
    {
        let mut mouse = world.resource_mut::<ButtonInput<MouseButton>>();
        mouse.reset_all();
        if let Some(button) = synthetic.mouse_press {
            mouse.press(button);
        }
    }
    {
        let mut keys = world.resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        if let Some(key) = synthetic.key_press {
            keys.press(key);
        }
    }
}

fn advance_time_first(world: &mut World) {
    let dt = if matches!(
        world.resource::<Driver>().stage,
        Stage::HydrologyTicks
    ) {
        Duration::from_secs_f32(0.8)
    } else {
        Duration::from_secs_f32(1.0 / 60.0)
    };
    *world.resource_mut::<bevy::time::TimeUpdateStrategy>() =
        bevy::time::TimeUpdateStrategy::ManualDuration(dt);
}

fn center_height() -> f32 {
    let field = terrain::snapshot_active_field();
    let (cx, cz) = field.world_to_cell(CENTER.x, CENTER.z).expect("center cell");
    field.height_at(cx, cz)
}

#[derive(Debug)]
struct FrameMetrics {
    min_lum: f64,
    max_lum: f64,
    mean_lum: f64,
    stddev: f64,
    distinct_colors: usize,
    terrain_fraction: f64,
}

fn analyze_frame(data: &[u8], width: u32, height: u32) -> FrameMetrics {
    let row_bytes = (width * 4) as usize;
    // wgpu::COPY_BYTES_PER_ROW_ALIGNMENT is 256.
    let stride = row_bytes.div_ceil(256) * 256;
    // `Readback::texture` copies the texture with wgpu's 256-byte row alignment;
    // Rgba8UnormSrgb at 640px wide is 2560 bytes per row (already aligned), but
    // handle the general case so non-aligned widths do not misread pixels.
    let expected = stride * height as usize;
    assert_eq!(data.len(), expected, "RGBA8 readback size mismatch");
    let Color::LinearRgba(linear) = CLEAR_COLOR else {
        unreachable!()
    };
    let srgb = |c: f32| {
        if c <= 0.0031308 {
            (c * 12.92).clamp(0.0, 1.0)
        } else {
            (1.055 * c.powf(1.0 / 2.4) - 0.055).clamp(0.0, 1.0)
        }
    };
    let clear = [
        (srgb(linear.red) * 255.0).round() as u8,
        (srgb(linear.green) * 255.0).round() as u8,
        (srgb(linear.blue) * 255.0).round() as u8,
    ];
    let mut min_lum = 255.0_f64;
    let mut max_lum = 0.0_f64;
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut distinct = HashSet::new();
    let mut terrain_pixels = 0usize;
    let pixels = (width * height) as usize;

    let rows = data.chunks_exact(stride).take(height as usize);
    for row in rows {
        for px in row[..row_bytes].chunks_exact(4) {
            let px = [px[0], px[1], px[2], 255];
            let lum = 0.2126 * px[0] as f64 + 0.7152 * px[1] as f64 + 0.0722 * px[2] as f64;
            min_lum = min_lum.min(lum);
            max_lum = max_lum.max(lum);
            sum += lum;
            sum_sq += lum * lum;
            distinct.insert((px[0] >> 3, px[1] >> 3, px[2] >> 3));
            let delta = (px[0] as i32 - clear[0] as i32).abs()
                + (px[1] as i32 - clear[1] as i32).abs()
                + (px[2] as i32 - clear[2] as i32).abs();
            if delta > 24 {
                terrain_pixels += 1;
            }
        }
    }
    let mean = sum / pixels as f64;
    let stddev = (sum_sq / pixels as f64 - mean * mean).max(0.0).sqrt();
    FrameMetrics {
        min_lum,
        max_lum,
        mean_lum: mean,
        stddev,
        distinct_colors: distinct.len(),
        terrain_fraction: terrain_pixels as f64 / pixels as f64,
    }
}

fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut img = Image::new_target_texture(WIDTH, HEIGHT, TextureFormat::Rgba8UnormSrgb, None);
    img.texture_descriptor.usage |= TextureUsages::TEXTURE_BINDING
        | TextureUsages::COPY_DST
        | TextureUsages::COPY_SRC
        | TextureUsages::RENDER_ATTACHMENT;
    img.data = None;
    let rt: Handle<Image> = images.add(img);
    commands.insert_resource(OffscreenTarget(rt.clone()));

    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(0.85, 0.9, 1.0),
        brightness: 700.0,
        affects_lightmapped_meshes: true,
    });
    commands.spawn((
        Camera3d::default(),
        Camera {
            output_mode: bevy::camera::CameraOutputMode::Write {
                blend_state: None,
                clear_color: ClearColorConfig::Custom(CLEAR_COLOR),
            },
            clear_color: ClearColorConfig::Custom(CLEAR_COLOR),
            ..default()
        },
        RenderTarget::Image(rt.into()),
        Transform::from_xyz(0.0, 320.0, 320.0).looking_at(Vec3::new(0.0, 40.0, 0.0), Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 3.0,
            ..default()
        },
        Transform::from_xyz(80.0, 140.0, 60.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    let mesh_value = terrain::snapshot_active_field().surface_mesh();
    if let Some(positions) = mesh_value.attribute(Mesh::ATTRIBUTE_POSITION) {
        let count = positions.len();
        assert!(count > 100, "terrain mesh has too few vertices: {count}");
    } else {
        panic!("terrain mesh has no POSITION attribute");
    }

    let mesh = meshes.add(mesh_value);
    commands.spawn((
        bevy::camera::visibility::Visibility::Inherited,
        SandboxTerrain(SandboxTerrainKind::Surface),
        Mesh3d(mesh),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.35, 0.55, 0.30),
            perceptual_roughness: 0.85,
            ..default()
        })),
        Transform::default(),
    ));
}

fn driver_system(world: &mut World) {
    let mut state = world.remove_resource::<Driver>().expect("driver resource");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drive_once(world, &mut state);
    }));
    world.insert_resource(state);
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_once(world: &mut World, driver: &mut Driver) {
    driver.frames += 1;
    driver.stage_frames += 1;
    if driver.frames > MAX_FRAMES {
        driver.fail("exceeded total frame deadline");
    }

    match driver.stage {
        Stage::Warmup => {
            if driver.stage_frames >= WARMUP_FRAMES {
                driver.transition(Stage::Capture);
            }
        }
        Stage::Capture => {
            if !driver.screenshot_requested {
                driver.screenshot_requested = true;
                let target = world.resource::<OffscreenTarget>().0.clone();
                world.spawn(Screenshot::image(target)).observe(
                    |ev: On<ScreenshotCaptured>, mut captured: ResMut<CapturedFrame>| {
                        let image = &ev.image;
                        captured.data = image.data.clone();
                        captured.width = image.width();
                        captured.height = image.height();
                    },
                );
            }
            let captured = world.resource::<CapturedFrame>();
            let frame = captured.data.clone().map(|data| (data, captured.width, captured.height));
            if let Some((data, width, height)) = frame {
                let m = analyze_frame(&data, width, height);
                assert!(m.stddev > 8.0, "GPU frame lacks luminance variance: {m:?}");
                assert!(
                    m.terrain_fraction > 0.05,
                    "GPU frame lacks terrain coverage: {m:?}"
                );
                assert!(
                    m.distinct_colors > 20,
                    "GPU frame lacks distinct colors: {m:?}"
                );
                println!(
                    "[offscreen_e2e] PASS gpu_frame: {}x{} lum_min={:.1} lum_max={:.1} lum_mean={:.1} lum_stddev={:.2} distinct_colors={} terrain_fraction={:.3}",
                    width,
                    height,
                    m.min_lum,
                    m.max_lum,
                    m.mean_lum,
                    m.stddev,
                    m.distinct_colors,
                    m.terrain_fraction
                );
                driver.baseline_height = center_height();
                {
                    let mut active_tool = world.resource_mut::<ActiveTool>();
                    active_tool.tool = SpawnTool::Terraform;
                }
                {
                    let mut active_subtool = world.resource_mut::<ActiveSubTool>();
                    active_subtool.current = SubTool::Raise;
                }
                *world.resource_mut::<BrushSettings>() = BrushSettings {
                    op: BrushOp::Raise,
                    radius: 20.0,
                    strength: 8.0,
                    falloff: BrushFalloff::Hard,
                    shape: BrushShape::Circle,
                    continuous: false,
                    biome_id: 7,
                    ..BrushSettings::default()
                };
                world.resource_mut::<CursorMarker>().position = Some(CENTER);
                world.resource_mut::<PointerOverUi>().0 = false;
                driver.transition(Stage::TerraformRaise);
            } else if driver.stage_frames > CAPTURE_DEADLINE {
                driver.fail("no ScreenshotCaptured readback within deadline");
            }
        }
        Stage::TerraformRaise => {
            press_mouse(world, MouseButton::Left);
            let raised = center_height();
            if raised > driver.baseline_height + 0.5 {
                driver.raised_height = raised;
                release_inputs(world);
                world.resource_mut::<BrushSettings>().op = BrushOp::Lower;
                world.resource_mut::<ActiveSubTool>().current = SubTool::Lower;
                press_mouse(world, MouseButton::Left);
                driver.transition(Stage::TerraformLower);
            } else if driver.stage_frames > 8 {
                driver.fail("Raise did not lift center height");
            }
        }
        Stage::TerraformLower => {
            let lowered = center_height();
            if lowered < driver.raised_height - 0.5 {
                driver.lowered_height = lowered;
                release_inputs(world);
                world.resource_mut::<ActiveSubTool>().current = SubTool::WaterSource;
                press_mouse(world, MouseButton::Left);
                driver.transition(Stage::HydrologySpawn);
            } else if driver.stage_frames > 8 {
                driver.fail("Lower did not carve center height");
            }
        }
        Stage::HydrologySpawn => {
            let emitter = world.query::<&HydrologyEmitter>().single(world).ok();
            if let Some(emitter) = emitter {
                driver.initial_water_y = emitter.water_y;
                driver.emitter_entity = Some(
                    world
                        .query_filtered::<Entity, With<HydrologyEmitter>>()
                        .single(world)
                        .expect("single emitter entity"),
                );
                release_inputs(world);
                driver.transition(Stage::HydrologyTicks);
            } else if driver.stage_frames > 8 {
                driver.fail("WaterSource click did not spawn a HydrologyEmitter");
            }
        }
        Stage::HydrologyTicks => {
            let entity = driver.emitter_entity.expect("emitter entity");
            let water_y = world.get::<HydrologyEmitter>(entity).map(|e| e.water_y);
            if driver.stage_frames >= 6 {
                let final_y = water_y.unwrap_or(f32::NAN);
                if final_y <= driver.initial_water_y {
                    driver.fail("hydrology source water level did not rise");
                }
                driver.final_water_y = final_y;
                release_inputs(world);
                let test_entity = world.spawn(Transform::from_xyz(0.0, 0.0, 0.0)).id();
                world.resource_mut::<SelectedEntity>().entity = Some(test_entity);
                driver.pinned_entity = Some(test_entity);
                press_key(world, KeyCode::F8);
                driver.transition(Stage::DirectControlPin);
            }
        }
        Stage::DirectControlPin => {
            let expected = driver.pinned_entity;
            let pin = *world.resource::<DirectControlPin>();
            if pin.is_active() && pin.entity == expected {
                release_inputs(world);
                press_key(world, KeyCode::Escape);
                driver.transition(Stage::DirectControlRelease);
            } else if driver.stage_frames >= 2 {
                driver.fail("F8 did not pin the selected entity");
            }
        }
        Stage::DirectControlRelease => {
            if driver.stage_frames >= 2 {
                let pin = *world.resource::<DirectControlPin>();
                if pin.is_active() || pin.entity.is_some() {
                    driver.fail("Escape did not release the direct-control pin");
                }
                println!(
                    "[offscreen_e2e] PASS terraform: baseline={:.3} raised={:.3} lowered={:.3}",
                    driver.baseline_height, driver.raised_height, driver.lowered_height
                );
                println!(
                    "[offscreen_e2e] PASS hydrology: water_y={:.3} -> {:.3} (ticks=6)",
                    driver.initial_water_y, driver.final_water_y
                );
                println!(
                    "[offscreen_e2e] PASS direct_control: F8 pinned {:?}, Escape released",
                    driver.pinned_entity
                );
                println!("[offscreen_e2e] PASS ALL stages in {} frames", driver.frames);
                driver.transition(Stage::Done);
                world.write_message(AppExit::Success);
            }
        }
        Stage::Done => {}
    }
}

/// Drive a deterministic sequence of `App::update()` calls and require the
/// driver to reach `Stage::Done`. No wall-clock waiting, so the runner cannot
/// exit early while render/readback work is still in flight.
fn run_deterministic(mut app: App) -> AppExit {
    while app.plugins_state() == bevy::app::PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();
    for _ in 0..MAX_FRAMES {
        app.update();
        if let Some(exit) = app.should_exit() {
            return exit;
        }
    }
    AppExit::error()
}

fn main() {
    terrain::reset_active_field();

    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(bevy::image::ImagePlugin::default_nearest())
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .disable::<bevy::winit::WinitPlugin>()
            .set(LogPlugin {
                level: bevy::log::Level::WARN,
                ..default()
            }),
    )
    .insert_state(AppState::Playing)
    .insert_resource(EguiGlobalSettings {
        auto_create_primary_context: false,
        ..default()
    })
    .add_plugins(EguiPlugin::default())
    .add_plugins((
        TerraformBrushPlugin,
        HydrologyOverlayPlugin,
        DirectControlPlugin,
    ))
    .insert_resource(Time::<()>::default())
    .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_secs_f32(1.0 / 60.0),
    ))
    .insert_resource(ButtonInput::<KeyCode>::default())
    .insert_resource(ButtonInput::<MouseButton>::default())
    .insert_resource(ActiveTool::default())
    .insert_resource(ActiveSubTool::default())
    .insert_resource(CursorMarker::default())
    .insert_resource(PointerOverUi::default())
    .insert_resource(Messages::<MouseMotion>::default())
    .insert_resource(Messages::<MouseWheel>::default())
    .insert_resource(GameSettings::default())
    .init_resource::<CameraRig>()
    .init_resource::<SelectedEntity>()
    .init_resource::<CapturedFrame>()
    .insert_resource(SyntheticInput::default())
    .insert_resource(Driver::new())
    .add_systems(Startup, setup)
    .add_systems(
        bevy::app::First,
        advance_time_first.before(bevy::time::TimeSystems),
    )
    .add_systems(bevy::app::First, driver_system)
    .add_systems(
        bevy::app::PreUpdate,
        apply_synthetic_input.after(bevy::input::InputSystems),
    );

    let exit = run_deterministic(app);
    assert_eq!(exit, AppExit::Success, "offscreen_e2e did not complete all stages");
}

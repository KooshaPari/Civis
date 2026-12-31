use bevy::light::AtmosphereEnvironmentMapLight;
use bevy::pbr::{Atmosphere, AtmosphereSettings, DistanceFog, FogFalloff, ScatteringMedium};
use bevy::prelude::*;
use std::f32::consts::{PI, TAU};

use crate::terrain::{WATER_LEVEL, active_world_size, lerp};

const DAY_LENGTH_SECONDS: f32 = 10.0 * 60.0;
const STAR_COUNT: usize = 240;
const STAR_SHELL_RADIUS: f32 = 1_500.0;

#[derive(Resource, Clone, Copy)]
pub struct DayNightCycle {
    time_of_day: f32,
}

impl Default for DayNightCycle {
    fn default() -> Self {
        // Start at solar noon (0.75). Phase 0.0 maps the sun below the horizon
        // in `update_lighting`, so a startup before the first live snapshot
        // rendered as night with a dim sun.
        Self { time_of_day: 0.75 }
    }
}

impl DayNightCycle {
    /// Current phase in `0.0..1.0` (0.75 = solar noon).
    pub fn time_of_day(&self) -> f32 {
        self.time_of_day
    }

    /// Snap presentation phase from a live `sim.snapshot` `is_day` flag.
    pub fn set_from_is_day(&mut self, is_day: bool) {
        self.time_of_day = if is_day { 0.75 } else { 0.25 };
    }
}

#[derive(Component)]
pub struct SunLight;

#[derive(Component)]
pub struct MoonLight;

#[derive(Component)]
pub struct StarField;

#[derive(Component)]
pub struct WaterSurface;

/// Marker so physical `Atmosphere` + HDR cubemap `AtmosphereEnvironmentMapLight`
/// are attached to each main `Camera3d` exactly once.
#[derive(Component)]
pub struct CameraAtmosphereConfigured;

/// Unit vector pointing FROM the world TOWARD the sun in the sky.
///
/// Phase mapping (`time_of_day` in `0.0..1.0`):
/// - `0.50` = sunrise (horizon, +X)
/// - `0.75` = solar noon (high in the sky, `y > 0.9`)
/// - `0.00` / `1.00` = sunset (horizon, -X)
/// - `0.25` = midnight (`y < -0.9`)
#[must_use]
pub fn sun_direction_for_time(time_of_day: f32) -> Vec3 {
    let sun_angle = (time_of_day - 0.5) * TAU;
    Vec3::new(sun_angle.cos(), sun_angle.sin(), 0.35).normalize()
}

/// World transform for the sun `DirectionalLight` at `time_of_day`.
///
/// The light is placed above the world along `sun_direction_for_time` and
/// oriented via `looking_at(Vec3::ZERO, up)` so its `-Z` forward vector shines
/// **downward** onto the terrain during daytime (`translation.y > 0`,
/// `forward().y < -0.25` at noon).
#[must_use]
pub fn sun_transform_for_time(time_of_day: f32) -> Transform {
    let sun_pos_dir = sun_direction_for_time(time_of_day);
    let up = if sun_pos_dir.y.abs() > 0.98 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    Transform::from_translation(sun_pos_dir * 500.0).looking_at(Vec3::ZERO, up)
}

/// Attaches Bevy 0.18's physical `Atmosphere` and real-time HDR cubemap IBL
/// (`AtmosphereEnvironmentMapLight`) to every main `Camera3d` so all PBR
/// surfaces receive dynamic sky/horizon reflections and skylight tinting.
/// Also attaches distance fog so distant terrain/ocean blends into the horizon.
pub fn attach_camera_atmosphere(
    mut commands: Commands,
    mut scattering_media: ResMut<Assets<ScatteringMedium>>,
    cameras: Query<
        Entity,
        (
            With<Camera3d>,
            Without<CameraAtmosphereConfigured>,
            Without<crate::minimap::MinimapCamera>,
        ),
    >,
) {
    for entity in &cameras {
        let medium = scattering_media.add(ScatteringMedium::default());
        commands.entity(entity).insert((
            Atmosphere::earthlike(medium),
            AtmosphereSettings::default(),
            AtmosphereEnvironmentMapLight {
                intensity: 1.0,
                ..default()
            },
            horizon_distance_fog(),
            CameraAtmosphereConfigured,
        ));
    }
}

/// Distance fog tuned for a large city-builder horizon: distant mountains and the
/// ocean plane fade into atmospheric haze instead of ending as a hard edge.
#[must_use]
pub fn horizon_distance_fog() -> DistanceFog {
    let world = active_world_size();
    // Start fading past the playable area and fully blend well beyond it so the
    // 8x ocean horizon reads as infinite.
    let start = (world * 0.55).max(180.0);
    let end = (world * 3.2).max(900.0);
    DistanceFog {
        color: Color::srgba(0.62, 0.76, 0.90, 1.0),
        directional_light_color: Color::srgba(1.0, 0.95, 0.85, 0.35),
        directional_light_exponent: 24.0,
        falloff: FogFalloff::Linear { start, end },
    }
}

pub fn setup_atmosphere(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(ClearColor(Color::srgba(0.54, 0.74, 0.92, 1.0)));
    // PBR-calibrated ambient: warm-white at 150 lux so shadowed faces retain
    // colour without washing out the directional-light contrast.
    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(1.0, 0.97, 0.92), // very slightly warm
        brightness: 150.0,
        affects_lightmapped_meshes: true,
    });
    commands.insert_resource(DayNightCycle::default());

    let initial_cycle = DayNightCycle::default();
    commands.spawn((
        SunLight,
        DirectionalLight {
            // Physically-based daylight illuminance tuned for Bevy 0.18
            // Atmosphere + TonyMcMapface/ACES tonemapping.
            illuminance: 15_000.0,
            shadows_enabled: true,
            ..default()
        },
        sun_transform_for_time(initial_cycle.time_of_day()),
    ));

    commands.spawn((
        MoonLight,
        Visibility::Hidden,
        DirectionalLight {
            illuminance: 500.0,
            shadows_enabled: false,
            color: Color::srgb(0.35, 0.45, 0.75).into(),
            ..default()
        },
        Transform::from_rotation(Quat::from_euler(EulerRot::XYZ, PI / 4.0, -PI / 8.0, 0.0)),
    ));

    commands.spawn((
        Mesh3d(meshes.add(Mesh::from(bevy::math::primitives::Sphere { radius: 2.0 }))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.9, 0.05, 0.05),
            ..default()
        })),
        Transform::from_xyz(128.0, 20.0, 128.0),
    ));

    commands.spawn((
        WaterSurface,
        Mesh3d(
            meshes.add(Mesh::from(
                bevy::math::primitives::Plane3d::default()
                    .mesh()
                    .size(256.0, 256.0),
            )),
        ),
        MeshMaterial3d(materials.add(StandardMaterial {
            // Deep ocean-blue, semi-transparent.
            base_color: Color::srgba(0.06, 0.22, 0.55, 0.82),
            // Near-mirror roughness for specular highlights on bright sun.
            perceptual_roughness: 0.04,
            // High Fresnel reflectance → vivid sky/sun reflections at grazing
            // angles (Bevy remaps reflectance 0.75 → F0 ~0.30 for dielectrics).
            reflectance: 0.75,
            // Allow Fresnel rim on metallic path for even stronger glint.
            metallic: 0.0,
            alpha_mode: AlphaMode::Blend,
            ..default()
        })),
        Transform::from_xyz(0.0, WATER_LEVEL - 0.8, 0.0),
    ));

    let star_mesh = meshes.add(Mesh::from(bevy::math::primitives::Sphere { radius: 1.0 }));
    let star_material = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        emissive: Color::WHITE.into(),
        unlit: true,
        ..default()
    });
    // Keep the hierarchy transform-complete.  Child star meshes receive a
    // `GlobalTransform` from Bevy's transform propagation, so their parent
    // must carry a local `Transform` as well; omitting it emits one B0004
    // warning per star and leaves child world transforms inconsistent.
    commands
        .spawn((StarField, Visibility::Hidden, Transform::default()))
        .with_children(|parent| {
            for i in 0..STAR_COUNT {
                let (theta, phi) = star_angles(i as u32);
                let dir = Vec3::new(theta.cos() * phi.sin(), phi.cos(), theta.sin() * phi.sin());
                parent.spawn((
                    Mesh3d(star_mesh.clone()),
                    MeshMaterial3d(star_material.clone()),
                    Transform::from_translation(dir * STAR_SHELL_RADIUS)
                        .with_scale(Vec3::splat(0.75)),
                ));
            }
        });
}

/// Logs the startup lighting values so a runtime run can confirm them from logs.
pub fn log_startup_lighting(
    ambient: Res<GlobalAmbientLight>,
    cycle: Res<DayNightCycle>,
    sun: Query<&DirectionalLight, With<SunLight>>,
) {
    let sun_lux = sun
        .single()
        .map(|light| light.illuminance)
        .unwrap_or(f32::NAN);
    info!(
        "civis lighting startup: ambient_brightness={} sun_illuminance={} time_of_day={}",
        ambient.brightness,
        sun_lux,
        cycle.time_of_day()
    );
}

pub fn animate_water(
    time: Res<Time>,
    mut query: Query<&mut Transform, With<WaterSurface>>,
    mut cycle: ResMut<DayNightCycle>,
    live: Option<Res<crate::live_attach::LiveAttachState>>,
) {
    let live_connected = live.map(|state| state.connected).unwrap_or(false);
    if !live_connected {
        let delta = time.delta_secs() / DAY_LENGTH_SECONDS;
        cycle.time_of_day = (cycle.time_of_day + delta).fract();
    }
    for mut transform in &mut query {
        transform.translation.y = WATER_LEVEL - 0.8 + (time.elapsed_secs() * 1.6).sin() * 0.06;
    }
}

pub fn update_lighting(
    cycle: Res<DayNightCycle>,
    mut clear_color: ResMut<ClearColor>,
    mut sun_query: Query<&mut DirectionalLight, (With<SunLight>, Without<MoonLight>)>,
    mut sun_transform_query: Query<&mut Transform, (With<SunLight>, Without<MoonLight>)>,
    mut moon_query: Query<
        (&mut DirectionalLight, &mut Transform, &mut Visibility),
        (With<MoonLight>, Without<SunLight>, Without<StarField>),
    >,
    mut star_query: Query<&mut Visibility, (With<StarField>, Without<MoonLight>)>,
    mut fog_query: Query<&mut DistanceFog, With<Camera3d>>,
) {
    let t = cycle.time_of_day;
    let (sun_dir, daylight) = sun_direction_and_daylight(t);
    let moon_dir = -sun_dir;
    let sun_color = lerp_color(Color::srgb(1.0, 0.42, 0.18), Color::WHITE, daylight);
    let dusk_color = Color::srgb(0.85, 0.16, 0.12);
    let dawn_weight = smoothstep(0.0, 0.16, t) * (1.0 - smoothstep(0.34, 0.5, t));
    let dusk_weight = smoothstep(0.5, 0.66, t) * (1.0 - smoothstep(0.84, 1.0, t));
    let night_blue = Color::srgb(0.03, 0.06, 0.16);
    let sky_day = Color::srgb(0.53, 0.76, 0.95);
    let sky_dusk = Color::srgb(0.78, 0.37, 0.23);
    let sky_dawn = Color::srgb(0.94, 0.61, 0.34);
    let sky = blend_colors(
        blend_colors(night_blue, sky_dawn, dawn_weight),
        sky_dusk,
        dusk_weight,
    );
    clear_color.0 = blend_colors(sky, sky_day, daylight);

    // Keep distance fog matched to the horizon/sky so far mountains and the
    // ocean plane disappear into atmospheric haze instead of a hard void edge.
    let fog_base = blend_colors(sky, sky_day, (daylight * 0.85).max(0.05));
    let fog_srgba = fog_base.to_srgba();
    for mut fog in &mut fog_query {
        fog.color = Color::srgba(fog_srgba.red, fog_srgba.green, fog_srgba.blue, 1.0);
        let sun_tint = if daylight > 0.15 {
            0.28 * daylight
        } else {
            0.0
        };
        fog.directional_light_color = Color::srgba(1.0, 0.90, 0.75, sun_tint);
    }

    if let Ok(mut sun_light) = sun_query.single_mut() {
        sun_light.color = if daylight > 0.999 {
            Color::WHITE.into()
        } else if dawn_weight > dusk_weight {
            sun_color.into()
        } else if dusk_weight > 0.0 {
            dusk_color.into()
        } else {
            Color::srgb(0.4, 0.5, 0.8).into()
        };
        sun_light.illuminance = noon_sun_illuminance(daylight);
    }
    if let Ok(mut sun_transform) = sun_transform_query.single_mut() {
        *sun_transform = sun_transform_for_time(t);
    }

    if let Ok((mut moon_light, mut moon_transform, mut moon_visibility)) = moon_query.single_mut() {
        let is_night = daylight < 0.1;
        *moon_visibility = if is_night {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        moon_light.color = Color::srgb(0.35, 0.45, 0.75).into();
        moon_light.illuminance = if is_night { 500.0 } else { 0.0 };
        let moon_up = if moon_dir.y.abs() > 0.98 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        *moon_transform =
            Transform::from_translation(moon_dir * 500.0).looking_at(Vec3::ZERO, moon_up);
    }

    if let Ok(mut stars_visibility) = star_query.single_mut() {
        *stars_visibility = if daylight < 0.1 {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }
}

/// Sun direction and daylight strength for a phase where `0.75` is solar noon.
///
/// `t=0.75` is the canonical noon phase used by `DayNightCycle::default` and
/// `set_from_is_day`: sun elevation peaks there and is lowest at `t=0.25`.
fn sun_direction_and_daylight(t: f32) -> (Vec3, f32) {
    // cos(TAU * (t - 0.75)) peaks at t=0.75 and is -1 at t=0.25.
    let elevation = (TAU * (t - 0.75)).cos();
    let azimuth = TAU * (t - 0.75);
    let horizontal = (1.0 - elevation * elevation).max(0.0).sqrt();
    let sun_dir = Vec3::new(
        azimuth.cos() * horizontal,
        elevation,
        azimuth.sin() * horizontal,
    );
    let daylight = ((sun_dir.y + 0.15) / 1.15).clamp(0.0, 1.0);
    (sun_dir, daylight)
}

fn noon_sun_illuminance(daylight: f32) -> f32 {
    if daylight > 0.1 {
        32_000.0 * daylight.max(0.20)
    } else {
        200.0
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn blend_colors(a: Color, b: Color, t: f32) -> Color {
    let a = a.to_srgba();
    let b = b.to_srgba();
    Color::srgba(
        lerp(a.red, b.red, t),
        lerp(a.green, b.green, t),
        lerp(a.blue, b.blue, t),
        lerp(a.alpha, b.alpha, t),
    )
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    blend_colors(a, b, t.clamp(0.0, 1.0))
}

fn star_angles(seed: u32) -> (f32, f32) {
    let x = seed as f32 + 1.0;
    let u = crate::terrain::hash(x * 1.13, x * 0.37);
    let v = crate::terrain::hash(x * 0.73, x * 1.91);
    let theta = u * TAU;
    let phi = (v * 2.0 - 1.0).acos();
    (theta, phi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_cycle_starts_at_daytime() {
        let cycle = DayNightCycle::default();
        assert!((cycle.time_of_day - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn phase_075_is_solar_noon_with_full_daylight_and_sun_light() {
        let (noon_dir, noon_daylight) = sun_direction_and_daylight(0.75);
        let (night_dir, night_daylight) = sun_direction_and_daylight(0.25);
        assert!(
            noon_dir.y > 0.9,
            "noon sun must be overhead, got {noon_dir:?}"
        );
        assert!(night_dir.y < -0.9, "night sun must be below horizon");
        assert!((noon_daylight - 1.0).abs() < 1e-5);
        assert!(night_daylight < 0.1);
        assert_eq!(noon_sun_illuminance(noon_daylight), 32_000.0);
        assert_eq!(noon_sun_illuminance(night_daylight), 200.0);
    }

    #[test]
    fn physical_atmosphere_sun_starts_above_horizon_and_shines_downward() {
        let cycle = DayNightCycle::default();
        let transform = sun_transform_for_time(cycle.time_of_day());
        assert!(
            transform.translation.y > 0.0,
            "sun must be above the world at start, got translation={:?}",
            transform.translation
        );
        let fwd = transform.forward().as_vec3();
        assert!(
            fwd.y < -0.25,
            "sun DirectionalLight must shine downward onto terrain (forward.y < -0.25), got forward={:?}",
            fwd
        );
    }
}

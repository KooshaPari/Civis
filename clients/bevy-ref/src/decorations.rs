//! Procedural multi-part foliage, weathered boulders, and wind-sway animation.
//!
//! Replaces single-primitive placeholders with richer silhouettes:
//! - **Broadleaf / Oak**: tapered trunk + 3–4 angled primary limbs + 6–9
//!   asymmetric, jittered foliage lobes with per-vertex ambient occlusion
//!   (darker inner crown, brighter sunlit tips) and multi-tone leaf variation.
//! - **Conifer / Pine**: tapered bark trunk + 4–5 staggered, slightly tilted
//!   jagged bough tiers with drooping tips and per-tier scale/hue variation.
//! - **Weathered Boulders & Bushes**: faceted displaced rock meshes with
//!   moss/snow top-face tinting.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use std::f32::consts::TAU;

use crate::pbr_materials::{procedural_pom_material, ProceduralSurfaceKind};
use crate::terrain::{
    active_height_scale, active_water_level, active_world_size, hash, terrain_height,
};

/// Gentle wind sway animation parameters for tree crowns and bushes.
#[derive(Component, Clone, Copy)]
pub struct WindSway {
    pub base_rotation: Quat,
    pub phase: f32,
    pub amplitude: f32,
    pub speed: f32,
}

/// Animate foliage sway gently in the breeze.
pub fn animate_foliage_wind(time: Res<Time>, mut query: Query<(&WindSway, &mut Transform)>) {
    let t = time.elapsed_secs();
    for (sway, mut transform) in &mut query {
        let rx = (t * sway.speed + sway.phase).sin() * sway.amplitude;
        let rz = (t * sway.speed * 0.77 + sway.phase * 1.3).cos() * sway.amplitude * 0.7;
        transform.rotation = sway.base_rotation * Quat::from_euler(EulerRot::XYZ, rx, 0.0, rz);
    }
}

/// Build a tapered cylinder (trunk or branch) from `y = 0` to `y = height`.
fn build_tapered_trunk(
    bottom_r: f32,
    top_r: f32,
    height: f32,
    segments: usize,
    rings: usize,
    seed: f32,
) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let y = v * height;
        let base_rad = bottom_r + (top_r - bottom_r) * v;
        let flare = if r == 0 { 1.25 } else { 1.0 };
        let lean_x = (v * 1.4 + seed).sin() * 0.14 * v;
        let lean_z = (v * 1.1 + seed * 1.7).cos() * 0.14 * v;

        for s in 0..=segments {
            let u = s as f32 / segments as f32;
            let theta = u * TAU;
            let wobble = 1.0 + (hash(s as f32 + seed, r as f32 * 2.1) - 0.5) * 0.12;
            let rad = base_rad * flare * wobble;
            let cx = theta.cos();
            let sz = theta.sin();
            positions.push([lean_x + cx * rad, y, lean_z + sz * rad]);
            normals.push([cx, 0.15, sz]);
            uvs.push([u * 2.0, v * height * 0.5]);
        }
    }

    let stride = (segments + 1) as u32;
    for r in 0..rings as u32 {
        for s in 0..segments as u32 {
            let i0 = r * stride + s;
            let i1 = i0 + 1;
            let i2 = i0 + stride;
            let i3 = i2 + 1;
            indices.extend_from_slice(&[i0, i2, i1, i1, i2, i3]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    let _ = mesh.generate_tangents();
    mesh
}

/// Build a deformed, jittered foliage lobe with per-vertex ambient occlusion
/// (darker inner/bottom crown, brighter sunlit upper tips).
fn build_foliage_lobe(radius: f32, seed: f32, base_rgb: [f32; 3]) -> Mesh {
    let lat_steps = 7usize;
    let lon_steps = 10usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut colors = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    for lat in 0..=lat_steps {
        let v = lat as f32 / lat_steps as f32;
        let phi = v * std::f32::consts::PI;
        let sin_p = phi.sin();
        let cos_p = phi.cos();
        for lon in 0..=lon_steps {
            let u = lon as f32 / lon_steps as f32;
            let theta = u * TAU;
            let nx = sin_p * theta.cos();
            let ny = cos_p;
            let nz = sin_p * theta.sin();

            let n1 = hash(nx * 5.3 + seed, nz * 5.7 + ny * 3.1);
            let jitter = 0.78 + n1 * 0.42;
            let r = radius * jitter;
            positions.push([nx * r, ny * r * 0.82, nz * r]);
            normals.push(Vec3::new(nx, ny, nz).normalize().to_array());
            uvs.push([u, v]);

            // Per-vertex AO + sun-side lift: shaded inner crown stays rich,
            // while sunlit upper/side lobes read as layered, lively foliage.
            let sun_side = (ny * 0.55 + nx * 0.22 + nz * 0.38).clamp(-0.35, 1.0);
            let ao = (0.68 + sun_side * 0.42 + (jitter - 0.78) * 0.45).clamp(0.52, 1.25);
            colors.push([
                (base_rgb[0] * ao).clamp(0.0, 1.0),
                (base_rgb[1] * ao).clamp(0.0, 1.0),
                (base_rgb[2] * ao).clamp(0.0, 1.0),
                1.0,
            ]);
        }
    }

    let stride = (lon_steps + 1) as u32;
    for lat in 0..lat_steps as u32 {
        for lon in 0..lon_steps as u32 {
            let i0 = lat * stride + lon;
            let i1 = i0 + 1;
            let i2 = i0 + stride;
            let i3 = i2 + 1;
            indices.extend_from_slice(&[i0, i1, i2, i1, i3, i2]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

/// Build a jagged, drooping conifer bough tier with per-vertex AO.
fn build_conifer_tier(radius: f32, height: f32, seed: f32, base_rgb: [f32; 3]) -> Mesh {
    let spokes = 11usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut colors = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    // Apex vertex
    positions.push([0.0, height, 0.0]);
    normals.push([0.0, 1.0, 0.0]);
    colors.push([
        (base_rgb[0] * 1.26).min(1.0),
        (base_rgb[1] * 1.26).min(1.0),
        (base_rgb[2] * 1.18).min(1.0),
        1.0,
    ]);
    uvs.push([0.5, 0.0]);

    // Mid ring + jagged drooping outer skirt
    for i in 0..=spokes {
        let u = i as f32 / spokes as f32;
        let theta = u * TAU;
        let jag =
            if i % 2 == 0 { 1.08 } else { 0.78 } + (hash(i as f32 + seed, seed * 1.9) - 0.5) * 0.16;
        let r = radius * jag;
        let droop = -height * (0.14 + (jag - 0.78).max(0.0) * 0.25);
        let cx = theta.cos();
        let sz = theta.sin();
        positions.push([cx * r, droop, sz * r]);
        normals.push(Vec3::new(cx, 0.45, sz).normalize().to_array());
        let sun_side = (cx * 0.28 + sz * 0.42 + 0.35).clamp(0.0, 1.0);
        let ao = (0.72 + (jag - 0.70) * 0.55 + sun_side * 0.25).clamp(0.60, 1.24);
        colors.push([
            (base_rgb[0] * ao).clamp(0.0, 1.0),
            (base_rgb[1] * ao).clamp(0.0, 1.0),
            (base_rgb[2] * ao).clamp(0.0, 1.0),
            1.0,
        ]);
        uvs.push([u, 1.0]);
    }

    for i in 0..spokes as u32 {
        indices.extend_from_slice(&[0, i + 2, i + 1]);
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

/// Build a faceted, displaced weathered boulder with moss/snow top-face tinting.
fn build_weathered_boulder(radius: f32, seed: f32, snowy: bool) -> Mesh {
    let lat_steps = 5usize;
    let lon_steps = 8usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut colors = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    for lat in 0..=lat_steps {
        let v = lat as f32 / lat_steps as f32;
        let phi = v * std::f32::consts::PI;
        let sin_p = phi.sin();
        let cos_p = phi.cos();
        for lon in 0..=lon_steps {
            let u = lon as f32 / lon_steps as f32;
            let theta = u * TAU;
            let nx = sin_p * theta.cos();
            let ny = cos_p;
            let nz = sin_p * theta.sin();

            let n = hash((nx * 4.0 + seed).floor(), (nz * 4.0 + ny * 3.0).floor());
            let disp = 0.72 + n * 0.48;
            let squash_y = if ny < 0.0 { 0.55 } else { 0.85 };
            positions.push([
                nx * radius * disp,
                ny * radius * disp * squash_y,
                nz * radius * disp,
            ]);
            normals.push(Vec3::new(nx, ny, nz).normalize().to_array());
            uvs.push([u * 2.0, v * 2.0]);

            // Top-face moss or alpine snow tinting
            let top_blend = ((ny - 0.35) / 0.55).clamp(0.0, 1.0);
            let base = [0.62, 0.61, 0.60];
            let cap = if snowy {
                [0.95, 0.97, 1.0]
            } else {
                [0.30, 0.48, 0.24]
            };
            let c = [
                base[0] + (cap[0] - base[0]) * top_blend,
                base[1] + (cap[1] - base[1]) * top_blend,
                base[2] + (cap[2] - base[2]) * top_blend,
                1.0,
            ];
            colors.push(c);
        }
    }

    let stride = (lon_steps + 1) as u32;
    for lat in 0..lat_steps as u32 {
        for lon in 0..lon_steps as u32 {
            let i0 = lat * stride + lon;
            let i1 = i0 + 1;
            let i2 = i0 + stride;
            let i3 = i2 + 1;
            indices.extend_from_slice(&[i0, i1, i2, i1, i3, i2]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    let _ = mesh.generate_tangents();
    mesh
}

fn value_noise_2d(x: f32, z: f32) -> f32 {
    let x0 = x.floor();
    let z0 = z.floor();
    let fx = x - x0;
    let fz = z - z0;
    let u = fx * fx * (3.0 - 2.0 * fx);
    let v = fz * fz * (3.0 - 2.0 * fz);
    let a = hash(x0, z0);
    let b = hash(x0 + 1.0, z0);
    let c = hash(x0, z0 + 1.0);
    let d = hash(x0 + 1.0, z0 + 1.0);
    lerp(lerp(a, b, u), lerp(c, d, u), v)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn fbm_2d(x: f32, z: f32, octaves: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for _ in 0..octaves {
        sum += value_noise_2d(x * freq, z * freq) * amp;
        norm += amp;
        freq *= 2.05;
        amp *= 0.55;
    }
    if norm > 0.0 {
        (sum / norm).clamp(0.0, 1.0)
    } else {
        0.5
    }
}

/// Domain-warped grove density: high in forest stands, low in open meadows.
fn grove_density(world_x: f32, world_z: f32) -> f32 {
    // Domain warp breaks up grid/cardinal artifacts and creates organic shapes.
    let wx =
        world_x * 0.010 + (fbm_2d(world_x * 0.018 + 3.7, world_z * 0.018 - 1.2, 3) - 0.5) * 2.2;
    let wz =
        world_z * 0.010 + (fbm_2d(world_x * 0.018 - 8.4, world_z * 0.018 + 5.9, 3) - 0.5) * 2.2;
    let base = fbm_2d(wx * 2.3, wz * 2.3, 4);
    // Cellular component: distance to nearest jittered cell center gives natural clumps.
    let cell = 38.0;
    let gx = (world_x / cell).floor();
    let gz = (world_z / cell).floor();
    let mut min_d = f32::MAX;
    for oz in -1..=1 {
        for ox in -1..=1 {
            let cx = gx + ox as f32;
            let cz = gz + oz as f32;
            let jx = hash(cx * 1.71, cz * 2.33) - 0.5;
            let jz = hash(cx * 2.91, cz * 1.17) - 0.5;
            let center_x = (cx + 0.5 + jx * 0.75) * cell;
            let center_z = (cz + 0.5 + jz * 0.75) * cell;
            let d = ((world_x - center_x).powi(2) + (world_z - center_z).powi(2)).sqrt() / cell;
            min_d = min_d.min(d);
        }
    }
    let cellular = (1.0 - (min_d * 1.35).clamp(0.0, 1.0)).powf(1.6);
    (base * 0.65 + cellular * 0.45).clamp(0.0, 1.0)
}

fn local_slope(world_x: f32, world_z: f32) -> f32 {
    let half = active_world_size() * 0.5;
    let sx = world_x + half;
    let sz = world_z + half;
    let e = 2.5;
    let h = terrain_height(sx, sz);
    let hx = terrain_height(sx + e, sz) - h;
    let hz = terrain_height(sx, sz + e) - h;
    (hx * hx + hz * hz).sqrt() / e
}

fn sample_terrain_height_world(world_x: f32, world_z: f32) -> f32 {
    let half = active_world_size() * 0.5;
    terrain_height(world_x + half, world_z + half)
}

#[derive(Component, Debug, Clone, Copy)]
pub struct SandboxDecoration;

pub fn spawn_decorations(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    spawn_decorations_for_active_field(&mut commands, &mut meshes, &mut images, &mut materials);
}

pub fn spawn_decorations_for_active_field(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    mut images: &mut ResMut<Assets<Image>>,
    mut materials: &mut ResMut<Assets<StandardMaterial>>,
) {
    let bark_mat =
        procedural_pom_material(&mut images, &mut materials, ProceduralSurfaceKind::Bark);
    let rock_mat =
        procedural_pom_material(&mut images, &mut materials, ProceduralSurfaceKind::Rock);
    let foliage_mat = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 0.76,
        metallic: 0.0,
        reflectance: 0.32,
        ..default()
    });
    // Three subtle stand-level tints break up uniform forest colour while
    // keeping every canopy in a lush, sunlit daylight palette.
    let foliage_variants = [
        foliage_mat.clone(),
        materials.add(StandardMaterial {
            base_color: Color::srgb(1.10, 1.08, 0.94),
            perceptual_roughness: 0.74,
            metallic: 0.0,
            reflectance: 0.32,
            ..default()
        }),
        materials.add(StandardMaterial {
            base_color: Color::srgb(0.90, 1.00, 1.06),
            perceptual_roughness: 0.78,
            metallic: 0.0,
            reflectance: 0.30,
            ..default()
        }),
    ];

    // Pre-build a small pool of varied procedural meshes for instanced reuse.
    let oak_trunk = meshes.add(build_tapered_trunk(0.42, 0.18, 3.6, 8, 4, 1.3));
    let oak_limb = meshes.add(build_tapered_trunk(0.16, 0.07, 1.9, 6, 2, 4.7));
    let oak_lobes = [
        meshes.add(build_foliage_lobe(1.45, 1.1, [0.30, 0.62, 0.22])),
        meshes.add(build_foliage_lobe(1.25, 3.7, [0.38, 0.70, 0.25])),
        meshes.add(build_foliage_lobe(1.15, 7.3, [0.26, 0.55, 0.20])),
    ];

    let pine_trunk = meshes.add(build_tapered_trunk(0.32, 0.08, 5.2, 7, 4, 2.9));
    let pine_tiers = [
        meshes.add(build_conifer_tier(2.1, 1.9, 1.0, [0.18, 0.44, 0.24])),
        meshes.add(build_conifer_tier(1.75, 1.7, 2.3, [0.21, 0.49, 0.26])),
        meshes.add(build_conifer_tier(1.40, 1.5, 3.7, [0.24, 0.53, 0.28])),
        meshes.add(build_conifer_tier(1.05, 1.3, 5.1, [0.27, 0.58, 0.30])),
        meshes.add(build_conifer_tier(0.68, 1.1, 6.7, [0.30, 0.62, 0.32])),
    ];

    let mossy_boulder = meshes.add(build_weathered_boulder(1.5, 2.1, false));
    let snowy_boulder = meshes.add(build_weathered_boulder(1.6, 5.3, true));
    let bush_mesh = meshes.add(build_foliage_lobe(0.85, 9.1, [0.32, 0.64, 0.23]));

    let world_size = active_world_size();
    let half = world_size * 0.5;
    let min = 20.0_f32;
    let max = (world_size - 20.0).max(min + 1.0);
    // Slightly denser candidate grid; grove clustering decides actual placement so
    // forests form dense stands separated by open meadows instead of uniform rows.
    let step = ((world_size / 18.0).round() as i32).clamp(10, 22) as usize;
    let mut x = min as i32;
    while (x as f32) <= max {
        let mut z = min as i32;
        while (z as f32) <= max {
            let xf = x as f32;
            let zf = z as f32;
            let jitter_x = (hash(xf * 0.71, zf * 0.33) - 0.5) * (step as f32 * 0.95);
            let jitter_z = (hash(xf * 0.29, zf * 0.83) - 0.5) * (step as f32 * 0.95);
            let sx = (xf + jitter_x).clamp(8.0, (world_size - 8.0).max(8.0));
            let sz = (zf + jitter_z).clamp(8.0, (world_size - 8.0).max(8.0));
            let world_x = sx - half;
            let world_z = sz - half;
            let height = terrain_height(sx, sz);
            let water = active_water_level();
            if height <= water + 1.0 {
                z += step as i32;
                continue;
            }

            let slope = local_slope(world_x, world_z);
            let elev_norm = height / active_height_scale().max(1.0);
            let grove = grove_density(world_x, world_z);
            let micro = hash(sx * 0.31, sz * 0.17);
            let shore_d = (height - water).max(0.0);
            let near_shore = shore_d < 3.5;

            // Natural clustered forest stands: dense in grove cores, open in meadows.
            let grove_core = grove > 0.58 && slope < 0.34;
            let grove_edge = grove > 0.46 && grove <= 0.58 && slope < 0.30;
            let meadow = !grove_core && !grove_edge;
            let can_tree = slope < 0.42 && elev_norm < 0.82 && !near_shore;
            let tree_here =
                can_tree && ((grove_core && micro > 0.18) || (grove_edge && micro > 0.62));
            let bush_here = !tree_here
                && can_tree
                && ((meadow && micro > 0.84) || (grove_edge && micro > 0.42 && micro <= 0.56))
                && elev_norm < 0.68;
            let rock_here = !tree_here
                && !bush_here
                && ((slope > 0.30 && micro < 0.42)
                    || (elev_norm > 0.74 && micro < 0.35)
                    || (micro < 0.08));

            let yaw = hash(sx * 0.53, sz * 0.41) * TAU;
            let scale = 0.85 + hash(sx * 0.19, sz * 0.67) * 0.55;
            // Stand-level tint: neighbouring trees in a grove share a subtle
            // warm/cool shift so clusters read as layered foliage stands.
            let stand_mat = foliage_variants[(hash(sx * 0.43, sz * 0.79) * 3.0) as usize % 3].clone();

            if tree_here {
                // Conifer at higher elevations, Broadleaf Oak in temperate lowlands
                let is_conifer = elev_norm > 0.52 || hash(sx * 0.89, sz * 0.13) > 0.62;
                let root_rot = Quat::from_rotation_y(yaw);

                if is_conifer {
                    commands
                        .spawn((
                            SandboxDecoration,
                            Transform::from_xyz(world_x, height - 0.15, world_z)
                                .with_rotation(root_rot)
                                .with_scale(Vec3::splat(scale)),
                            Visibility::default(),
                        ))
                        .with_children(|parent| {
                            parent.spawn((
                                Mesh3d(pine_trunk.clone()),
                                MeshMaterial3d(bark_mat.clone()),
                                Transform::IDENTITY,
                            ));
                            let tier_y = [1.5, 2.5, 3.4, 4.2, 4.9];
                            for (idx, (tier_mesh, &ty)) in
                                pine_tiers.iter().zip(tier_y.iter()).enumerate()
                            {
                                let tilt_x = ((idx as f32 * 1.7 + yaw).sin()) * 0.07;
                                let tilt_z = ((idx as f32 * 2.3 + yaw).cos()) * 0.07;
                                let tier_rot = Quat::from_euler(
                                    EulerRot::YXZ,
                                    idx as f32 * 0.95,
                                    tilt_x,
                                    tilt_z,
                                );
                                let tier_mat = if idx < 2 {
                                    foliage_variants[2].clone()
                                } else {
                                    stand_mat.clone()
                                };
                                parent.spawn((
                                    Mesh3d(tier_mesh.clone()),
                                    MeshMaterial3d(tier_mat),
                                    Transform::from_xyz(0.0, ty, 0.0).with_rotation(tier_rot),
                                    WindSway {
                                        base_rotation: tier_rot,
                                        phase: world_x * 0.13 + world_z * 0.17 + idx as f32 * 0.4,
                                        amplitude: 0.018 + idx as f32 * 0.005,
                                        speed: 1.35,
                                    },
                                ));
                            }
                        });
                } else {
                    // Broadleaf Oak: tapered trunk + 4 angled primary limbs + 7 asymmetric foliage lobes
                    commands
                        .spawn((
                            SandboxDecoration,
                            Transform::from_xyz(world_x, height - 0.15, world_z)
                                .with_rotation(root_rot)
                                .with_scale(Vec3::splat(scale)),
                            Visibility::default(),
                        ))
                        .with_children(|parent| {
                            parent.spawn((
                                Mesh3d(oak_trunk.clone()),
                                MeshMaterial3d(bark_mat.clone()),
                                Transform::IDENTITY,
                            ));
                            // 4 angled primary limbs
                            for limb_i in 0..4 {
                                let a = limb_i as f32 * (TAU / 4.0) + 0.35;
                                let limb_rot = Quat::from_rotation_y(a)
                                    * Quat::from_rotation_z(0.58 + (limb_i % 2) as f32 * 0.14);
                                parent.spawn((
                                    Mesh3d(oak_limb.clone()),
                                    MeshMaterial3d(bark_mat.clone()),
                                    Transform::from_xyz(0.0, 2.3 + (limb_i % 2) as f32 * 0.35, 0.0)
                                        .with_rotation(limb_rot),
                                ));
                            }
                            // 7 asymmetric, jittered foliage lobes
                            let lobe_offsets = [
                                Vec3::new(0.0, 4.7, 0.0),
                                Vec3::new(1.25, 3.9, 0.35),
                                Vec3::new(-1.15, 4.0, 0.55),
                                Vec3::new(0.35, 3.8, -1.25),
                                Vec3::new(-0.65, 3.7, -1.05),
                                Vec3::new(0.85, 4.4, -0.55),
                                Vec3::new(-0.75, 4.5, 0.75),
                            ];
                            for (i, &off) in lobe_offsets.iter().enumerate() {
                                let lobe_rot = Quat::from_euler(
                                    EulerRot::YXZ,
                                    i as f32 * 1.1,
                                    0.12 * (i as f32).sin(),
                                    0.12 * (i as f32).cos(),
                                );
                                let lobe_mat = if i < 2 {
                                    stand_mat.clone()
                                } else {
                                    foliage_variants[(i + 1) % foliage_variants.len()].clone()
                                };
                                parent.spawn((
                                    Mesh3d(oak_lobes[i % oak_lobes.len()].clone()),
                                    MeshMaterial3d(lobe_mat),
                                    Transform::from_translation(off)
                                        .with_rotation(lobe_rot)
                                        .with_scale(Vec3::splat(0.85 + (i % 3) as f32 * 0.14)),
                                    WindSway {
                                        base_rotation: lobe_rot,
                                        phase: world_x * 0.11 + world_z * 0.19 + i as f32 * 0.35,
                                        amplitude: 0.025,
                                        speed: 1.5,
                                    },
                                ));
                            }
                        });
                }

                // Dense grove core: add a companion tree for a true stand feel.
                if grove_core && micro > 0.72 && slope < 0.24 {
                    let ox = (hash(sx * 1.91, sz * 0.73) - 0.5) * 5.5;
                    let oz = (hash(sx * 0.63, sz * 1.47) - 0.5) * 5.5;
                    let wx2 = world_x + ox;
                    let wz2 = world_z + oz;
                    let h2 = sample_terrain_height_world(wx2, wz2);
                    let slope2 = local_slope(wx2, wz2);
                    if h2 > water + 1.0 && slope2 < 0.38 {
                        let yaw2 = hash(sx * 0.77, sz * 0.55) * TAU;
                        let scale2 = scale * (0.72 + hash(sx * 0.41, sz * 0.93) * 0.35);
                        let is_conifer2 = is_conifer || hash(sx * 0.27, sz * 0.61) > 0.6;
                        let root_rot2 = Quat::from_rotation_y(yaw2);
                        if is_conifer2 {
                            commands.spawn((
                                SandboxDecoration,
                                Mesh3d(pine_trunk.clone()),
                                MeshMaterial3d(bark_mat.clone()),
                                Transform::from_xyz(wx2, h2 - 0.15, wz2)
                                    .with_rotation(root_rot2)
                                    .with_scale(Vec3::splat(scale2)),
                            ));
                            commands.spawn((
                                SandboxDecoration,
                                Mesh3d(pine_tiers[1].clone()),
                                MeshMaterial3d(stand_mat.clone()),
                                Transform::from_xyz(wx2, h2 - 0.15 + 2.6 * scale2, wz2)
                                    .with_rotation(root_rot2)
                                    .with_scale(Vec3::splat(scale2)),
                                WindSway {
                                    base_rotation: root_rot2,
                                    phase: wx2 * 0.13 + wz2 * 0.17,
                                    amplitude: 0.02,
                                    speed: 1.35,
                                },
                            ));
                        } else {
                            commands.spawn((
                                SandboxDecoration,
                                Mesh3d(oak_trunk.clone()),
                                MeshMaterial3d(bark_mat.clone()),
                                Transform::from_xyz(wx2, h2 - 0.15, wz2)
                                    .with_rotation(root_rot2)
                                    .with_scale(Vec3::splat(scale2)),
                            ));
                            commands.spawn((
                                SandboxDecoration,
                                Mesh3d(oak_lobes[1].clone()),
                                MeshMaterial3d(stand_mat.clone()),
                                Transform::from_xyz(wx2, h2 - 0.15 + 4.0 * scale2, wz2)
                                    .with_rotation(root_rot2)
                                    .with_scale(Vec3::splat(scale2)),
                                WindSway {
                                    base_rotation: root_rot2,
                                    phase: wx2 * 0.11 + wz2 * 0.19,
                                    amplitude: 0.025,
                                    speed: 1.5,
                                },
                            ));
                        }
                    }
                }
            } else if rock_here {
                // Weathered boulder (snowy at high altitude, mossy below)
                let mesh = if elev_norm > 0.76 {
                    snowy_boulder.clone()
                } else {
                    mossy_boulder.clone()
                };
                commands.spawn((
                    SandboxDecoration,
                    Mesh3d(mesh),
                    MeshMaterial3d(rock_mat.clone()),
                    Transform::from_xyz(world_x, height + 0.35 * scale, world_z)
                        .with_rotation(Quat::from_rotation_y(yaw))
                        .with_scale(Vec3::new(scale * 1.15, scale * 0.85, scale)),
                ));
            } else if bush_here {
                // Lowland shrub / bush with subtle wind sway
                let rot = Quat::from_rotation_y(yaw);
                commands.spawn((
                    SandboxDecoration,
                    Mesh3d(bush_mesh.clone()),
                    MeshMaterial3d(foliage_variants[(hash(sx * 0.61, sz * 0.23) * 3.0) as usize % 3].clone()),
                    Transform::from_xyz(world_x, height + 0.35, world_z)
                        .with_rotation(rot)
                        .with_scale(Vec3::new(scale * 1.2, scale * 0.75, scale * 1.1)),
                    WindSway {
                        base_rotation: rot,
                        phase: world_x * 0.23 + world_z * 0.29,
                        amplitude: 0.03,
                        speed: 1.8,
                    },
                ));
            }
            z += step as i32;
        }
        x += step as i32;
    }
}

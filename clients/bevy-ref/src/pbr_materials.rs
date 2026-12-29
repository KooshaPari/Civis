//! Per-material-type PBR `StandardMaterial` look-up table for the Civis Bevy client.
//!
//! Provides [`MaterialType`] — a typed enum covering all terrain/actor material
//! classes — and [`material_for`] which converts a `MaterialType` into a
//! `StandardMaterial` with physically-calibrated PBR values.
//!
//! ## Feature gate
//!
//! The Bevy-dependent portion (`material_for`, `MaterialTypePlugin`) is gated
//! behind `#[cfg(feature = "bevy")]`. The [`MaterialType`] enum and its
//! constant accessors are always compiled so test modules and doc-tests can use
//! them without a Bevy dep.
//!
//! ## Calibration notes
//!
//! All values are tuned against Bevy 0.18 PBR (Cook-Torrance GGX, F0 from
//! `reflectance`, illuminance in lux from `DirectionalLight`).
//!
//! | Material       | base_color            | perceptual_roughness | metallic | reflectance |
//! |----------------|-----------------------|----------------------|----------|-------------|
//! | Water          | deep-blue semi-opaque | 0.04                 | 0.0      | 0.75        |
//! | Stone          | mid-grey              | 0.90                 | 0.0      | 0.04        |
//! | Vegetation     | mid-green             | 0.95                 | 0.0      | 0.04        |
//! | Metal          | silver-grey           | 0.40                 | 0.80     | 0.50        |
//! | Sand           | sandy-tan             | 0.82                 | 0.0      | 0.04        |
//! | Lava           | deep-orange (emissive)| 0.85                 | 0.0      | 0.04        |
//! | Snow           | near-white            | 0.10                 | 0.0      | 0.12        |
//! | Dirt           | brown                 | 0.88                 | 0.0      | 0.04        |
//! | Wood           | warm-brown            | 0.72                 | 0.0      | 0.04        |

// ── MaterialType ─────────────────────────────────────────────────────────────

/// Typed material class for terrain tiles, actor primitives, and buildings.
///
/// Variants are ordered by approximate visual frequency in a temperate Civis
/// world so a simple `as usize` index gives a useful hot-path ordering for
/// texture atlas slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaterialType {
    /// Open water (ocean, lake, river) — high reflectance, translucent.
    Water,
    /// Bare rock / cliff face — very rough, non-metallic.
    Stone,
    /// Grass / leaves / any dense vegetation canopy — matte green.
    Vegetation,
    /// Structural metal (building frames, tools) — high metallic.
    Metal,
    /// Dry sand or desert ground.
    Sand,
    /// Lava / magma — emissive orange-red for bloom.
    Lava,
    /// Packed snow / ice field — low roughness, slight blue tint.
    Snow,
    /// Topsoil / packed earth.
    Dirt,
    /// Timber / wooden structures.
    Wood,
}

impl MaterialType {
    /// All variants in canonical visual-frequency order.
    pub const ALL: [MaterialType; 9] = [
        MaterialType::Water,
        MaterialType::Stone,
        MaterialType::Vegetation,
        MaterialType::Metal,
        MaterialType::Sand,
        MaterialType::Lava,
        MaterialType::Snow,
        MaterialType::Dirt,
        MaterialType::Wood,
    ];

    /// Stable index in `0..9`, matching [`MaterialType::ALL`] ordering.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            MaterialType::Water => 0,
            MaterialType::Stone => 1,
            MaterialType::Vegetation => 2,
            MaterialType::Metal => 3,
            MaterialType::Sand => 4,
            MaterialType::Lava => 5,
            MaterialType::Snow => 6,
            MaterialType::Dirt => 7,
            MaterialType::Wood => 8,
        }
    }

    /// Base sRGB colour for this material when no texture is available.
    /// Returns `[r, g, b]` in `0.0..=1.0`.
    #[must_use]
    pub const fn base_color_srgb(self) -> [f32; 3] {
        match self {
            MaterialType::Water => [0.06, 0.22, 0.55],
            MaterialType::Stone => [0.50, 0.50, 0.52],
            MaterialType::Vegetation => [0.18, 0.52, 0.18],
            MaterialType::Metal => [0.72, 0.72, 0.75],
            MaterialType::Sand => [0.86, 0.78, 0.52],
            MaterialType::Lava => [0.70, 0.18, 0.04],
            MaterialType::Snow => [0.94, 0.96, 0.98],
            MaterialType::Dirt => [0.45, 0.32, 0.18],
            MaterialType::Wood => [0.55, 0.38, 0.22],
        }
    }

    /// GGX perceptual roughness in `0.0..=1.0`. Lower = mirror-like.
    #[must_use]
    pub const fn perceptual_roughness(self) -> f32 {
        match self {
            MaterialType::Water => 0.04,
            MaterialType::Stone => 0.90,
            MaterialType::Vegetation => 0.95,
            MaterialType::Metal => 0.40,
            MaterialType::Sand => 0.82,
            MaterialType::Lava => 0.85,
            MaterialType::Snow => 0.10,
            MaterialType::Dirt => 0.88,
            MaterialType::Wood => 0.72,
        }
    }

    /// Metallic factor in `0.0..=1.0`. Non-metals should be `0.0`.
    #[must_use]
    pub const fn metallic(self) -> f32 {
        match self {
            MaterialType::Metal => 0.80,
            _ => 0.0,
        }
    }

    /// Fresnel reflectance at normal incidence (F0 proxy in Bevy's PBR).
    /// Default dielectric is `0.04`; water uses ~`0.02` linear (encoded 0.75
    /// via Bevy's remapping so the Fresnel rim is vivid).
    #[must_use]
    pub const fn reflectance(self) -> f32 {
        match self {
            MaterialType::Water => 0.75,
            MaterialType::Snow => 0.18,
            MaterialType::Metal => 0.50,
            _ => 0.04,
        }
    }

    /// Emissive linear-RGB multiplier. Non-zero only for lava.
    /// Values above `1.0` are HDR and drive bloom when `Bloom` is active.
    #[must_use]
    pub const fn emissive_linear_rgb(self) -> [f32; 3] {
        match self {
            MaterialType::Lava => [6.0, 1.2, 0.05],
            _ => [0.0, 0.0, 0.0],
        }
    }
}

// ── Bevy-dependent helpers ────────────────────────────────────────────────────

#[cfg(feature = "bevy")]
mod bevy_impl {
    use super::MaterialType;
    use bevy::prelude::*;

    /// Build a `StandardMaterial` for the given [`MaterialType`] with calibrated
    /// PBR values.  No textures are loaded — call the `pbr-textures` feature path
    /// in `materials.rs` when texture assets are available.
    ///
    /// Water uses `AlphaMode::Blend` with `base_color.alpha = 0.82`.
    #[must_use]
    pub fn material_for(mat: MaterialType) -> StandardMaterial {
        let [r, g, b] = mat.base_color_srgb();
        let [er, eg, eb] = mat.emissive_linear_rgb();

        let base_color = if mat == MaterialType::Water {
            Color::srgba(r, g, b, 0.82)
        } else {
            Color::srgb(r, g, b)
        };

        let alpha_mode = if mat == MaterialType::Water {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        };

        StandardMaterial {
            base_color,
            perceptual_roughness: mat.perceptual_roughness(),
            metallic: mat.metallic(),
            reflectance: mat.reflectance(),
            emissive: LinearRgba::rgb(er, eg, eb),
            alpha_mode,
            ..Default::default()
        }
    }

    /// Bevy plugin that exposes `material_for` to the app via `Assets<StandardMaterial>`.
    ///
    /// Registers no systems; use this as a dependency signal that the PBR
    /// material table is available. Call [`material_for`] directly to get a
    /// `StandardMaterial` value and add it to `Assets<StandardMaterial>`.
    pub struct PbrMaterialsPlugin;

    impl Plugin for PbrMaterialsPlugin {
        fn build(&self, _app: &mut App) {
            // No systems needed — the look-up is purely functional.
            // Downstream systems call `material_for` and add to `Assets`.
        }
    }
}

#[cfg(feature = "bevy")]
pub use bevy_impl::{material_for, PbrMaterialsPlugin};

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_len_matches_count() {
        assert_eq!(MaterialType::ALL.len(), 9);
    }

    #[test]
    fn index_matches_all_ordering() {
        for (i, mat) in MaterialType::ALL.iter().copied().enumerate() {
            assert_eq!(mat.index(), i, "{mat:?} index drift");
        }
    }

    #[test]
    fn base_color_in_unit_cube() {
        for mat in MaterialType::ALL {
            let [r, g, b] = mat.base_color_srgb();
            assert!(
                (0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b),
                "{mat:?} base_color out of gamut: [{r}, {g}, {b}]"
            );
        }
    }

    #[test]
    fn roughness_in_unit_range() {
        for mat in MaterialType::ALL {
            let r = mat.perceptual_roughness();
            assert!(
                (0.0..=1.0).contains(&r),
                "{mat:?} roughness out of range: {r}"
            );
        }
    }

    #[test]
    fn metallic_only_nonzero_for_metal() {
        for mat in MaterialType::ALL {
            if mat == MaterialType::Metal {
                assert!(mat.metallic() > 0.0, "Metal should have metallic > 0");
            } else {
                assert_eq!(mat.metallic(), 0.0, "{mat:?} should have metallic == 0");
            }
        }
    }

    #[test]
    fn lava_has_emissive_glow() {
        let [r, g, b] = MaterialType::Lava.emissive_linear_rgb();
        assert!(r > 1.0, "lava red emissive should be HDR (> 1.0), got {r}");
        assert!(g > 0.0, "lava green emissive should be positive, got {g}");
        let _ = b; // small blue tint (~0.05) is expected
    }

    #[test]
    fn non_lava_has_no_emissive() {
        for mat in MaterialType::ALL {
            if mat == MaterialType::Lava {
                continue;
            }
            let [r, g, b] = mat.emissive_linear_rgb();
            assert_eq!(r, 0.0, "{mat:?} should have zero red emissive");
            assert_eq!(g, 0.0, "{mat:?} should have zero green emissive");
            assert_eq!(b, 0.0, "{mat:?} should have zero blue emissive");
        }
    }

    #[test]
    fn water_has_high_reflectance() {
        assert!(
            MaterialType::Water.reflectance() > 0.5,
            "water reflectance should be > 0.5 for vivid Fresnel rim"
        );
    }

    #[test]
    fn water_has_very_low_roughness() {
        assert!(
            MaterialType::Water.perceptual_roughness() < 0.1,
            "water should be nearly mirror-smooth"
        );
    }

    #[test]
    fn snow_has_low_roughness() {
        assert!(
            MaterialType::Snow.perceptual_roughness() < 0.2,
            "snow/ice should be smooth"
        );
    }

    #[test]
    fn stone_and_vegetation_are_rough_matte() {
        assert!(MaterialType::Stone.perceptual_roughness() > 0.8);
        assert!(MaterialType::Vegetation.perceptual_roughness() > 0.8);
        assert_eq!(MaterialType::Stone.metallic(), 0.0);
        assert_eq!(MaterialType::Vegetation.metallic(), 0.0);
    }
}


/// Procedural tileable PBR + POM surface presets (albedo, tangent-space normal,
/// metallic-roughness, and height/depth map for `ParallaxMappingMethod::Relief`).
#[cfg(feature = "bevy")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProceduralSurfaceKind {
    Terrain,
    Rock,
    Bark,
    Stone,
}

#[cfg(feature = "bevy")]
fn tileable_hash(ix: i32, iy: i32, period: i32, seed: u32) -> f32 {
    let x = ix.rem_euclid(period) as u32;
    let y = iy.rem_euclid(period) as u32;
    let mut h = x.wrapping_mul(374_761_393)
        ^ y.wrapping_mul(668_265_263)
        ^ seed.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0x00FF_FFFF) as f32 / 16_777_215.0
}

#[cfg(feature = "bevy")]
fn tileable_value_noise(u: f32, v: f32, freq: i32, seed: u32) -> f32 {
    let x = u * freq as f32;
    let y = v * freq as f32;
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let n00 = tileable_hash(ix, iy, freq, seed);
    let n10 = tileable_hash(ix + 1, iy, freq, seed);
    let n01 = tileable_hash(ix, iy + 1, freq, seed);
    let n11 = tileable_hash(ix + 1, iy + 1, freq, seed);
    let nx0 = n00 + (n10 - n00) * sx;
    let nx1 = n01 + (n11 - n01) * sx;
    nx0 + (nx1 - nx0) * sy
}

#[cfg(feature = "bevy")]
fn tileable_fbm(u: f32, v: f32, base_freq: i32, seed: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = base_freq;
    let mut norm = 0.0;
    for oct in 0..4 {
        sum += amp * tileable_value_noise(u, v, freq, seed + oct * 97);
        norm += amp;
        amp *= 0.5;
        freq *= 2;
    }
    sum / norm
}

/// Build a tileable procedural PBR + POM `StandardMaterial` with albedo,
/// tangent-space normal map, metallic-roughness map, and `depth_map` using
/// `ParallaxMappingMethod::Relief { max_steps: 8 }`.
#[cfg(feature = "bevy")]
pub fn procedural_pom_material(
    images: &mut bevy::prelude::Assets<bevy::prelude::Image>,
    materials: &mut bevy::prelude::Assets<bevy::prelude::StandardMaterial>,
    kind: ProceduralSurfaceKind,
) -> bevy::prelude::Handle<bevy::prelude::StandardMaterial> {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
    use bevy::pbr::ParallaxMappingMethod;
    use bevy::prelude::*;
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    const SIZE: usize = 128;
    let mut heights = vec![0.0f32; SIZE * SIZE];

    let seed = match kind {
        ProceduralSurfaceKind::Terrain => 101,
        ProceduralSurfaceKind::Rock => 202,
        ProceduralSurfaceKind::Bark => 303,
        ProceduralSurfaceKind::Stone => 404,
    };

    for py in 0..SIZE {
        for px in 0..SIZE {
            let u = px as f32 / SIZE as f32;
            let v = py as f32 / SIZE as f32;
            let h = match kind {
                ProceduralSurfaceKind::Terrain => {
                    let f = tileable_fbm(u, v, 6, seed);
                    let detail = tileable_fbm(u, v, 18, seed + 17);
                    (f * 0.65 + detail * 0.35).clamp(0.0, 1.0)
                }
                ProceduralSurfaceKind::Rock => {
                    let ridge = 1.0 - (tileable_fbm(u, v, 5, seed) * 2.0 - 1.0).abs();
                    let cracks = tileable_fbm(u, v, 14, seed + 31);
                    (ridge * 0.7 + cracks * 0.3).clamp(0.0, 1.0)
                }
                ProceduralSurfaceKind::Bark => {
                    // Anisotropic vertical bark furrows
                    let warp = tileable_fbm(u, v, 4, seed) * 0.08;
                    let furrows =
                        ((u + warp) * std::f32::consts::TAU * 8.0).sin() * 0.5 + 0.5;
                    let grain = tileable_fbm(u * 2.0, v * 0.5, 8, seed + 53);
                    (furrows * 0.65 + grain * 0.35).clamp(0.0, 1.0)
                }
                ProceduralSurfaceKind::Stone => {
                    let base = tileable_fbm(u, v, 8, seed);
                    let micro = tileable_fbm(u, v, 24, seed + 71);
                    (base * 0.6 + micro * 0.4).clamp(0.0, 1.0)
                }
            };
            heights[py * SIZE + px] = h;
        }
    }

    let mut albedo = vec![0u8; SIZE * SIZE * 4];
    let mut normal = vec![0u8; SIZE * SIZE * 4];
    let mut orm = vec![0u8; SIZE * SIZE * 4];
    let mut depth = vec![0u8; SIZE * SIZE * 4];

    let normal_strength = match kind {
        ProceduralSurfaceKind::Terrain => 2.4,
        ProceduralSurfaceKind::Rock => 3.5,
        ProceduralSurfaceKind::Bark => 4.0,
        ProceduralSurfaceKind::Stone => 2.8,
    };

    for py in 0..SIZE {
        for px in 0..SIZE {
            let h = heights[py * SIZE + px];
            let hl = heights[py * SIZE + ((px + SIZE - 1) % SIZE)];
            let hr = heights[py * SIZE + ((px + 1) % SIZE)];
            let hu = heights[((py + SIZE - 1) % SIZE) * SIZE + px];
            let hd = heights[((py + 1) % SIZE) * SIZE + px];

            let dx = (hl - hr) * normal_strength;
            let dy = (hu - hd) * normal_strength;
            let n = Vec3::new(dx, dy, 1.0).normalize();

            let i = (py * SIZE + px) * 4;
            // Albedo: subtle micro-contrast (Terrain stays near-white so vertex biome colors shine)
            let (r, g, b) = match kind {
                ProceduralSurfaceKind::Terrain => {
                    let shade = 0.84 + h * 0.24;
                    (shade, shade, shade)
                }
                ProceduralSurfaceKind::Rock => {
                    let shade = 0.36 + h * 0.28;
                    (shade * 1.02, shade, shade * 0.96)
                }
                ProceduralSurfaceKind::Bark => {
                    let shade = 0.20 + h * 0.24;
                    (shade * 1.15, shade * 0.78, shade * 0.46)
                }
                ProceduralSurfaceKind::Stone => {
                    let shade = 0.44 + h * 0.24;
                    (shade, shade, shade * 1.03)
                }
            };
            albedo[i] = (r.clamp(0.0, 1.0) * 255.0) as u8;
            albedo[i + 1] = (g.clamp(0.0, 1.0) * 255.0) as u8;
            albedo[i + 2] = (b.clamp(0.0, 1.0) * 255.0) as u8;
            albedo[i + 3] = 255;

            normal[i] = ((n.x * 0.5 + 0.5) * 255.0) as u8;
            normal[i + 1] = ((n.y * 0.5 + 0.5) * 255.0) as u8;
            normal[i + 2] = ((n.z * 0.5 + 0.5) * 255.0) as u8;
            normal[i + 3] = 255;

            // Metallic-roughness: R=unused/AO, G=roughness, B=metallic
            let rough = match kind {
                ProceduralSurfaceKind::Terrain => (0.94 - h * 0.16).clamp(0.55, 0.96),
                ProceduralSurfaceKind::Rock => (0.92 - h * 0.22).clamp(0.50, 0.96),
                ProceduralSurfaceKind::Bark => (0.95 - h * 0.12).clamp(0.70, 0.98),
                ProceduralSurfaceKind::Stone => (0.86 - h * 0.20).clamp(0.48, 0.92),
            };
            orm[i] = ((0.65 + h * 0.35) * 255.0) as u8;
            orm[i + 1] = (rough * 255.0) as u8;
            orm[i + 2] = 0;
            orm[i + 3] = 255;

            // Depth map: 0 = surface peak, 255 = deepest cavity (Bevy POM convention)
            let d = ((1.0 - h) * 255.0) as u8;
            depth[i] = d;
            depth[i + 1] = d;
            depth[i + 2] = d;
            depth[i + 3] = 255;
        }
    }

    let make_tex = |data: Vec<u8>, format: TextureFormat| {
        let mut img = Image::new(
            Extent3d {
                width: SIZE as u32,
                height: SIZE as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            data,
            format,
            RenderAssetUsages::default(),
        );
        img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            address_mode_v: ImageAddressMode::Repeat,
            ..default()
        });
        img
    };

    let albedo_h = images.add(make_tex(albedo, TextureFormat::Rgba8UnormSrgb));
    let normal_h = images.add(make_tex(normal, TextureFormat::Rgba8Unorm));
    let orm_h = images.add(make_tex(orm, TextureFormat::Rgba8Unorm));
    let depth_h = images.add(make_tex(depth, TextureFormat::Rgba8Unorm));

    let (parallax_depth_scale, reflectance) = match kind {
        ProceduralSurfaceKind::Terrain => (0.035, 0.38),
        ProceduralSurfaceKind::Rock => (0.055, 0.45),
        ProceduralSurfaceKind::Bark => (0.06, 0.32),
        ProceduralSurfaceKind::Stone => (0.045, 0.48),
    };

    materials.add(StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(albedo_h),
        normal_map_texture: Some(normal_h),
        metallic_roughness_texture: Some(orm_h),
        depth_map: Some(depth_h),
        parallax_depth_scale,
        parallax_mapping_method: ParallaxMappingMethod::Relief { max_steps: 8 },
        perceptual_roughness: 1.0,
        metallic: 0.0,
        reflectance,
        ..default()
    })
}

//! SOTA procedural map generation for the Civis desktop reference client.
//!
//! Pipeline (deterministic, single fixed [`SEED`]):
//! 1. Continental mask from low-frequency domain-warped fBm (organic coasts,
//!    no radial falloff — only a gentle taper in the outer ~8% so the border
//!    is clean ocean).
//! 2. Elevation = continental base fBm + ridged-multifractal mountain RANGES
//!    biased along low-frequency tectonic bands + fine hill detail.
//! 3. Thermal erosion (talus-angle relaxation) to soften peaks and cut
//!    valleys/sediment, plus a cheap flow-accumulation pass for rivers.
//! 4. Sea level at [`WATER_LEVEL`]; ocean basins sit below it.
//! 5. Whittaker-style biomes (temperature x moisture) for per-vertex colour.
//!
//! The full height/biome field is computed once into a [`OnceLock`] cache so
//! [`terrain_height`] and the mesh builder share identical, deterministic data.

use std::sync::{OnceLock, RwLock};

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use civ_voxel::terrain_gen::{biome_rgb, GeneratedTerrainField};

/// Grid resolution (vertices per side). 384 gives crisp relief on a 3090 Ti.
pub const GRID: usize = 384;
/// Default world extent in metres along X and Z (mesh spans 0..`WORLD_SIZE`).
/// Runtime terrain may override this via [`install_generated_field`].
pub const DEFAULT_WORLD_SIZE: f32 = 256.0;
/// Maximum terrain altitude in metres — dramatic vertical for oblique cameras.
pub const DEFAULT_HEIGHT_SCALE: f32 = 200.0;
/// Default sea level: land rises clearly above, ocean basins sit below.
pub const DEFAULT_WATER_LEVEL: f32 = 0.32 * DEFAULT_HEIGHT_SCALE;
/// Compatibility aliases (default values). Prefer the runtime getters below.
pub const WORLD_SIZE: f32 = DEFAULT_WORLD_SIZE;
pub const HEIGHT_SCALE: f32 = DEFAULT_HEIGHT_SCALE;
pub const WATER_LEVEL: f32 = DEFAULT_WATER_LEVEL;

/// Fixed seed so generation is fully reproducible across runs.
const SEED: u32 = 0x5EED_C171;
/// Shallow-ocean band thickness below sea level (for coast classification).
const SHALLOW_BAND: f32 = 0.05 * DEFAULT_HEIGHT_SCALE;

// ---------------------------------------------------------------------------
// Cached field
// ---------------------------------------------------------------------------

/// Fully generated terrain field: post-erosion heights + per-cell biome ids.
#[derive(Clone)]
struct Field {
    grid: usize,
    world_size: f32,
    height_scale: f32,
    water_level: f32,
    height: Vec<f32>,
    biome: Vec<u8>,
}

static DEFAULT_FIELD: OnceLock<Field> = OnceLock::new();
static ACTIVE_FIELD: OnceLock<RwLock<Field>> = OnceLock::new();

fn default_field() -> &'static Field {
    DEFAULT_FIELD.get_or_init(generate_field)
}

fn active_field_store() -> &'static RwLock<Field> {
    ACTIVE_FIELD.get_or_init(|| RwLock::new(default_field().clone()))
}

fn active_field() -> Field {
    active_field_store()
        .read()
        .map(|f| f.clone())
        .unwrap_or_else(|_| default_field().clone())
}

/// Run a short read-only query against the active field without cloning its
/// height/biome buffers. Used by per-frame height queries on hot paths.
fn with_active_field<R>(f: impl FnOnce(&Field) -> R) -> R {
    match active_field_store().read() {
        Ok(guard) => f(&guard),
        Err(_) => f(default_field()),
    }
}

#[inline]
fn idx_in(grid: usize, x: usize, z: usize) -> usize {
    z * grid + x
}

/// Inclusive grid rect derived from a world-space brush/disk footprint.
/// Returns `None` when the footprint lies completely outside the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirtyRect {
    min_x: usize,
    max_x: usize,
    min_z: usize,
    max_z: usize,
}

fn dirty_rect_for_world_disk(
    grid: usize,
    world_size: f32,
    center_x: f32,
    center_z: f32,
    radius: f32,
) -> Option<DirtyRect> {
    if grid < 2 || !world_size.is_finite() || world_size <= 0.0 {
        return None;
    }
    let half = world_size * 0.5;
    let cell = world_size / (grid - 1) as f32;
    let radius = radius.max(0.0);
    // Normalise to the active field's own origin [-half, +half].
    let local_cx = center_x + half;
    let local_cz = center_z + half;
    // Completely outside the field plus brush margin? Nothing to dirty.
    let outside = local_cx + radius < 0.0
        || local_cx - radius > world_size
        || local_cz + radius < 0.0
        || local_cz - radius > world_size;
    if outside || !local_cx.is_finite() || !local_cz.is_finite() || !radius.is_finite() {
        return None;
    }
    let radius = radius.min(world_size);
    let min_x = ((local_cx - radius) / cell).floor() as isize - 1;
    let max_x = ((local_cx + radius) / cell).ceil() as isize + 1;
    let min_z = ((local_cz - radius) / cell).floor() as isize - 1;
    let max_z = ((local_cz + radius) / cell).ceil() as isize + 1;
    let max_cell = (grid - 1) as isize;
    let min_x = min_x.clamp(0, max_cell) as usize;
    let max_x = max_x.clamp(0, max_cell) as usize;
    let min_z = min_z.clamp(0, max_cell) as usize;
    let max_z = max_z.clamp(0, max_cell) as usize;
    if min_x > max_x || min_z > max_z {
        return None;
    }
    Some(DirtyRect {
        min_x,
        max_x,
        min_z,
        max_z,
    })
}

/// Dirty rect expanded by one cell along XZ so finite-difference normals of
/// adjacent untouched vertices also reflect the height change.
fn normal_dirty_rect(rect: DirtyRect, grid: usize) -> DirtyRect {
    DirtyRect {
        min_x: rect.min_x.saturating_sub(1),
        max_x: (rect.max_x + 1).min(grid - 1),
        min_z: rect.min_z.saturating_sub(1),
        max_z: (rect.max_z + 1).min(grid - 1),
    }
}

/// Install a world field generated from a NewWorld draft as the active sandbox terrain.
pub fn install_generated_field(field: &GeneratedTerrainField) {
    let installed = Field::from_generated(field);
    if let Ok(mut active) = active_field_store().write() {
        *active = installed;
    }
}

/// Clear runtime terrain override and return to the deterministic default field.
pub fn reset_active_field() {
    if let Ok(mut active) = active_field_store().write() {
        *active = default_field().clone();
    }
}

#[must_use]
pub fn active_world_size() -> f32 {
    active_field().world_size
}

#[must_use]
pub fn active_height_scale() -> f32 {
    active_field().height_scale
}

#[must_use]
pub fn active_water_level() -> f32 {
    active_field().water_level
}

impl Field {
    fn from_generated(field: &GeneratedTerrainField) -> Self {
        Self {
            grid: field.grid.max(2),
            world_size: field.world_extent_m.max(1.0),
            height_scale: field.height_scale.max(1.0),
            water_level: field.water_level_m,
            height: field.heights.clone(),
            biome: field.biomes.clone(),
        }
    }

    fn sample_height(&self, x: f32, z: f32) -> f32 {
        let g = self.grid;
        let cell = self.world_size / (g - 1) as f32;
        let gx = (x / cell).clamp(0.0, (g - 1) as f32);
        let gz = (z / cell).clamp(0.0, (g - 1) as f32);
        let x0 = gx.floor() as usize;
        let z0 = gz.floor() as usize;
        let x1 = (x0 + 1).min(g - 1);
        let z1 = (z0 + 1).min(g - 1);
        let tx = gx - x0 as f32;
        let tz = gz - z0 as f32;
        let a = lerp(
            self.height[idx_in(g, x0, z0)],
            self.height[idx_in(g, x1, z0)],
            tx,
        );
        let b = lerp(
            self.height[idx_in(g, x0, z1)],
            self.height[idx_in(g, x1, z1)],
            tx,
        );
        lerp(a, b, tz)
    }

    fn fd_normal(&self, x: usize, z: usize, cell: f32) -> [f32; 3] {
        let g = self.grid;
        let xl = self.height[idx_in(g, x.saturating_sub(1), z)];
        let xr = self.height[idx_in(g, (x + 1).min(g - 1), z)];
        let zl = self.height[idx_in(g, x, z.saturating_sub(1))];
        let zr = self.height[idx_in(g, x, (z + 1).min(g - 1))];
        let dx = (xr - xl) / (2.0 * cell);
        let dz = (zr - zl) / (2.0 * cell);
        let n = Vec3::new(-dx, 1.0, -dz).normalize();
        [n.x, n.y, n.z]
    }
}

// ---------------------------------------------------------------------------
// Public API (signatures preserved for decorations/sim_bridge/atmosphere/etc.)
// ---------------------------------------------------------------------------

/// Build the active terrain mesh with positions, finite-difference normals,
/// biome vertex colours, tiled UVs and indices.
pub fn terrain_mesh() -> Mesh {
    terrain_mesh_for_field(&active_field())
}

fn terrain_mesh_for_field(f: &Field) -> Mesh {
    let grid = f.grid;
    let mut positions = Vec::with_capacity(grid * grid);
    let mut normals = Vec::with_capacity(grid * grid);
    let mut colors = Vec::with_capacity(grid * grid);
    let mut uvs = Vec::with_capacity(grid * grid);
    let half = f.world_size * 0.5;
    let cell = f.world_size / (grid - 1) as f32;

    for z in 0..grid {
        for x in 0..grid {
            let h = f.height[idx_in(grid, x, z)];
            let wx = x as f32 * cell;
            let wz = z as f32 * cell;
            positions.push([wx - half, h, wz - half]);
            let n = f.fd_normal(x, z, cell);
            let slope = (1.0 - n[1].clamp(0.0, 1.0)).max(0.0);
            normals.push(n);
            colors.push(biome_color_for_field_with_slope(
                f.biome[idx_in(grid, x, z)],
                h,
                f.height_scale,
                slope,
                f.water_level,
            ));
            uvs.push([wx / 16.0, wz / 16.0]);
        }
    }

    let mut indices = Vec::with_capacity((grid - 1) * (grid - 1) * 6);
    for z in 0..grid - 1 {
        for x in 0..grid - 1 {
            let i = (z * grid + x) as u32;
            let g = grid as u32;
            indices.extend_from_slice(&[i, i + g, i + 1, i + 1, i + g, i + g + 1]);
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

/// Perfectly flat underside bedrock slab at `y = -4.0` with downward-facing
/// (`-Y`) normals so the underside of the world is unmistakable.
pub fn bedrock_underside_mesh() -> Mesh {
    bedrock_underside_mesh_for_size(active_world_size())
}

pub fn bedrock_underside_mesh_for_size(world_size: f32) -> Mesh {
    let half = world_size * 0.5;
    let y = -4.0;
    // Clockwise from +Y = counter-clockwise from -Y (visible from underneath).
    let positions = vec![
        [-half, y, -half],
        [half, y, -half],
        [half, y, half],
        [-half, y, half],
    ];
    let normals = vec![[0.0, -1.0, 0.0]; 4];
    let uvs = vec![[0.0, 0.0], [8.0, 0.0], [8.0, 8.0], [0.0, 8.0]];
    let indices = vec![0u32, 1, 2, 0, 2, 3];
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

/// Watertight terrain side skirts down to bedrock for the active field.
pub fn terrain_edge_skirt_mesh() -> Mesh {
    terrain_edge_skirt_mesh_for_field(&active_field())
}

/// Marker for sandbox terrain entities. `kind` distinguishes the mutable
/// surface mesh from skirt/bedrock/water so standalone tool systems can
/// replace only the surface mesh while rebuild_sandbox_world can still despawn
/// the whole group via `With<SandboxTerrain>`.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxTerrain(pub SandboxTerrainKind);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxTerrainKind {
    Surface,
    Skirt,
    Bedrock,
    Water,
}

/// Snapshot of the active terrain field for standalone (non-voxel) mutation.
#[derive(Clone, Debug)]
pub struct TerrainFieldData {
    pub grid: usize,
    pub world_size: f32,
    pub height_scale: f32,
    pub water_level: f32,
    pub heights: Vec<f32>,
    pub biomes: Vec<u8>,
}

impl TerrainFieldData {
    #[must_use]
    pub fn idx(&self, x: usize, z: usize) -> usize {
        z * self.grid + x
    }

    #[must_use]
    pub fn in_bounds(&self, x: usize, z: usize) -> bool {
        x < self.grid && z < self.grid
    }

    /// World-space XZ (mesh is centered around origin) -> grid cell.
    #[must_use]
    pub fn world_to_cell(&self, x: f32, z: f32) -> Option<(usize, usize)> {
        let half = self.world_size * 0.5;
        let lx = x + half;
        let lz = z + half;
        if lx < 0.0 || lz < 0.0 || lx > self.world_size || lz > self.world_size {
            return None;
        }
        let cell = self.world_size / (self.grid - 1) as f32;
        let gx = ((lx / cell).round() as isize).clamp(0, (self.grid - 1) as isize) as usize;
        let gz = ((lz / cell).round() as isize).clamp(0, (self.grid - 1) as isize) as usize;
        Some((gx, gz))
    }

    #[must_use]
    pub fn sample_height(&self, x: f32, z: f32) -> f32 {
        self.as_field().sample_height(x, z)
    }

    #[must_use]
    pub fn surface_mesh(&self) -> Mesh {
        terrain_mesh_for_field(&self.as_field())
    }

    #[must_use]
    pub fn skirt_mesh(&self) -> Mesh {
        terrain_edge_skirt_mesh_for_field(&self.as_field())
    }

    fn as_field(&self) -> Field {
        Field {
            grid: self.grid,
            world_size: self.world_size,
            height_scale: self.height_scale,
            water_level: self.water_level,
            height: self.heights.clone(),
            biome: self.biomes.clone(),
        }
    }

    pub fn set_height(&mut self, x: usize, z: usize, h: f32) {
        if self.in_bounds(x, z) {
            let i = self.idx(x, z);
            self.heights[i] = h.clamp(0.0, self.height_scale);
        }
    }

    pub fn add_height(&mut self, x: usize, z: usize, dh: f32) {
        if self.in_bounds(x, z) {
            let i = self.idx(x, z);
            self.heights[i] = (self.heights[i] + dh).clamp(0.0, self.height_scale);
        }
    }

    pub fn set_biome(&mut self, x: usize, z: usize, biome: u8) {
        if self.in_bounds(x, z) {
            let i = self.idx(x, z);
            self.biomes[i] = biome;
        }
    }

    #[must_use]
    pub fn height_at(&self, x: usize, z: usize) -> f32 {
        if self.in_bounds(x, z) {
            self.heights[self.idx(x, z)]
        } else {
            0.0
        }
    }

    #[must_use]
    pub fn biome_at(&self, x: usize, z: usize) -> u8 {
        if self.in_bounds(x, z) {
            self.biomes[self.idx(x, z)]
        } else {
            B_DEEP_OCEAN
        }
    }
}

/// Snapshot the active terrain field.
#[must_use]
pub fn snapshot_active_field() -> TerrainFieldData {
    let f = active_field();
    TerrainFieldData {
        grid: f.grid,
        world_size: f.world_size,
        height_scale: f.height_scale,
        water_level: f.water_level,
        heights: f.height,
        biomes: f.biome,
    }
}

/// Install terrain field data as the active field.
pub fn install_terrain_field_data(data: TerrainFieldData) {
    let field = Field {
        grid: data.grid,
        world_size: data.world_size,
        height_scale: data.height_scale,
        water_level: data.water_level,
        height: data.heights,
        biome: data.biomes,
    };
    if let Ok(mut active) = active_field_store().write() {
        *active = field;
    }
}

/// Mutate the active terrain field and return the rebuilt surface mesh.
/// Also updates the active field so terrain_height() sees the new values.
pub fn mutate_active_field_and_remesh(mut mutate: impl FnMut(&mut TerrainFieldData)) -> Mesh {
    let mut data = snapshot_active_field();
    mutate(&mut data);
    let mesh = data.surface_mesh();
    install_terrain_field_data(data);
    mesh
}

/// Mutate the active terrain field and update only the dirty mesh region in place.
///
/// This avoids full mesh/index rebuilds for local brush/disaster strokes.
/// The dirty rect is derived from `(center_x, center_z, radius)` in world space.
pub fn mutate_active_field_dirty_rect<F>(
    center_x: f32,
    center_z: f32,
    radius: f32,
    mesh: &mut Mesh,
    mut f: F,
) where
    F: FnMut(&mut TerrainFieldData),
{
    // One short read lease to snapshot the grid geometry and clone the two
    // buffers, then release it before running the mutation callback.
    let mut data = snapshot_active_field();
    let grid = data.grid;
    if grid < 2 || data.heights.len() != grid * grid || data.biomes.len() != grid * grid {
        f(&mut data);
        install_terrain_field_data(data);
        return;
    }

    let rect = dirty_rect_for_world_disk(
        grid,
        data.world_size,
        center_x,
        center_z,
        radius,
    );
    // Before buffer holds only the dirty rect, not a second full field clone.
    let before_rect = rect.map(|r| capture_rect(&data, r));
    f(&mut data);

    // Single short write lease at the end: mutate only the changed cells in
    // place while holding the lock as briefly as possible.
    let changed = match active_field_store().write() {
        Ok(mut active) => (|| {
            if active.grid != grid
                || active.world_size.to_bits() != data.world_size.to_bits()
                || active.height.len() != data.heights.len()
                || active.biome.len() != data.biomes.len()
            {
                return None;
            }
            let before = before_rect.as_ref()?;
            let changed = changed_rect_from_capture(&data, before)?;
            for z in changed.min_z..=changed.max_z {
                let row = z * grid;
                for x in changed.min_x..=changed.max_x {
                    let i = row + x;
                    let h = data.heights[i];
                    let b = data.biomes[i];
                    if active.height[i] != h {
                        active.height[i] = h;
                    }
                    if active.biome[i] != b {
                        active.biome[i] = b;
                    }
                }
            }
            Some(changed)
        })(),
        Err(_) => None,
    };

    let Some(changed) = changed else {
        return;
    };

    let cell = data.world_size / (grid - 1) as f32;
    let half = data.world_size * 0.5;
    let height_scale = data.height_scale;
    let n_rect = normal_dirty_rect(changed, grid);

    // Positions (in-place, normal border so adjacent shading is consistent).
    if let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    {
        for z in n_rect.min_z..=n_rect.max_z {
            let row = z * grid;
            let wz = z as f32 * cell - half;
            for x in n_rect.min_x..=n_rect.max_x {
                let i = row + x;
                if i >= positions.len() {
                    continue;
                }
                positions[i] = [x as f32 * cell - half, data.heights[i], wz];
            }
        }
    } else {
        return;
    }

    // Normals (in-place, includes 1-cell border).
    if let Some(bevy::mesh::VertexAttributeValues::Float32x3(normals)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL)
    {
        for z in n_rect.min_z..=n_rect.max_z {
            let row = z * grid;
            for x in n_rect.min_x..=n_rect.max_x {
                let i = row + x;
                if i < normals.len() {
                    normals[i] = fd_normal_for_data(&data, x, z, cell);
                }
            }
        }
    }

    // Colors (in-place, changed cells only).
    if let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR)
    {
        for z in changed.min_z..=changed.max_z {
            let row = z * grid;
            for x in changed.min_x..=changed.max_x {
                let i = row + x;
                if i < colors.len() {
                    colors[i] = biome_color_for_field_with_slope(
                        data.biomes[i],
                        data.heights[i],
                        height_scale,
                        (1.0 - fd_normal_for_data(&data, x, z, cell)[1].clamp(0.0, 1.0)).max(0.0),
                        data.water_level,
                    );
                }
            }
        }
    }
}

/// Copy the height/biome values inside `rect` out of `data` for a cheap
/// before/after diff without cloning the whole field.
fn capture_rect(data: &TerrainFieldData, rect: DirtyRect) -> (DirtyRect, Vec<f32>, Vec<u8>) {
    let grid = data.grid;
    let width = rect.max_x - rect.min_x + 1;
    let mut heights = Vec::with_capacity(width * (rect.max_z - rect.min_z + 1));
    let mut biomes = Vec::with_capacity(width * (rect.max_z - rect.min_z + 1));
    for z in rect.min_z..=rect.max_z {
        let row = z * grid;
        for x in rect.min_x..=rect.max_x {
            let i = row + x;
            heights.push(data.heights[i]);
            biomes.push(data.biomes[i]);
        }
    }
    (rect, heights, biomes)
}

/// Diff a captured pre-mutation rect against the post-mutation field.
fn changed_rect_from_capture(
    after: &TerrainFieldData,
    capture: &(DirtyRect, Vec<f32>, Vec<u8>),
) -> Option<DirtyRect> {
    let (rect, before_h, before_b) = capture;
    if after.grid < 2 || rect.max_x >= after.grid || rect.max_z >= after.grid {
        return None;
    }
    let grid = after.grid;
    let width = rect.max_x - rect.min_x + 1;
    let mut min_x = grid;
    let mut max_x = 0;
    let mut min_z = grid;
    let mut max_z = 0;
    for z in rect.min_z..=rect.max_z {
        let row = z * grid;
        let off = (z - rect.min_z) * width;
        for x in rect.min_x..=rect.max_x {
            let k = off + (x - rect.min_x);
            if k >= before_h.len() || k >= before_b.len() {
                return None;
            }
            let i = row + x;
            if i >= after.heights.len() || i >= after.biomes.len() {
                return None;
            }
            if before_h[k] != after.heights[i] || before_b[k] != after.biomes[i] {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_z = min_z.min(z);
                max_z = max_z.max(z);
            }
        }
    }
    if min_x > max_x || min_z > max_z {
        return None;
    }
    Some(DirtyRect {
        min_x,
        max_x,
        min_z,
        max_z,
    })
}

fn fd_normal_for_data(data: &TerrainFieldData, x: usize, z: usize, cell: f32) -> [f32; 3] {
    let g = data.grid;
    let xl = data.heights[idx_in(g, x.saturating_sub(1), z)];
    let xr = data.heights[idx_in(g, (x + 1).min(g - 1), z)];
    let zl = data.heights[idx_in(g, x, z.saturating_sub(1))];
    let zr = data.heights[idx_in(g, x, (z + 1).min(g - 1))];
    let dx = (xr - xl) / (2.0 * cell);
    let dz = (zr - zl) / (2.0 * cell);
    let n = Vec3::new(-dx, 1.0, -dz).normalize();
    [n.x, n.y, n.z]
}

/// Mutate the active terrain field and return rebuilt surface+skirt meshes.
pub fn mutate_active_field_and_remesh_all(
    mut mutate: impl FnMut(&mut TerrainFieldData),
) -> (Mesh, Mesh, f32, f32) {
    let mut data = snapshot_active_field();
    mutate(&mut data);
    let surface = data.surface_mesh();
    let skirt = data.skirt_mesh();
    let water_level = data.water_level;
    let world_size = data.world_size;
    install_terrain_field_data(data);
    (surface, skirt, water_level, world_size)
}

/// Rebuild meshes for the current active field without mutating it.
#[must_use]
pub fn rebuild_active_terrain_meshes() -> (Mesh, Mesh, f32, f32) {
    let data = snapshot_active_field();
    (
        data.surface_mesh(),
        data.skirt_mesh(),
        data.water_level,
        data.world_size,
    )
}

/// Apply a terraform brush stamp to the active heightfield (standalone non-voxel path).
/// `op`: 0=raise,1=lower,2=level,3=smooth,4=flatten,5=add_land,6=dig_ocean,7=raise_mountain,8=drop_biome.
pub fn apply_terraform_to_active_field(
    center: [f32; 3],
    radius: f32,
    strength: f32,
    op: u8,
    target_height: f32,
    biome_id: u8,
) {
    let mut data = snapshot_active_field();
    let Some((cx, cz)) = data.world_to_cell(center[0], center[2]) else {
        return;
    };
    let cell = data.world_size / (data.grid - 1) as f32;
    let r_cells = ((radius / cell).ceil() as i32).max(1);
    let (cx, cz) = (cx as i32, cz as i32);
    for dz in -r_cells..=r_cells {
        for dx in -r_cells..=r_cells {
            let (x, z) = (cx + dx, cz + dz);
            if x < 0 || z < 0 || x >= data.grid as i32 || z >= data.grid as i32 {
                continue;
            }
            let (x, z) = (x as usize, z as usize);
            let wx = x as f32 * cell - data.world_size * 0.5;
            let wz = z as f32 * cell - data.world_size * 0.5;
            let dist = ((wx - center[0]).powi(2) + (wz - center[2]).powi(2)).sqrt();
            if dist > radius {
                continue;
            }
            let w = (1.0 - dist / radius.max(0.001)).powi(2);
            match op {
                0 | 5 => data.add_height(x, z, strength.abs() * w),
                1 | 6 => data.add_height(x, z, -(strength.abs() * w)),
                7 => data.add_height(x, z, strength.abs() * 2.0 * w),
                2 | 4 => {
                    let cur = data.height_at(x, z);
                    let delta = ((target_height - cur) * (0.2 + 0.8 * w))
                        .clamp(-strength.abs(), strength.abs());
                    data.add_height(x, z, delta);
                }
                3 => {
                    let cur = data.height_at(x, z);
                    let mut sum = 0.0f32;
                    let mut n = 0.0f32;
                    for oz in -1i32..=1 {
                        for ox in -1i32..=1 {
                            let (nx, nz) = (x as i32 + ox, z as i32 + oz);
                            if nx >= 0
                                && nz >= 0
                                && (nx as usize) < data.grid
                                && (nz as usize) < data.grid
                            {
                                sum += data.height_at(nx as usize, nz as usize);
                                n += 1.0;
                            }
                        }
                    }
                    let avg = if n > 0.0 { sum / n } else { cur };
                    let delta =
                        ((avg - cur) * (0.15 + 0.85 * w)).clamp(-strength.abs(), strength.abs());
                    data.add_height(x, z, delta);
                }
                8 => {
                    if w > 0.2 {
                        data.set_biome(x, z, biome_id);
                    }
                }
                _ => {}
            }
        }
    }
    install_terrain_field_data(data);
}

/// Apply a disaster to the active heightfield (standalone non-voxel path).
/// kind: 0=meteor,1=flood,2=quake,3=storm,4=wildfire,5=plague
pub fn apply_disaster_to_active_field(center: [f32; 3], kind: u8) {
    let mut data = snapshot_active_field();
    let Some((cx, cz)) = data.world_to_cell(center[0], center[2]) else {
        return;
    };
    let cell = data.world_size / (data.grid - 1) as f32;
    let radius = match kind {
        0 => 7.0,
        1 => 9.0,
        2 => 8.0,
        3 => 14.0,
        4 => 8.0,
        _ => 0.0,
    };
    if radius <= 0.0 {
        return;
    }
    let r_cells = ((radius / cell).ceil() as i32).max(1);
    let (cx, cz) = (cx as i32, cz as i32);
    for dz in -r_cells..=r_cells {
        for dx in -r_cells..=r_cells {
            let (x, z) = (cx + dx, cz + dz);
            if x < 0 || z < 0 || x >= data.grid as i32 || z >= data.grid as i32 {
                continue;
            }
            let (x, z) = (x as usize, z as usize);
            let wx = x as f32 * cell - data.world_size * 0.5;
            let wz = z as f32 * cell - data.world_size * 0.5;
            let dist = ((wx - center[0]).powi(2) + (wz - center[2]).powi(2)).sqrt();
            if dist > radius {
                continue;
            }
            let w = (1.0 - dist / radius.max(0.001)).powi(2);
            match kind {
                0 => {
                    data.add_height(x, z, -(radius * 0.35 * w));
                    if w > 0.5 {
                        data.set_biome(x, z, B_ROCK);
                    }
                }
                1 => {
                    let wl = data.water_level - 0.2;
                    let cur = data.height_at(x, z);
                    if cur > wl {
                        data.add_height(x, z, -((cur - wl) * 0.25 * w));
                    }
                    if w > 0.4 {
                        data.set_biome(x, z, B_DEEP_OCEAN);
                    }
                }
                2 => {
                    let delta = ((dx as f32 * 1.7 + dz as f32 * 0.9).sin() * 1.5 - 1.0) * w;
                    data.add_height(x, z, delta);
                }
                3 => {
                    data.add_height(x, z, -0.3 * w);
                }
                4 => {
                    if w > 0.3 {
                        data.set_biome(x, z, B_ROCK);
                    }
                }
                _ => {}
            }
        }
    }
    install_terrain_field_data(data);
}

/// Apply a material paint stamp to the active heightfield (standalone non-voxel path).
/// mode: 0=replace biome, 1=additive raise+biome, 2=erase (lower toward water).
pub fn apply_material_to_active_field(
    center: [f32; 3],
    radius: f32,
    mode: u8,
    material_name: &str,
) {
    let mut data = snapshot_active_field();
    let Some((cx, cz)) = data.world_to_cell(center[0], center[2]) else {
        return;
    };
    let biome = biome_for_material_name(material_name);
    let cell = data.world_size / (data.grid - 1) as f32;
    let r_cells = ((radius / cell).ceil() as i32).max(1);
    let (cx, cz) = (cx as i32, cz as i32);
    for dz in -r_cells..=r_cells {
        for dx in -r_cells..=r_cells {
            let (x, z) = (cx + dx, cz + dz);
            if x < 0 || z < 0 || x >= data.grid as i32 || z >= data.grid as i32 {
                continue;
            }
            let (x, z) = (x as usize, z as usize);
            let wx = x as f32 * cell - data.world_size * 0.5;
            let wz = z as f32 * cell - data.world_size * 0.5;
            let dist = ((wx - center[0]).powi(2) + (wz - center[2]).powi(2)).sqrt();
            if dist > radius {
                continue;
            }
            let w = (1.0 - dist / radius.max(0.001)).powi(2);
            match mode {
                1 => {
                    data.add_height(x, z, 0.8 * w);
                    if w > 0.25 {
                        data.set_biome(x, z, biome);
                    }
                }
                2 => {
                    data.add_height(x, z, -0.8 * w);
                    if w > 0.25 {
                        data.set_biome(x, z, B_DEEP_OCEAN);
                    }
                }
                _ => {
                    if w > 0.15 {
                        data.set_biome(x, z, biome);
                    }
                }
            }
        }
    }
    install_terrain_field_data(data);
}

fn biome_for_material_name(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    if n.contains("water") {
        return B_DEEP_OCEAN;
    }
    if n.contains("sand") {
        return B_BEACH;
    }
    if n.contains("snow") || n.contains("ice") {
        return B_SNOW;
    }
    if n.contains("stone")
        || n.contains("rock")
        || n.contains("granite")
        || n.contains("lava")
        || n.contains("ash")
    {
        return B_ROCK;
    }
    if n.contains("dirt") || n.contains("soil") || n.contains("clay") {
        return B_TUNDRA;
    }
    B_GRASSLAND
}

/// Dirty flag for sandbox terrain mesh refresh after standalone tool mutations.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TerrainMeshDirty(pub bool);

/// Refresh sandbox terrain surface+skirt meshes when a standalone tool mutates
/// the active terrain field.
pub fn refresh_sandbox_terrain_mesh(
    mut dirty: ResMut<TerrainMeshDirty>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut query: Query<(&SandboxTerrain, &mut Mesh3d)>,
) {
    if !dirty.0 {
        return;
    }
    dirty.0 = false;
    let (surface, skirt, _water_level, _world_size) = rebuild_active_terrain_meshes();
    let surface_handle = meshes.add(surface);
    let skirt_handle = meshes.add(skirt);
    for (marker, mut mesh) in &mut query {
        match marker.0 {
            SandboxTerrainKind::Surface => mesh.0 = surface_handle.clone(),
            SandboxTerrainKind::Skirt => mesh.0 = skirt_handle.clone(),
            SandboxTerrainKind::Bedrock | SandboxTerrainKind::Water => {}
        }
    }
}

fn terrain_edge_skirt_mesh_for_field(f: &Field) -> Mesh {
    let g = f.grid;
    let half = f.world_size * 0.5;
    let cell = f.world_size / (g - 1) as f32;
    let y_bottom = -4.0;
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let mut push_quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3], n: [f32; 3]| {
        let base = positions.len() as u32;
        positions.extend_from_slice(&[a, b, c, d]);
        normals.extend(std::iter::repeat_n(n, 4));
        let top = a[1].max(b[1]);
        let color = biome_color_for_field(BEDROCK_BIOME, top, f.height_scale);
        colors.extend(std::iter::repeat_n(color, 4));
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    // North edge (z = 0, outward -Z)
    for x in 0..(g - 1) {
        let wx0 = x as f32 * cell - half;
        let wx1 = (x + 1) as f32 * cell - half;
        let wz = -half;
        let h0 = f.height[idx_in(g, x, 0)];
        let h1 = f.height[idx_in(g, x + 1, 0)];
        push_quad(
            [wx0, y_bottom, wz],
            [wx1, y_bottom, wz],
            [wx1, h1, wz],
            [wx0, h0, wz],
            [0.0, 0.0, -1.0],
        );
    }
    // South edge (z = grid-1, outward +Z)
    for x in 0..(g - 1) {
        let wx0 = x as f32 * cell - half;
        let wx1 = (x + 1) as f32 * cell - half;
        let wz = half;
        let z = g - 1;
        let h0 = f.height[idx_in(g, x, z)];
        let h1 = f.height[idx_in(g, x + 1, z)];
        push_quad(
            [wx1, y_bottom, wz],
            [wx0, y_bottom, wz],
            [wx0, h0, wz],
            [wx1, h1, wz],
            [0.0, 0.0, 1.0],
        );
    }
    // West edge (x = 0, outward -X)
    for z in 0..(g - 1) {
        let wz0 = z as f32 * cell - half;
        let wz1 = (z + 1) as f32 * cell - half;
        let wx = -half;
        let h0 = f.height[idx_in(g, 0, z)];
        let h1 = f.height[idx_in(g, 0, z + 1)];
        push_quad(
            [wx, y_bottom, wz1],
            [wx, y_bottom, wz0],
            [wx, h0, wz0],
            [wx, h1, wz1],
            [-1.0, 0.0, 0.0],
        );
    }
    // East edge (x = grid-1, outward +X)
    for z in 0..(g - 1) {
        let wz0 = z as f32 * cell - half;
        let wz1 = (z + 1) as f32 * cell - half;
        let wx = half;
        let x = g - 1;
        let h0 = f.height[idx_in(g, x, z)];
        let h1 = f.height[idx_in(g, x, z + 1)];
        push_quad(
            [wx, y_bottom, wz0],
            [wx, y_bottom, wz1],
            [wx, h1, wz1],
            [wx, h0, wz0],
            [1.0, 0.0, 0.0],
        );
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

/// Procedural dark basalt bedrock material with glowing emissive lava veins.
pub fn bedrock_underside_material(
    images: &mut Assets<Image>,
    materials: &mut Assets<StandardMaterial>,
) -> Handle<StandardMaterial> {
    use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    const SIZE: usize = 128;
    let mut albedo = vec![0u8; SIZE * SIZE * 4];
    let mut emissive = vec![0u8; SIZE * SIZE * 4];

    for py in 0..SIZE {
        for px in 0..SIZE {
            let u = px as f32 / SIZE as f32;
            let v = py as f32 / SIZE as f32;
            // Ridged lava crack pattern (tileable via sin/cos domain).
            let a =
                (u * std::f32::consts::TAU).sin() * 1.7 + (v * std::f32::consts::TAU).cos() * 1.3;
            let b = ((u + v) * std::f32::consts::TAU * 2.0).sin() * 0.8
                + ((u - v) * std::f32::consts::TAU * 3.0).cos() * 0.5;
            let ridge = 1.0 - (a * 0.5 + b * 0.5).abs().clamp(0.0, 1.0);
            let vein = ridge.powf(7.0);
            let grain = hash(px as f32 * 0.7, py as f32 * 0.9) * 0.08;

            let i = (py * SIZE + px) * 4;
            // Dark charcoal basalt with glowing orange-red veins.
            let r = (0.05 + grain + vein * 0.90).clamp(0.0, 1.0);
            let g = (0.05 + grain + vein * 0.25).clamp(0.0, 1.0);
            let b_col = (0.06 + grain + vein * 0.04).clamp(0.0, 1.0);
            albedo[i] = (r * 255.0) as u8;
            albedo[i + 1] = (g * 255.0) as u8;
            albedo[i + 2] = (b_col * 255.0) as u8;
            albedo[i + 3] = 255;

            emissive[i] = (vein * 255.0) as u8;
            emissive[i + 1] = ((vein * vein) * 140.0) as u8;
            emissive[i + 2] = ((vein * vein * vein) * 35.0) as u8;
            emissive[i + 3] = 255;
        }
    }

    let make_img = |data: Vec<u8>| {
        let mut img = Image::new(
            Extent3d {
                width: SIZE as u32,
                height: SIZE as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            data,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            address_mode_v: ImageAddressMode::Repeat,
            ..default()
        });
        img
    };

    let albedo_h = images.add(make_img(albedo));
    let emissive_h = images.add(make_img(emissive));
    materials.add(StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(albedo_h),
        emissive: LinearRgba::rgb(6.0, 1.6, 0.25),
        emissive_texture: Some(emissive_h),
        perceptual_roughness: 0.92,
        metallic: 0.05,
        ..default()
    })
}

/// Sample procedural terrain surface height at mesh-space XZ (0..[`WORLD_SIZE`]).
#[must_use]
pub fn terrain_surface_y(x: f32, z: f32) -> f32 {
    with_active_field(|f| {
        terrain_height_in_field(f, x.clamp(0.0, f.world_size), z.clamp(0.0, f.world_size))
    })
}

/// Final (post-erosion) terrain height at mesh-space XZ, bilinearly sampled
/// from the cached field so decorations/civilians seat exactly on the surface.
pub fn terrain_height(x: f32, z: f32) -> f32 {
    with_active_field(|f| terrain_height_in_field(f, x, z))
}

fn terrain_height_in_field(f: &Field, x: f32, z: f32) -> f32 {
    f.sample_height(x.clamp(0.0, f.world_size), z.clamp(0.0, f.world_size))
}

/// Legacy height-banded palette, kept exported for callers that colour by
/// elevation alone (e.g. materials gradient documentation). Biome colouring
/// in the mesh uses [`biome_color`] instead.
/// Map terrain elevation to a PBR [`crate::materials::Biome`] height band.
///
/// Only compiled with `pbr-textures`; uses the same normalised thresholds as
/// [`crate::materials::Biome::from_height_norm`].
#[cfg(feature = "pbr-textures")]
#[must_use]
pub fn pbr_biome_at_height(height: f32) -> crate::materials::Biome {
    crate::materials::Biome::from_height_norm(height / active_height_scale().max(1.0))
}

pub fn color_for_height(height: f32) -> [f32; 4] {
    let t = height / active_height_scale().max(1.0);
    if t < active_water_level() / active_height_scale().max(1.0) {
        [0.20, 0.40, 0.86, 1.0]
    } else if t < 0.36 {
        [0.86, 0.78, 0.52, 1.0]
    } else if t < 0.56 {
        [0.28, 0.58, 0.24, 1.0]
    } else if t < 0.72 {
        [0.12, 0.34, 0.12, 1.0]
    } else if t < 0.88 {
        [0.50, 0.50, 0.52, 1.0]
    } else {
        [0.97, 0.97, 0.97, 1.0]
    }
}

// ---------------------------------------------------------------------------
// Field generation pipeline
// ---------------------------------------------------------------------------

fn generate_field() -> Field {
    let mut height = vec![0.0_f32; GRID * GRID];
    let cell = DEFAULT_WORLD_SIZE / (GRID - 1) as f32;
    for z in 0..GRID {
        for x in 0..GRID {
            let wx = x as f32 * cell;
            let wz = z as f32 * cell;
            height[idx_in(GRID, x, z)] = raw_elevation(wx, wz);
        }
    }
    erode_thermal(&mut height, 28);
    let flow = flow_accumulation(&height);
    carve_rivers(&mut height, &flow);
    let biome = classify_all(&height, &flow);
    Field {
        grid: GRID,
        world_size: DEFAULT_WORLD_SIZE,
        height_scale: DEFAULT_HEIGHT_SCALE,
        water_level: DEFAULT_WATER_LEVEL,
        height,
        biome,
    }
}

/// Raw (pre-erosion) elevation in metres for mesh-space world XZ.
fn raw_elevation(wx: f32, wz: f32) -> f32 {
    let nx = wx / DEFAULT_WORLD_SIZE;
    let nz = wz / DEFAULT_WORLD_SIZE;
    let mask = continental_mask(nx, nz);
    if mask <= 0.0 {
        // Ocean floor: dip below sea level, deeper further from shore.
        return (DEFAULT_WATER_LEVEL - SHALLOW_BAND - (-mask) * 0.22 * DEFAULT_HEIGHT_SCALE)
            .max(0.0);
    }
    let base = fbm(nx * 4.5, nz * 4.5, 7, 2.0, 0.5, SEED ^ 0x1111);
    let hills = fbm(nx * 16.0, nz * 16.0, 4, 2.0, 0.5, SEED ^ 0x2222) * 0.18;
    let mountains = ridged_ranges(nx, nz);
    // Land sits above sea level; lowlands dominate, ranges spike upward.
    let land01 = (base * 0.45 + hills + mountains).clamp(0.0, 1.0);
    let coast = mask.min(0.18) / 0.18; // ramp up from shoreline over a margin
    DEFAULT_WATER_LEVEL + coast * land01 * (DEFAULT_HEIGHT_SCALE - DEFAULT_WATER_LEVEL)
}

/// Continental land/ocean field via domain-warped low-frequency fBm.
/// Returns >0 on land (magnitude ~= inland distance), <=0 on ocean.
fn continental_mask(nx: f32, nz: f32) -> f32 {
    let warp = 0.55;
    let ax = fbm(nx * 2.0 + 5.2, nz * 2.0 + 1.3, 4, 2.0, 0.5, SEED ^ 0xA1) - 0.5;
    let az = fbm(nx * 2.0 + 9.7, nz * 2.0 + 4.8, 4, 2.0, 0.5, SEED ^ 0xB2) - 0.5;
    let sx = nx + warp * ax;
    let sz = nz + warp * az;
    let c = fbm(sx * 3.0, sz * 3.0, 6, 2.0, 0.5, SEED ^ 0xC3);
    // Sea-level threshold tuned for ~55-65% land before the edge taper.
    let mut m = c - 0.46;
    // Gentle ocean taper in the outermost ~8% (clean border).
    let edge = edge_falloff(nx, nz);
    m -= (1.0 - edge) * 0.6;
    m
}

/// 1.0 in the interior, ramping to 0 across the outer ~8% of each axis.
fn edge_falloff(nx: f32, nz: f32) -> f32 {
    let m = 0.08;
    let ex = (nx / m).min((1.0 - nx) / m).clamp(0.0, 1.0);
    let ez = (nz / m).min((1.0 - nz) / m).clamp(0.0, 1.0);
    smooth(ex.min(ez))
}

/// Ridged multifractal mountains, biased to lie along low-frequency tectonic
/// bands so ranges form distinct regions rather than blanketing the map.
fn ridged_ranges(nx: f32, nz: f32) -> f32 {
    let warp = fbm(nx * 1.5 + 2.0, nz * 1.5 + 7.0, 3, 2.0, 0.5, SEED ^ 0xD4) - 0.5;
    let band = fbm(nx * 2.2 + warp, nz * 2.2 - warp, 3, 2.0, 0.5, SEED ^ 0xE5);
    let belt = ((band - 0.5).abs() * 4.0).clamp(0.0, 1.0); // 0 on the ridge axis
    let tectonic = (1.0 - belt).powi(2); // strongest along the band centre
    let ridge = ridged_fbm(nx * 9.0, nz * 9.0, 6, SEED ^ 0xF6);
    ridge * tectonic * 0.85
}

/// Thermal erosion: iteratively shed material from cells whose drop to the
/// lowest neighbour exceeds the talus angle, depositing into that neighbour.
fn erode_thermal(height: &mut [f32], iterations: usize) {
    let cell = DEFAULT_WORLD_SIZE / (GRID - 1) as f32;
    let talus = 0.9 * cell; // max stable height difference per cell
    let factor = 0.45;
    let mut delta = vec![0.0_f32; height.len()];
    for _ in 0..iterations {
        delta.iter_mut().for_each(|d| *d = 0.0);
        for z in 1..GRID - 1 {
            for x in 1..GRID - 1 {
                erode_cell(height, &mut delta, x, z, talus, factor);
            }
        }
        for i in 0..height.len() {
            height[i] = (height[i] + delta[i]).max(0.0);
        }
    }
}

/// One cell's thermal contribution: push excess toward the steepest-down
/// neighbour (4-connected) past the talus threshold.
fn erode_cell(h: &[f32], delta: &mut [f32], x: usize, z: usize, talus: f32, factor: f32) {
    let here = h[idx_in(GRID, x, z)];
    let nbrs = [
        idx_in(GRID, x - 1, z),
        idx_in(GRID, x + 1, z),
        idx_in(GRID, x, z - 1),
        idx_in(GRID, x, z + 1),
    ];
    let mut lowest = usize::MAX;
    let mut max_drop = talus;
    for &n in &nbrs {
        let drop = here - h[n];
        if drop > max_drop {
            max_drop = drop;
            lowest = n;
        }
    }
    if lowest != usize::MAX {
        let move_amt = (max_drop - talus) * factor;
        delta[idx_in(GRID, x, z)] -= move_amt;
        delta[lowest] += move_amt;
    }
}

/// Cheap flow accumulation: each land cell sends one unit downhill along the
/// steepest descent; summed arrivals approximate drainage for river tinting.
fn flow_accumulation(height: &[f32]) -> Vec<f32> {
    let mut order: Vec<usize> = (0..height.len()).collect();
    // NaN heights must not panic the happy path — treat as equal so drainage
    // still runs over the finite remainder of the heightfield.
    order.sort_unstable_by(|&a, &b| {
        height[b]
            .partial_cmp(&height[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut flow = vec![1.0_f32; height.len()];
    for &i in &order {
        let (x, z) = (i % GRID, i / GRID);
        if x == 0 || z == 0 || x == GRID - 1 || z == GRID - 1 {
            continue;
        }
        if let Some(low) = steepest_down(height, x, z) {
            flow[low] += flow[i];
        }
    }
    flow
}

/// Index of the lowest 4-connected neighbour strictly below `(x,z)`, if any.
fn steepest_down(h: &[f32], x: usize, z: usize) -> Option<usize> {
    let here = h[idx_in(GRID, x, z)];
    let nbrs = [
        idx_in(GRID, x - 1, z),
        idx_in(GRID, x + 1, z),
        idx_in(GRID, x, z - 1),
        idx_in(GRID, x, z + 1),
    ];
    let mut best = None;
    let mut best_h = here;
    for &n in &nbrs {
        if h[n] < best_h {
            best_h = h[n];
            best = Some(n);
        }
    }
    best
}

/// Slightly carve channels where drainage is high and the cell is above water.
fn carve_rivers(height: &mut [f32], flow: &[f32]) {
    for i in 0..height.len() {
        if height[i] > DEFAULT_WATER_LEVEL && flow[i] > RIVER_FLOW {
            let carve = ((flow[i] - RIVER_FLOW) / RIVER_FLOW).min(1.0) * 2.5;
            height[i] = (height[i] - carve).max(DEFAULT_WATER_LEVEL - 0.5);
        }
    }
}

/// Drainage threshold (cells) above which a vertex reads as a river.
const RIVER_FLOW: f32 = 140.0;

// ---------------------------------------------------------------------------
// Biomes (Whittaker-style: temperature x moisture)
// ---------------------------------------------------------------------------

// Biome ids.
const B_DEEP_OCEAN: u8 = 0;
const B_SHALLOW_OCEAN: u8 = 1;
const B_BEACH: u8 = 2;
const B_DESERT: u8 = 3;
const B_SAVANNA: u8 = 4;
const B_GRASSLAND: u8 = 5;
const B_FOREST: u8 = 6;
const B_TAIGA: u8 = 7;
const B_TUNDRA: u8 = 8;
const B_ROCK: u8 = 9;
const B_SNOW: u8 = 10;
const B_RIVER: u8 = 11;

fn classify_all(height: &[f32], flow: &[f32]) -> Vec<u8> {
    let mut out = vec![0_u8; height.len()];
    for z in 0..GRID {
        for x in 0..GRID {
            let i = idx_in(GRID, x, z);
            out[i] = classify_biome(x, z, height[i], flow[i], height);
        }
    }
    out
}

/// Classify one cell by temperature (latitude - altitude lapse) and moisture
/// (proximity to water + prevailing-wind noise).
fn classify_biome(x: usize, z: usize, h: f32, flow: f32, height: &[f32]) -> u8 {
    if h < DEFAULT_WATER_LEVEL - SHALLOW_BAND {
        return B_DEEP_OCEAN;
    }
    if h < DEFAULT_WATER_LEVEL {
        return B_SHALLOW_OCEAN;
    }
    if h < DEFAULT_WATER_LEVEL + 1.5 {
        return B_BEACH;
    }
    if h > DEFAULT_WATER_LEVEL && flow > RIVER_FLOW {
        return B_RIVER;
    }
    let nx = x as f32 / (GRID - 1) as f32;
    let nz = z as f32 / (GRID - 1) as f32;
    let alt = (h - DEFAULT_WATER_LEVEL) / (DEFAULT_HEIGHT_SCALE - DEFAULT_WATER_LEVEL); // 0..1 above sea
    let lat = (nz - 0.5).abs() * 2.0; // 0 at equator, 1 at poles
    let temp =
        (1.0 - lat) - alt * 0.85 + (fbm(nx * 6.0, nz * 6.0, 3, 2.0, 0.5, SEED ^ 0x77) - 0.5) * 0.15;
    let moist = moisture(nx, nz, height);
    biome_from_climate(temp, moist, alt)
}

/// Moisture proxy: distance to nearby water modulated by a prevailing-wind
/// noise field, both in 0..1 (wetter near coasts / windward).
fn moisture(nx: f32, nz: f32, height: &[f32]) -> f32 {
    let cell = DEFAULT_WORLD_SIZE / (GRID - 1) as f32;
    let gx = (nx * (GRID - 1) as f32) as usize;
    let gz = (nz * (GRID - 1) as f32) as usize;
    let mut near = 1.0_f32;
    let r = 6;
    for dz in -r..=r {
        for dx in -r..=r {
            let sx = gx as i32 + dx;
            let sz = gz as i32 + dz;
            if sx < 0 || sz < 0 || sx >= GRID as i32 || sz >= GRID as i32 {
                continue;
            }
            if height[idx_in(GRID, sx as usize, sz as usize)] < DEFAULT_WATER_LEVEL {
                let d = ((dx * dx + dz * dz) as f32).sqrt() * cell;
                near = near.min(d / (r as f32 * cell));
            }
        }
    }
    let wind = fbm(nx * 5.0 + 3.0, nz * 5.0, 4, 2.0, 0.5, SEED ^ 0x88);
    ((1.0 - near) * 0.6 + wind * 0.4).clamp(0.0, 1.0)
}

/// Whittaker lookup: pick a land biome from temperature, moisture, altitude.
fn biome_from_climate(temp: f32, moist: f32, alt: f32) -> u8 {
    if alt > 0.82 {
        return if temp < 0.35 { B_SNOW } else { B_ROCK };
    }
    if temp < 0.18 {
        return B_TUNDRA;
    }
    if temp < 0.4 {
        return if moist > 0.45 { B_TAIGA } else { B_TUNDRA };
    }
    if temp > 0.72 && moist < 0.3 {
        return B_DESERT;
    }
    if temp > 0.6 && moist < 0.45 {
        return B_SAVANNA;
    }
    if moist > 0.55 {
        return B_FOREST;
    }
    B_GRASSLAND
}

/// Per-vertex colour for a biome id (saturated but natural), with a subtle
/// altitude shade so relief reads even within a single biome.
fn biome_color(biome: u8, h: f32) -> [f32; 4] {
    biome_color_for_field(biome, h, DEFAULT_HEIGHT_SCALE)
}

const BEDROCK_BIOME: u8 = B_ROCK;

fn biome_color_for_field(biome: u8, h: f32, height_scale: f32) -> [f32; 4] {
    biome_color_for_field_with_slope(biome, h, height_scale, 0.0, height_scale * 0.32)
}

fn biome_color_for_field_with_slope(
    biome: u8,
    h: f32,
    height_scale: f32,
    slope: f32,
    water_level: f32,
) -> [f32; 4] {
    let mut rgb = biome_rgb(biome, (h / height_scale.max(1.0)).clamp(0.0, 1.0));

    // Slope-based rock/scree exposure: steep ridges reveal stone and scree.
    let slope_t = ((slope - 0.18) / 0.42).clamp(0.0, 1.0);
    if slope_t > 0.0 && h > water_level + 0.8 {
        let rock = [0.50, 0.47, 0.43];
        let scree = [0.62, 0.58, 0.52];
        let rock_mix = if h > water_level + height_scale * 0.35 {
            rock
        } else {
            scree
        };
        let k = slope_t
            * slope_t
            * (0.35 + 0.55 * ((h - water_level) / height_scale.max(1.0)).clamp(0.0, 1.0));
        rgb[0] = rgb[0] + (rock_mix[0] - rgb[0]) * k;
        rgb[1] = rgb[1] + (rock_mix[1] - rgb[1]) * k;
        rgb[2] = rgb[2] + (rock_mix[2] - rgb[2]) * k;
    }

    // Lush meadow greens on rolling plains (low slope, above shore, not rock/snow/desert).
    let meadow_ok = matches!(biome, B_GRASSLAND | B_FOREST | B_SAVANNA | B_TAIGA);
    if meadow_ok {
        let flat_t = (1.0 - (slope / 0.22).clamp(0.0, 1.0)).powf(1.4);
        let valley_t = ((h - water_level - 1.0) / (height_scale * 0.22)).clamp(0.0, 1.0);
        let lush = (1.0 - valley_t) * flat_t;
        rgb[0] *= 1.0 - 0.10 * lush;
        rgb[1] = (rgb[1] * (1.0 + 0.16 * lush)).min(1.0);
        rgb[2] *= 1.0 - 0.06 * lush;
    }

    // Sandy/pebble shorelines along coastal bays and river valleys.
    let shore_band = (1.0 - ((h - water_level).abs() / 3.2).clamp(0.0, 1.0)).powf(1.5);
    if shore_band > 0.0 {
        let sand = [0.84, 0.78, 0.58];
        let pebble = [0.72, 0.70, 0.62];
        let shore = [
            sand[0] * 0.7 + pebble[0] * 0.3,
            sand[1] * 0.7 + pebble[1] * 0.3,
            sand[2] * 0.7 + pebble[2] * 0.3,
        ];
        let k = shore_band * if h < water_level + 0.8 { 0.55 } else { 0.28 };
        rgb[0] = rgb[0] + (shore[0] - rgb[0]) * k;
        rgb[1] = rgb[1] + (shore[1] - rgb[1]) * k;
        rgb[2] = rgb[2] + (shore[2] - rgb[2]) * k;
    }

    // River valley contrast: slightly darker, wetter greens near rivers.
    if biome == B_RIVER {
        let bank = [0.52, 0.46, 0.34];
        let k = ((slope - 0.08) / 0.30).clamp(0.0, 1.0) * 0.35;
        rgb[0] = rgb[0] + (bank[0] - rgb[0]) * k;
        rgb[1] = rgb[1] + (bank[1] - rgb[1]) * k;
        rgb[2] = rgb[2] + (bank[2] - rgb[2]) * k;
    }

    // Subtle high-ridge snow dusting tint on exposed cold rock near peaks.
    if biome == B_ROCK {
        let peak_t = ((h - water_level) / height_scale.max(1.0) - 0.62).clamp(0.0, 0.25) / 0.25;
        let k = peak_t * (1.0 - slope_t * 0.6) * 0.20;
        rgb[0] = rgb[0] + (0.86 - rgb[0]) * k;
        rgb[1] = rgb[1] + (0.88 - rgb[1]) * k;
        rgb[2] = rgb[2] + (0.92 - rgb[2]) * k;
    }

    [
        rgb[0].clamp(0.0, 1.0),
        rgb[1].clamp(0.0, 1.0),
        rgb[2].clamp(0.0, 1.0),
        1.0,
    ]
}

// ---------------------------------------------------------------------------
// Normals
// ---------------------------------------------------------------------------

/// Finite-difference normal from the cached height field (unit length).
fn fd_normal(x: usize, z: usize, cell: f32) -> [f32; 3] {
    default_field().fd_normal(x, z, cell)
}

// ---------------------------------------------------------------------------
// Noise primitives
// ---------------------------------------------------------------------------

/// Fractional Brownian motion in 0..1 (octave sum of value noise).
fn fbm(x: f32, z: f32, octaves: u32, lacunarity: f32, gain: f32, seed: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut norm = 0.0;
    let so = seed as f32 * 0.000_113;
    for _ in 0..octaves {
        sum += value_noise(x * freq + so, z * freq - so) * amp;
        norm += amp;
        freq *= lacunarity;
        amp *= gain;
    }
    (sum / norm).clamp(0.0, 1.0)
}

/// Ridged multifractal fBm in 0..1 (sharp ridges via 1-|n|, squared).
fn ridged_fbm(x: f32, z: f32, octaves: u32, seed: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    let so = seed as f32 * 0.000_131;
    for _ in 0..octaves {
        let n = value_noise(x * freq + so, z * freq + so) * 2.0 - 1.0;
        let r = 1.0 - n.abs();
        sum += r * r * amp;
        norm += amp;
        freq *= 2.0;
        amp *= 0.5;
    }
    (sum / norm).clamp(0.0, 1.0)
}

pub fn value_noise(x: f32, z: f32) -> f32 {
    let xi = x.floor();
    let zi = z.floor();
    let xf = x - xi;
    let zf = z - zi;
    let u = smooth(xf);
    let v = smooth(zf);
    let h00 = hash(xi, zi);
    let h10 = hash(xi + 1.0, zi);
    let h01 = hash(xi, zi + 1.0);
    let h11 = hash(xi + 1.0, zi + 1.0);
    let a = lerp(h00, h10, u);
    let b = lerp(h01, h11, u);
    lerp(a, b, v)
}

pub fn hash(x: f32, z: f32) -> f32 {
    ((x * 127.1 + z * 311.7).sin() * 43_758.547).fract().abs()
}

pub fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod perf_helper_tests {
    use super::*;
    use bevy::mesh::VertexAttributeValues;

    fn small_field(grid: usize, world_size: f32) -> TerrainFieldData {
        TerrainFieldData {
            grid,
            world_size,
            height_scale: 100.0,
            water_level: 30.0,
            heights: vec![10.0; grid * grid],
            biomes: vec![5; grid * grid],
        }
    }

    fn mesh_from_field(field: &TerrainFieldData) -> Mesh {
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        let positions: Vec<[f32; 3]> = (0..field.grid)
            .flat_map(|z| {
                (0..field.grid).map(move |x| {
                    let half = field.world_size * 0.5;
                    let cell = field.world_size / (field.grid - 1) as f32;
                    [
                        x as f32 * cell - half,
                        field.heights[z * field.grid + x],
                        z as f32 * cell - half,
                    ]
                })
            })
            .collect();
        let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
        let colors = vec![[1.0, 1.0, 1.0, 1.0]; positions.len()];
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
        mesh
    }

    #[test]
    fn dirty_rect_for_world_disk_clamps_to_grid_and_rejects_outside() {
        let rect = dirty_rect_for_world_disk(16, 64.0, 0.0, 0.0, 4.0).unwrap();
        assert!(rect.min_x <= 8);
        assert!(rect.max_x >= 7);
        assert!(rect.min_z <= 8);
        assert!(rect.max_z >= 7);
        assert!(rect.max_x < 16);
        assert!(rect.max_z < 16);
        assert!(dirty_rect_for_world_disk(16, 64.0, 500.0, 0.0, 4.0).is_none());
    }

    #[test]
    fn normal_dirty_rect_expands_by_one_cell() {
        let rect = DirtyRect {
            min_x: 3,
            max_x: 5,
            min_z: 4,
            max_z: 6,
        };
        assert_eq!(
            normal_dirty_rect(rect, 16),
            DirtyRect {
                min_x: 2,
                max_x: 6,
                min_z: 3,
                max_z: 7,
            }
        );
    }

    #[test]
    fn capture_and_changed_rect_narrow_to_edited_cells() {
        let mut after = small_field(16, 64.0);
        let rect = DirtyRect {
            min_x: 2,
            max_x: 8,
            min_z: 3,
            max_z: 9,
        };
        let capture = capture_rect(&after, rect);
        after.set_height(5, 6, 42.0);
        assert_eq!(
            changed_rect_from_capture(&after, &capture),
            Some(DirtyRect {
                min_x: 5,
                max_x: 5,
                min_z: 6,
                max_z: 6,
            })
        );
        assert_eq!(
            changed_rect_from_capture(&small_field(16, 64.0), &capture),
            None
        );
    }

    #[test]
    fn dirty_rect_update_leaves_outside_vertices_untouched() {
        reset_active_field();
        let field = small_field(16, 64.0);
        install_terrain_field_data(field.clone());
        let mut mesh = mesh_from_field(&field);
        let outside = 15 * 16 + 15;
        mutate_active_field_dirty_rect(0.0, 0.0, 4.0, &mut mesh, |data| {
            data.add_height(8, 8, 12.0);
        });
        let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
            VertexAttributeValues::Float32x3(v) => v,
            _ => panic!("expected float32x3"),
        };
        assert!((positions[8 * 16 + 8][1] - 22.0).abs() < 1e-5);
        assert!((positions[outside][1] - 10.0).abs() < 1e-5);
        let h = small_field(16, 64.0).height_at(0, 0);
        assert!((terrain_height(0.0, 0.0) - h).abs() < 1e-5);
        reset_active_field();
    }

    #[test]
    fn with_active_field_queries_without_cloning() {
        reset_active_field();
        let h = with_active_field(|f| f.sample_height(64.0, 128.0));
        assert!((h - terrain_height(64.0, 128.0)).abs() < 1e-5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_surface_y_matches_height_inside_bounds() {
        let y = terrain_surface_y(64.0, 128.0);
        assert_eq!(y, terrain_height(64.0, 128.0));
    }

    #[test]
    fn terrain_surface_y_clamps_out_of_bounds() {
        let y = terrain_surface_y(-10.0, 999.0);
        assert_eq!(y, terrain_height(0.0, WORLD_SIZE));
    }

    #[test]
    fn height_in_range() {
        for z in 0..GRID {
            for x in 0..GRID {
                let h = default_field().height[idx_in(GRID, x, z)];
                assert!((0.0..=HEIGHT_SCALE).contains(&h), "h={h}");
            }
        }
    }

    #[test]
    fn not_flat_distant_points_differ() {
        let mut min = f32::MAX;
        let mut max = f32::MIN;
        for &h in &default_field().height {
            min = min.min(h);
            max = max.max(h);
        }
        // Real relief: peaks vs basins span a large fraction of the scale.
        assert!(max - min > 0.4 * HEIGHT_SCALE, "range={}", max - min);
    }

    #[test]
    fn land_ocean_ratio_reasonable() {
        let land = default_field()
            .height
            .iter()
            .filter(|&&h| h >= WATER_LEVEL)
            .count();
        let ratio = land as f32 / default_field().height.len() as f32;
        // The valley-focus generator produces roughly 1/4 land; assert the
        // broad sanity band (0.1..=0.8) so variations keep a meaningful signal.
        assert!((0.1..=0.8).contains(&ratio), "land ratio={ratio}");
    }

    #[test]
    fn normals_unit_length() {
        let cell = WORLD_SIZE / (GRID - 1) as f32;
        for &(x, z) in &[(0, 0), (1, 1), (GRID / 2, GRID / 2), (GRID - 1, GRID - 1)] {
            let n = fd_normal(x, z, cell);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-3, "len={len}");
        }
    }

    #[test]
    fn biome_variety_at_least_five() {
        let mut seen = [false; 12];
        for &b in &default_field().biome {
            seen[b as usize] = true;
        }
        let distinct = seen.iter().filter(|&&s| s).count();
        assert!(distinct >= 5, "only {distinct} distinct biomes");
    }

    #[cfg(feature = "pbr-textures")]
    #[test]
    fn pbr_biome_at_height_uses_height_norm_bands() {
        let beach = pbr_biome_at_height(0.20 * HEIGHT_SCALE);
        assert_eq!(beach, crate::materials::Biome::SandBeach);
        let snow = pbr_biome_at_height(0.95 * HEIGHT_SCALE);
        assert_eq!(snow, crate::materials::Biome::SnowPure);
    }

    #[test]
    fn deterministic_same_seed() {
        // Recompute the field from scratch and compare to the cached one.
        let again = generate_field();
        let cached = default_field();
        assert_eq!(again.height.len(), cached.height.len());
        for (a, b) in again.height.iter().zip(cached.height.iter()) {
            assert!((a - b).abs() < 1e-6);
        }
        assert_eq!(again.biome, cached.biome);
    }
}

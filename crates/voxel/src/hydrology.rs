//! Deterministic hydrology and geological strata helpers.
//!
//! Pure functions for:
//! - warped geological strata layering
//! - D8 flow accumulation and priority-flood basin fill prediction
//! - ploppable water emitters (sources/sinks) that bypass rainfall lag

use crate::material::{BEDROCK, CLAY, DIRT, GRANITE, GRAVEL, LAVA, SAND, STONE};
use crate::MaterialId;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Deterministic 64-bit hash for coordinates/seeds.
#[must_use]
pub fn hash_u64(mut v: u64) -> u64 {
    // splitmix64 finalizer
    v = v.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = v;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn hash2(seed: u64, x: i64, y: i64) -> u64 {
    let mut h = seed ^ FNV_OFFSET;
    for b in x.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    for b in y.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    hash_u64(h)
}

fn hash3(seed: u64, x: i64, y: i64, z: i64) -> u64 {
    let mut h = seed ^ FNV_OFFSET;
    for b in x.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    for b in y.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    for b in z.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    hash_u64(h)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn value_noise2(seed: u64, x: f64, z: f64) -> f64 {
    let x0 = x.floor() as i64;
    let z0 = z.floor() as i64;
    let x1 = x0 + 1;
    let z1 = z0 + 1;
    let tx = smoothstep(x - x0 as f64);
    let tz = smoothstep(z - z0 as f64);
    let n00 = (hash2(seed, x0, z0) as f64) / (u64::MAX as f64);
    let n10 = (hash2(seed, x1, z0) as f64) / (u64::MAX as f64);
    let n01 = (hash2(seed, x0, z1) as f64) / (u64::MAX as f64);
    let n11 = (hash2(seed, x1, z1) as f64) / (u64::MAX as f64);
    lerp(lerp(n00, n10, tx), lerp(n01, n11, tx), tz)
}

fn fbm2(seed: u64, x: f64, z: f64, octaves: u32) -> f64 {
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut s = seed;
    for _ in 0..octaves {
        sum += amp * value_noise2(s, x * freq, z * freq);
        norm += amp;
        s = hash_u64(s ^ 0xA53C_9E2D_1B4F_8067);
        freq *= 2.0;
        amp *= 0.5;
    }
    if norm <= f64::EPSILON {
        0.0
    } else {
        sum / norm
    }
}

/// Geological stratum classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stratum {
    /// Surface soil / topsoil.
    Topsoil,
    /// Clay / loam sediment layer.
    ClayLoam,
    /// Sandstone sedimentary layer.
    Sandstone,
    /// Hard intrusive stone (granite/basalt band).
    GraniteBasalt,
    /// Base bedrock.
    Bedrock,
    /// Lava pocket at foundation.
    Lava,
}

impl Stratum {
    /// Representative voxel material for this stratum.
    #[must_use]
    pub const fn material(self) -> MaterialId {
        match self {
            Self::Topsoil => DIRT,
            Self::ClayLoam => CLAY,
            Self::Sandstone => SAND,
            // Default representative; callers may use `material_at` for basalt/granite split.
            Self::GraniteBasalt => GRANITE,
            Self::Bedrock => BEDROCK,
            Self::Lava => LAVA,
        }
    }
}

/// Configuration for deterministic strata generation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrataConfig {
    /// World seed.
    pub seed: u64,
    /// Horizontal warp frequency.
    pub warp_freq: f64,
    /// Warp amplitude in cells.
    pub warp_amp: f64,
    /// Base topsoil thickness in cells.
    pub topsoil_thickness: i32,
    /// Base clay/loam thickness in cells.
    pub clay_thickness: i32,
    /// Base sandstone thickness in cells.
    pub sandstone_thickness: i32,
}

impl Default for StrataConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            warp_freq: 0.035,
            warp_amp: 2.5,
            topsoil_thickness: 2,
            clay_thickness: 3,
            sandstone_thickness: 4,
        }
    }
}

impl StrataConfig {
    /// Deterministic warp offset for a column.
    #[must_use]
    pub fn warp_offset(&self, x: i64, z: i64) -> i32 {
        let nx = x as f64 * self.warp_freq;
        let nz = z as f64 * self.warp_freq;
        let n = fbm2(self.seed ^ 0x51A7_11D5, nx, nz, 3);
        let n2 = fbm2(
            self.seed ^ 0xA11C_E55E,
            nx * 0.5 + 11.3,
            nz * 0.5 - 7.1,
            2,
        );
        ((n - 0.5) * 2.0 * self.warp_amp + (n2 - 0.5) * self.warp_amp * 0.5).round() as i32
    }

    /// Classify a voxel at world Y given the local terrain surface Y.
    ///
    /// `surface_y` is the top solid Y for the column. Air above surface is not
    /// classified by strata; callers should only query `y <= surface_y`.
    #[must_use]
    pub fn stratum_at(&self, x: i64, y: i64, z: i64, surface_y: i64) -> Stratum {
        if y <= 0 {
            // Flat bedrock+lava at y=0.
            let lava_band =
                hash2(self.seed ^ 0xBEDB_0C00, x.div_euclid(3), z.div_euclid(3)) % 100;
            return if lava_band < 18 {
                Stratum::Lava
            } else {
                Stratum::Bedrock
            };
        }
        if y == 1 && surface_y != 1 {
            return Stratum::Bedrock;
        }

        let warp = i64::from(self.warp_offset(x, z));
        let depth = surface_y - y; // 0 at surface
        let top = i64::from(self.topsoil_thickness.max(1)) + (warp % 2).abs();
        let clay = i64::from(self.clay_thickness.max(1)) + ((warp / 2) % 2);
        let sand = i64::from(self.sandstone_thickness.max(1)) + (warp % 3).abs();

        if depth <= 0 {
            Stratum::Topsoil
        } else if depth < top {
            Stratum::Topsoil
        } else if depth < top + clay {
            Stratum::ClayLoam
        } else if depth < top + clay + sand {
            Stratum::Sandstone
        } else {
            // Granite/basalt band above bedrock base. Keep base as bedrock.
            let deep_band = y <= 3 + (warp.abs() % 2);
            if deep_band {
                Stratum::Bedrock
            } else {
                Stratum::GraniteBasalt
            }
        }
    }

    /// Material for a voxel at world Y given local surface Y.
    #[must_use]
    pub fn material_at(&self, x: i64, y: i64, z: i64, surface_y: i64) -> MaterialId {
        let stratum = self.stratum_at(x, y, z, surface_y);
        match stratum {
            Stratum::GraniteBasalt => {
                let basalt = hash3(
                    self.seed ^ 0xBA5A_171C,
                    x.div_euclid(2),
                    y.div_euclid(2),
                    z.div_euclid(2),
                ) % 100
                    < 35;
                if basalt {
                    STONE
                } else {
                    GRANITE
                }
            }
            Stratum::Topsoil if y == surface_y => {
                let gravel = hash2(self.seed ^ 0x7050_0111, x, z) % 100;
                if gravel < 10 {
                    GRAVEL
                } else {
                    DIRT
                }
            }
            _ => stratum.material(),
        }
    }
}

/// D8 neighbor offsets in row-major `(dx, dz)` order.
pub const D8_OFFSETS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

fn idx(x: usize, z: usize, width: usize) -> usize {
    z * width + x
}

fn in_bounds(x: i32, z: i32, width: usize, height: usize) -> bool {
    x >= 0 && z >= 0 && (x as usize) < width && (z as usize) < height
}

/// Result of D8 flow routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct D8Flow {
    /// Downstream cell index for each cell, or `None` for sinks/pits/local minima.
    pub downstream: Vec<Option<usize>>,
    /// Flow accumulation: number of upstream cells draining through each cell (including self).
    pub accumulation: Vec<u32>,
}

/// Compute D8 downstream directions and flow accumulation.
///
/// Cells route to the steepest downhill neighbor. Ties are broken by D8 offset
/// order for determinism. Flat cells with no lower neighbor become sinks.
#[must_use]
pub fn flow_accumulation_d8(heights: &[i32], width: usize, height: usize) -> D8Flow {
    assert_eq!(heights.len(), width * height);
    let mut downstream = vec![None; heights.len()];
    let mut order: Vec<usize> = (0..heights.len()).collect();

    for z in 0..height {
        for x in 0..width {
            let i = idx(x, z, width);
            let h0 = i64::from(heights[i]);
            let mut best: Option<(usize, i64)> = None;
            for (dx, dz) in D8_OFFSETS {
                let nx = x as i32 + dx;
                let nz = z as i32 + dz;
                if !in_bounds(nx, nz, width, height) {
                    continue;
                }
                let ni = idx(nx as usize, nz as usize, width);
                // Widen both operands before subtracting: h0 - heights[ni] can
                // overflow i32 at the extremes (e.g. i32::MAX - i32::MIN).
                let drop = h0 - i64::from(heights[ni]);
                if drop > 0 {
                    match best {
                        Some((_, best_drop)) if drop <= best_drop => {}
                        _ => best = Some((ni, drop)),
                    }
                }
            }
            downstream[i] = best.map(|(ni, _)| ni);
        }
    }

    // Process highest cells first so accumulation flows downhill.
    order.sort_by(|&a, &b| heights[b].cmp(&heights[a]).then_with(|| a.cmp(&b)));
    let mut accumulation = vec![1_u32; heights.len()];
    for cell in order {
        if let Some(ds) = downstream[cell] {
            accumulation[ds] = accumulation[ds].saturating_add(accumulation[cell]);
        }
    }

    D8Flow {
        downstream,
        accumulation,
    }
}

/// Priority-flood fill levels for depressions.
///
/// Returns the water surface elevation required to make every cell drain to the
/// boundary (or to its spill path). This is a deterministic priority-flood pass.
#[must_use]
pub fn priority_flood_fill(heights: &[i32], width: usize, height: usize) -> Vec<i32> {
    assert_eq!(heights.len(), width * height);
    let mut filled = heights.to_vec();
    let mut visited = vec![false; heights.len()];
    let mut heap: std::collections::BinaryHeap<std::cmp::Reverse<(i32, usize)>> =
        std::collections::BinaryHeap::new();

    let push = |x: usize,
                z: usize,
                heap: &mut std::collections::BinaryHeap<std::cmp::Reverse<(i32, usize)>>,
                visited: &mut [bool]| {
        let i = idx(x, z, width);
        if !visited[i] {
            visited[i] = true;
            heap.push(std::cmp::Reverse((filled[i], i)));
        }
    };

    if width == 0 || height == 0 {
        return filled;
    }

    for x in 0..width {
        push(x, 0, &mut heap, &mut visited);
        push(x, height - 1, &mut heap, &mut visited);
    }
    for z in 0..height {
        push(0, z, &mut heap, &mut visited);
        push(width - 1, z, &mut heap, &mut visited);
    }

    while let Some(std::cmp::Reverse((water, i))) = heap.pop() {
        let x = i % width;
        let z = i / width;
        for (dx, dz) in D8_OFFSETS {
            let nx = x as i32 + dx;
            let nz = z as i32 + dz;
            if !in_bounds(nx, nz, width, height) {
                continue;
            }
            let ni = idx(nx as usize, nz as usize, width);
            if visited[ni] {
                continue;
            }
            visited[ni] = true;
            let nh = filled[ni];
            let new_level = nh.max(water);
            filled[ni] = new_level;
            heap.push(std::cmp::Reverse((new_level, ni)));
        }
    }

    filled
}

/// Hydrological balance parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HydroBalance {
    /// Precipitation added per tick as water depth units over each catchment cell.
    pub precipitation_per_tick: f64,
    /// Evaporation removed per tick as water depth units over each flooded cell.
    pub evaporation_per_tick: f64,
}

impl HydroBalance {
    /// Net volume delta per tick for a basin.
    #[must_use]
    pub fn net_volume_per_tick(self, catchment_cells: u32, flooded_cells: u32) -> f64 {
        self.precipitation_per_tick * f64::from(catchment_cells)
            - self.evaporation_per_tick * f64::from(flooded_cells)
    }
}

/// Predicted natural water-table equilibrium for a basin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BasinPrediction {
    /// Predicted equilibrium water surface elevation (cell units).
    pub equilibrium_level: i32,
    /// Estimated ticks to reach equilibrium from `current_volume`; 0 if already there.
    pub eta_ticks: u32,
    /// Whether equilibrium is limited by spill/overflow.
    pub overflow: bool,
}

/// Predict equilibrium water-table level and ETA for a depression.
///
/// `terrain` is ground elevation, `filled` is priority-flood spill surface.
/// The basin is the set of cells where `filled[cell] > terrain[cell]` and
/// `terrain[cell] < spill_level` around the target cell's connected depression.
/// For determinism and simplicity this evaluates the local depression containing
/// `target` by flood-filling cells whose spill level matches the target spill.
#[must_use]
pub fn predict_basin_equilibrium(
    terrain: &[i32],
    filled: &[i32],
    width: usize,
    height: usize,
    target: usize,
    balance: HydroBalance,
    current_level: i32,
) -> BasinPrediction {
    assert_eq!(terrain.len(), width * height);
    assert_eq!(filled.len(), width * height);
    assert!(target < terrain.len());

    let spill_level = filled[target];
    let mut basin_cells: Vec<usize> = Vec::new();
    let mut seen = vec![false; terrain.len()];
    let mut stack = vec![target];
    seen[target] = true;
    while let Some(i) = stack.pop() {
        // Keep to same depression/spill plane.
        if filled[i] != spill_level || terrain[i] >= spill_level {
            continue;
        }
        basin_cells.push(i);
        let x = i % width;
        let z = i / width;
        for (dx, dz) in D8_OFFSETS {
            let nx = x as i32 + dx;
            let nz = z as i32 + dz;
            if !in_bounds(nx, nz, width, height) {
                continue;
            }
            let ni = idx(nx as usize, nz as usize, width);
            if seen[ni] {
                continue;
            }
            seen[ni] = true;
            if filled[ni] == spill_level && terrain[ni] < spill_level {
                stack.push(ni);
            }
        }
    }

    if basin_cells.is_empty() {
        return BasinPrediction {
            equilibrium_level: terrain[target],
            eta_ticks: 0,
            overflow: false,
        };
    }

    // Catchment: all cells that drain to any basin cell (including basin cells).
    let flow = flow_accumulation_d8(terrain, width, height);
    let mut in_basin = vec![false; terrain.len()];
    for &c in &basin_cells {
        in_basin[c] = true;
    }
    let mut catchment_cells: u32 = 0;
    for i in 0..terrain.len() {
        let mut cur = i;
        let mut guard = 0usize;
        let drains = loop {
            if in_basin[cur] {
                break true;
            }
            guard += 1;
            if guard > terrain.len() {
                break false;
            }
            match flow.downstream[cur] {
                Some(next) => cur = next,
                None => break false,
            }
        };
        if drains {
            catchment_cells += 1;
        }
    }
    catchment_cells = catchment_cells.max(basin_cells.len() as u32);

    // Evaluate integer levels from floor to spill.
    let min_floor = basin_cells.iter().map(|&i| terrain[i]).min().unwrap_or(spill_level);
    let mut equilibrium_level = min_floor;
    let mut overflow = false;
    let mut chosen_flooded: u32 = 0;
    for level in min_floor..=spill_level {
        let flooded = basin_cells.iter().filter(|&&i| terrain[i] < level).count() as u32;
        let net = balance.net_volume_per_tick(catchment_cells, flooded);
        if net > 0.0 {
            equilibrium_level = level;
            chosen_flooded = flooded;
            if level == spill_level {
                overflow = true;
            }
        } else if net < 0.0 {
            // First strictly negative net means evaporation has overtaken precipitation
            // at/around this level; that crossing is the equilibrium. A net == 0.0 level
            // is balanced but not a crossing, so scanning continues until a sign change.
            equilibrium_level = level;
            chosen_flooded = flooded;
            break;
        }
    }
    if balance.precipitation_per_tick <= 0.0 {
        equilibrium_level = min_floor;
        chosen_flooded = 0;
    } else if balance.evaporation_per_tick <= 0.0 {
        equilibrium_level = spill_level;
        overflow = true;
        chosen_flooded = basin_cells.iter().filter(|&&i| terrain[i] < spill_level).count() as u32;
    }

    let current = current_level.clamp(min_floor, spill_level);
    let volume_at = |level: i32| -> i64 {
        basin_cells
            .iter()
            .map(|&i| i64::from((level - terrain[i]).max(0)))
            .sum()
    };
    let current_volume = volume_at(current);
    let target_volume = volume_at(equilibrium_level);
    let delta = target_volume - current_volume;
    let eta_ticks = if delta == 0 {
        0
    } else {
        let flooded_for_rate = if delta > 0 {
            // Filling: use flooded cells at midpoint-ish / chosen level.
            chosen_flooded.max(1)
        } else {
            // Draining: use current flooded cells.
            basin_cells.iter().filter(|&&i| terrain[i] < current).count() as u32
        };
        let net = balance.net_volume_per_tick(catchment_cells, flooded_for_rate.max(1));
        if net.abs() <= f64::EPSILON {
            u32::MAX
        } else if (delta > 0 && net < 0.0) || (delta < 0 && net > 0.0) {
            u32::MAX
        } else {
            ((delta as f64).abs() / net.abs()).ceil() as u32
        }
    };

    BasinPrediction {
        equilibrium_level,
        eta_ticks,
        overflow,
    }
}

/// Ploppable water emitter kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitterKind {
    /// Adds water toward a target elevation.
    Source,
    /// Removes water toward a target elevation.
    Sink,
}

/// CS1/CS2-style ploppable water emitter.
///
/// Emitters bypass rainfall lag by applying direct flow toward `target_elevation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaterEmitter {
    /// Emitter kind.
    pub kind: EmitterKind,
    /// World X cell.
    pub x: i32,
    /// World Z cell.
    pub z: i32,
    /// Desired water surface elevation.
    pub target_elevation: i32,
    /// Flow rate in water-level units per tick.
    pub flow_rate: u32,
}

impl WaterEmitter {
    /// Create a source emitter.
    #[must_use]
    pub const fn source(x: i32, z: i32, target_elevation: i32, flow_rate: u32) -> Self {
        Self {
            kind: EmitterKind::Source,
            x,
            z,
            target_elevation,
            flow_rate,
        }
    }

    /// Create a sink emitter.
    #[must_use]
    pub const fn sink(x: i32, z: i32, target_elevation: i32, flow_rate: u32) -> Self {
        Self {
            kind: EmitterKind::Sink,
            x,
            z,
            target_elevation,
            flow_rate,
        }
    }

    /// Apply emitter for one tick to a current water surface level.
    #[must_use]
    pub fn step(&self, current_level: i32) -> i32 {
        // Keep the full u32 rate for emitter stepping: eta_ticks() uses the
        // whole rate, so capping it here makes the predicted ETA disagree
        // with the actual number of step() calls (e.g. source(0, 0,
        // i32::MAX, u32::MAX) from -1 needed two capped steps while
        // eta_ticks() reported one). The target comparison and the result
        // are still clamped to the i32 representable range.
        let rate = i64::from(self.flow_rate);
        match self.kind {
            EmitterKind::Source => {
                if current_level >= self.target_elevation {
                    current_level
                } else {
                    (i64::from(current_level) + rate)
                        .min(i64::from(self.target_elevation).clamp(
                            i64::from(i32::MIN),
                            i64::from(i32::MAX),
                        ))
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
                }
            }
            EmitterKind::Sink => {
                if current_level <= self.target_elevation {
                    current_level
                } else {
                    (i64::from(current_level) - rate)
                        .max(i64::from(self.target_elevation).clamp(
                            i64::from(i32::MIN),
                            i64::from(i32::MAX),
                        ))
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
                }
            }
        }
    }

    /// Estimate ticks until target is reached from `current_level`.
    #[must_use]
    pub fn eta_ticks(&self, current_level: i32) -> u32 {
        if self.flow_rate == 0 {
            return if current_level == self.target_elevation {
                0
            } else {
                u32::MAX
            };
        }
        // Widen the elevation difference to i64 before subtraction: e.g.
        // i32::MAX - i32::MIN overflows i32 in debug and wraps in release.
        let delta: i64 = match self.kind {
            EmitterKind::Source => (i64::from(self.target_elevation) - i64::from(current_level)).max(0),
            EmitterKind::Sink => (i64::from(current_level) - i64::from(self.target_elevation)).max(0),
        };
        if delta == 0 {
            0
        } else {
            let rate = i64::from(self.flow_rate);
            u32::try_from((delta + rate - 1) / rate).unwrap_or(u32::MAX)
        }
    }
}

/// Simulate a single-cell water level under an emitter, returning final level and elapsed ticks.
#[must_use]
pub fn simulate_emitter(mut current_level: i32, emitter: &WaterEmitter, max_ticks: u32) -> (i32, u32) {
    let mut ticks = 0;
    while ticks < max_ticks {
        let next = emitter.step(current_level);
        ticks += 1;
        current_level = next;
        if current_level == emitter.target_elevation {
            break;
        }
        if emitter.flow_rate == 0 {
            break;
        }
    }
    (current_level, ticks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::{BEDROCK, CLAY, DIRT, GRANITE, GRAVEL, LAVA, SAND, STONE};

    #[test]
    fn strata_layering_is_deterministic_and_ordered() {
        let cfg = StrataConfig {
            seed: 42,
            warp_freq: 0.05,
            warp_amp: 2.0,
            topsoil_thickness: 2,
            clay_thickness: 3,
            sandstone_thickness: 4,
        };
        let x = 10_i64;
        let z = -4_i64;
        let surface = 20_i64;

        let top = cfg.material_at(x, surface, z, surface);
        let just_below = cfg.material_at(x, surface - 1, z, surface);
        let clay = cfg.material_at(x, surface - 3, z, surface);
        let sand = cfg.material_at(x, surface - 6, z, surface);
        let deep = cfg.material_at(x, 8, z, surface);
        let bedrock = cfg.material_at(x, 1, z, surface);
        let lava_or_bedrock = cfg.material_at(x, 0, z, surface);

        assert!(top == DIRT || top == GRAVEL);
        assert_eq!(just_below, DIRT);
        assert_eq!(clay, CLAY);
        assert_eq!(sand, SAND);
        assert!(deep == GRANITE || deep == STONE || deep == BEDROCK);
        assert_eq!(bedrock, BEDROCK);
        assert!(lava_or_bedrock == BEDROCK || lava_or_bedrock == LAVA);

        // Determinism
        for y in 0..=surface {
            assert_eq!(
                cfg.material_at(x, y, z, surface),
                cfg.material_at(x, y, z, surface)
            );
        }
    }

    #[test]
    fn strata_flat_bedrock_and_lava_at_y0() {
        let cfg = StrataConfig::default();
        let mut saw_bedrock = false;
        let mut saw_lava = false;
        for x in -10_i64..10 {
            for z in -10_i64..10 {
                let m = cfg.material_at(x, 0, z, 12);
                assert!(m == BEDROCK || m == LAVA);
                saw_bedrock |= m == BEDROCK;
                saw_lava |= m == LAVA;
                assert_eq!(cfg.material_at(x, 1, z, 12), BEDROCK);
            }
        }
        assert!(saw_bedrock);
        assert!(saw_lava);
    }

    #[test]
    fn shallow_surface_at_y1_is_topsoil_not_bedrock() {
        let cfg = StrataConfig::default();
        assert_eq!(cfg.stratum_at(7, 1, -3, 1), Stratum::Topsoil);
        assert_eq!(cfg.material_at(7, 1, -3, 1), DIRT);
        assert_eq!(cfg.stratum_at(7, 1, -3, 8), Stratum::Bedrock);
        assert_eq!(cfg.material_at(7, 1, -3, 8), BEDROCK);
    }

    #[test]
    fn eta_uses_level_matching_delta_direction() {
        // A dry basin below the first non-positive level must get a finite fill ETA.
        let width = 3_usize;
        let height = 3_usize;
        let terrain = vec![10_i32; width * height];
        let center = idx(1, 1, width);
        let filled = priority_flood_fill(&terrain, width, height);
        let balance = HydroBalance {
            precipitation_per_tick: 1.0,
            evaporation_per_tick: 1.0,
        };
        let pred = predict_basin_equilibrium(
            &terrain,
            &filled,
            width,
            height,
            center,
            balance,
            0,
        );
        assert!(pred.eta_ticks < u32::MAX);
    }

    #[test]
    fn emitter_step_clamps_large_rate_and_wide_level_arithmetic() {
        let huge = u32::MAX;
        let source = WaterEmitter::source(0, 0, i32::MAX, huge);
        assert_eq!(source.step(0), i32::MAX);
        let sink = WaterEmitter::sink(0, 0, i32::MIN + 1, huge);
        assert_eq!(sink.step(0), i32::MIN + 1);
        let narrow_source = WaterEmitter::source(0, 0, i32::MAX, 1);
        assert_eq!(narrow_source.step(i32::MAX - 1), i32::MAX);
        let narrow_sink = WaterEmitter::sink(0, 0, i32::MIN + 2, 1);
        assert_eq!(narrow_sink.step(i32::MIN + 3), i32::MIN + 2);
    }

    #[test]
    fn flow_accumulation_d8_handles_extreme_i32_heights() {
        // i32::MAX - i32::MIN overflows i32 (panic in debug, wrap in release).
        // Widen both operands so the extreme drop is compared as i64. In this
        // 2x1 grid the high cell (index 0) routes into the low cell (index 1).
        let heights = [i32::MAX, i32::MIN];
        let flow = flow_accumulation_d8(&heights, 2, 1);
        assert_eq!(flow.downstream[0], Some(1));
        assert_eq!(flow.downstream[1], None);
        assert_eq!(flow.accumulation, vec![1, 2]);

        // Reverse geometry: the high cell (index 1) routes into the low cell (index 0).
        let reversed = [i32::MIN, i32::MAX];
        let flow2 = flow_accumulation_d8(&reversed, 2, 1);
        assert_eq!(flow2.downstream[0], None);
        assert_eq!(flow2.downstream[1], Some(0));
        assert_eq!(flow2.accumulation, vec![2, 1]);
    }

    #[test]
    fn flow_accumulation_and_basin_fill_prediction() {
        // 5x5 bowl: edges high, center low.
        let width = 5_usize;
        let height = 5_usize;
        let mut terrain = vec![10_i32; width * height];
        for z in 1..4 {
            for x in 1..4 {
                terrain[idx(x, z, width)] = 8;
            }
        }
        terrain[idx(2, 2, width)] = 6; // pit

        let flow = flow_accumulation_d8(&terrain, width, height);
        let center = idx(2, 2, width);
        // All interior/edge routing should accumulate into center; center has no downstream.
        assert_eq!(flow.downstream[center], None);
        assert!(flow.accumulation[center] >= 9);
        // A rim cell should drain inward.
        let rim = idx(1, 1, width);
        assert!(flow.downstream[rim].is_some());
        assert!(flow.accumulation[rim] < flow.accumulation[center]);

        let filled = priority_flood_fill(&terrain, width, height);
        // Entire enclosed depression fills to the boundary spill level (10).
        assert_eq!(filled[center], 10);
        assert_eq!(filled[idx(1, 2, width)], 10);
        // Boundary/high edge stays the same.
        assert_eq!(filled[idx(0, 0, width)], 10);

        // Strong precipitation, low evaporation => fills to spill (overflow).
        let wet = HydroBalance {
            precipitation_per_tick: 1.0,
            evaporation_per_tick: 0.1,
        };
        let pred = predict_basin_equilibrium(&terrain, &filled, width, height, center, wet, 6);
        assert_eq!(pred.equilibrium_level, 10);
        assert!(pred.overflow);
        assert!(pred.eta_ticks > 0);

        // If already at equilibrium/overflow level, ETA is zero.
        let pred2 = predict_basin_equilibrium(
            &terrain,
            &filled,
            width,
            height,
            center,
            wet,
            pred.equilibrium_level,
        );
        assert_eq!(pred2.equilibrium_level, 10);
        assert_eq!(pred2.eta_ticks, 0);

        // High evaporation, tiny precipitation => equilibrium stays at floor.
        let dry = HydroBalance {
            precipitation_per_tick: 0.0,
            evaporation_per_tick: 1.0,
        };
        let pred_dry = predict_basin_equilibrium(&terrain, &filled, width, height, center, dry, 6);
        assert_eq!(pred_dry.equilibrium_level, 6);
        assert!(!pred_dry.overflow);
    }

    #[test]
    fn water_source_and_sink_reach_equilibrium() {
        let source = WaterEmitter::source(3, 4, 12, 2);
        let (level, ticks) = simulate_emitter(5, &source, 100);
        assert_eq!(level, 12);
        assert_eq!(ticks, 4); // 5->7->9->11->12
        assert_eq!(source.eta_ticks(5), 4);
        assert_eq!(source.step(12), 12); // no overshoot

        let sink = WaterEmitter::sink(3, 4, 3, 5);
        let (level2, ticks2) = simulate_emitter(12, &sink, 100);
        assert_eq!(level2, 3);
        assert_eq!(ticks2, 2); // 12->7->3 (clamped)
        assert_eq!(sink.eta_ticks(12), 2);
        assert_eq!(sink.step(3), 3);

        // Zero-rate emitter does not move.
        let stuck = WaterEmitter::source(0, 0, 10, 0);
        let (level3, ticks3) = simulate_emitter(1, &stuck, 10);
        assert_eq!(level3, 1);
        assert_eq!(ticks3, 1);
        assert_eq!(stuck.eta_ticks(1), u32::MAX);
    }

    #[test]
    fn emitter_step_matches_eta_ticks_with_full_u32_rate() {
        // eta_ticks() uses the full u32 rate. step() must use the same rate so
        // the ETA prediction matches the actual number of ticks. Before this
        // fix step() capped the rate at i32::MAX, so this source from -1 needed
        // two steps while eta_ticks() reported one. With the full u32 rate both
        // agree on one step (-1 + u32::MAX exceeds i32::MAX, so target clamps).
        let source = WaterEmitter::source(0, 0, i32::MAX, u32::MAX);
        assert_eq!(source.eta_ticks(-1), 1);
        let (level, ticks) = simulate_emitter(-1, &source, 10);
        assert_eq!(level, i32::MAX);
        assert_eq!(ticks, 1);
        assert_eq!(source.step(-1), i32::MAX);

        // Mirror for a sink: full u32 rate also reaches i32::MIN in one step.
        let sink = WaterEmitter::sink(0, 0, i32::MIN, u32::MAX);
        assert_eq!(sink.eta_ticks(0), 1);
        let (level2, ticks2) = simulate_emitter(0, &sink, 10);
        assert_eq!(level2, i32::MIN);
        assert_eq!(ticks2, 1);
        assert_eq!(sink.step(0), i32::MIN);

        // Target clamping still holds for large but representable deltas.
        assert_eq!(source.step(i32::MAX - 1), i32::MAX);
        assert_eq!(sink.step(i32::MIN + 1), i32::MIN);
    }

    #[test]
    fn eta_ticks_widens_extreme_level_arithmetic() {
        // i32::MAX - i32::MIN overflows i32; the old `(delta as u32) + rate - 1`
        // also wraps when delta as u32 approaches u32::MAX. Both must be safe.
        let source = WaterEmitter::source(0, 0, i32::MAX, 1);
        assert_eq!(source.eta_ticks(i32::MIN), u32::MAX);

        let sink = WaterEmitter::sink(0, 0, i32::MIN, 1);
        assert_eq!(sink.eta_ticks(i32::MAX), u32::MAX);

        // Large flow_rate also used to wrap the `+ flow_rate - 1` term in u32.
        let wide = WaterEmitter::source(0, 0, i32::MAX, u32::MAX);
        assert_eq!(wide.eta_ticks(0), 1);
    }
}

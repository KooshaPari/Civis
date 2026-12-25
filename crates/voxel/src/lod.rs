//! Engine-agnostic chunk LOD helpers for the future renderer pass.
//!
//! The later Bevy renderer will use this module as a very small planning shim:
//! frustum-cull chunk bounds first, compute the chunk distance from the camera,
//! then request a mesh detail level and feed the selected chunk into a
//! chunked-greedy mesher. Keeping this here avoids leaking renderer types into
//! the voxel substrate.

use crate::{select_lod, ChunkId, LodLevel, LodPolicy, VoxelScaleMultiplier};

/// Render planning output for a visible chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkRenderPlan {
    /// Chunk identifier.
    pub chunk_id: ChunkId,
    /// Selected mesh detail level.
    pub lod: LodLevel,
    /// Distance in world metres from the camera to the chunk center.
    pub distance_metres: f32,
}

/// Select the mesh detail level for a chunk at the given distance.
#[must_use]
pub fn select_mesh_detail_level(
    distance_metres: f32,
    scale: VoxelScaleMultiplier,
    policy: LodPolicy,
) -> LodLevel {
    select_lod(distance_metres, scale, policy)
}

/// Build a render plan for the renderer after it has frustum-culled a chunk.
#[must_use]
pub fn plan_chunk_render(
    chunk_id: ChunkId,
    distance_metres: f32,
    in_frustum: bool,
    scale: VoxelScaleMultiplier,
    policy: LodPolicy,
) -> Option<ChunkRenderPlan> {
    if !in_frustum {
        return None;
    }
    Some(ChunkRenderPlan {
        chunk_id,
        lod: select_mesh_detail_level(distance_metres, scale, policy),
        distance_metres,
    })
}

/// A dirty-chunk record signalling that a chunk's visuals or storage
/// need re-processing on the next frame / tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkDirty {
    /// Chunk grid position.
    pub chunk_pos: (i32, i32, i32),
    /// `true` when the chunk is active (loaded / ticked),
    /// `false` when it should be unloaded.
    pub is_active: bool,
}

/// 4-level dirty epoch hierarchy used for O(1) staleness checks.
///
/// Levels are intentionally coarse and monotonic:
/// - L0: micro-brick / portal / fine voxel mutation epoch
/// - L1: chunk mask / chunk-structure mutation epoch
/// - L2: topology epoch (roads/traffic graph invalidation)
/// - L3: planet epoch (analytical CSG scars / planetary mutations)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirtyEpochHierarchy {
    /// L0 micro-brick / portal epoch.
    pub l0_micro_portal: u64,
    /// L1 chunk-mask epoch.
    pub l1_chunk_mask: u64,
    /// L2 topology epoch.
    pub l2_topology: u64,
    /// L3 planet scar epoch.
    pub l3_planet: u64,
}

/// Snapshot of epochs captured by a cache entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EpochSnapshot {
    /// L0 micro-brick / portal epoch.
    pub l0_micro_portal: u64,
    /// L1 chunk-mask epoch.
    pub l1_chunk_mask: u64,
    /// L2 topology epoch.
    pub l2_topology: u64,
    /// L3 planet scar epoch.
    pub l3_planet: u64,
}

impl DirtyEpochHierarchy {
    /// Create a zeroed hierarchy.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            l0_micro_portal: 0,
            l1_chunk_mask: 0,
            l2_topology: 0,
            l3_planet: 0,
        }
    }

    /// Capture the current epoch snapshot.
    #[must_use]
    pub const fn snapshot(&self) -> EpochSnapshot {
        EpochSnapshot {
            l0_micro_portal: self.l0_micro_portal,
            l1_chunk_mask: self.l1_chunk_mask,
            l2_topology: self.l2_topology,
            l3_planet: self.l3_planet,
        }
    }

    /// Bump L0 (micro-brick/portal) epoch.
    pub fn bump_l0_micro_portal(&mut self) -> u64 {
        self.l0_micro_portal = self.l0_micro_portal.saturating_add(1);
        self.l0_micro_portal
    }

    /// Bump L1 (chunk mask) epoch.
    pub fn bump_l1_chunk_mask(&mut self) -> u64 {
        self.l1_chunk_mask = self.l1_chunk_mask.saturating_add(1);
        self.l1_chunk_mask
    }

    /// Bump L2 (topology) epoch.
    pub fn bump_l2_topology(&mut self) -> u64 {
        self.l2_topology = self.l2_topology.saturating_add(1);
        self.l2_topology
    }

    /// Bump L3 (planet) epoch.
    pub fn bump_l3_planet(&mut self) -> u64 {
        self.l3_planet = self.l3_planet.saturating_add(1);
        self.l3_planet
    }

    /// O(1) staleness check for an L0-cached artifact.
    #[must_use]
    pub const fn is_stale_l0(&self, cached_epoch: u64) -> bool {
        self.l0_micro_portal != cached_epoch
    }

    /// O(1) staleness check for an L1-cached artifact.
    #[must_use]
    pub const fn is_stale_l1(&self, cached_epoch: u64) -> bool {
        self.l1_chunk_mask != cached_epoch
    }

    /// O(1) staleness check for an L2-cached artifact.
    #[must_use]
    pub const fn is_stale_l2(&self, cached_epoch: u64) -> bool {
        self.l2_topology != cached_epoch
    }

    /// O(1) staleness check for an L3-cached artifact.
    #[must_use]
    pub const fn is_stale_l3(&self, cached_epoch: u64) -> bool {
        self.l3_planet != cached_epoch
    }

    /// O(1) staleness check against a full snapshot.
    #[must_use]
    pub const fn is_stale_snapshot(&self, cached: EpochSnapshot) -> bool {
        self.l0_micro_portal != cached.l0_micro_portal
            || self.l1_chunk_mask != cached.l1_chunk_mask
            || self.l2_topology != cached.l2_topology
            || self.l3_planet != cached.l3_planet
    }
}

/// Drain all dirty-chunk records from `dirty`, returning them as a new
/// `Vec` and leaving the input empty.
#[must_use]
pub fn drain_dirty_chunks(dirty: &mut Vec<ChunkDirty>) -> Vec<ChunkDirty> {
    std::mem::take(dirty)
}

/// Mark a chunk as dirty because its LOD (mesh detail) changed.
pub fn mark_lod_dirty(chunk_pos: (i32, i32, i32), dirty: &mut Vec<ChunkDirty>) {
    dirty.push(ChunkDirty {
        chunk_pos,
        is_active: true,
    });
}

/// Mark a chunk as dirty because its voxel storage changed.
pub fn mark_storage_dirty(chunk_pos: (i32, i32, i32), dirty: &mut Vec<ChunkDirty>) {
    dirty.push(ChunkDirty {
        chunk_pos,
        is_active: true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_selection_tracks_scale_invariance() {
        let policy = LodPolicy::default();
        let lod_a = select_mesh_detail_level(64.0 * 8.0, VoxelScaleMultiplier(8.0), policy);
        let lod_b = select_mesh_detail_level(64.0 * 16.0, VoxelScaleMultiplier(16.0), policy);
        assert_eq!(lod_a, lod_b);
    }

    #[test]
    fn plan_is_culled_before_lod_selection() {
        let policy = LodPolicy::default();
        assert!(plan_chunk_render(
            ChunkId(3),
            32.0,
            false,
            VoxelScaleMultiplier::default(),
            policy
        )
        .is_none());
        let plan = plan_chunk_render(
            ChunkId(7),
            1.0e6,
            true,
            VoxelScaleMultiplier::default(),
            policy,
        )
        .expect("visible chunk");
        assert_eq!(plan.chunk_id, ChunkId(7));
        assert_eq!(plan.lod, LodLevel(policy.max_level));
    }

    #[test]
    fn dirty_epoch_hierarchy_checks_are_o1_and_monotonic() {
        let mut epochs = DirtyEpochHierarchy::new();
        let snap0 = epochs.snapshot();
        assert!(!epochs.is_stale_snapshot(snap0));
        assert!(!epochs.is_stale_l0(0));
        assert!(!epochs.is_stale_l1(0));
        assert!(!epochs.is_stale_l2(0));
        assert!(!epochs.is_stale_l3(0));

        assert_eq!(epochs.bump_l0_micro_portal(), 1);
        assert!(epochs.is_stale_l0(0));
        assert!(!epochs.is_stale_l1(0));
        assert!(epochs.is_stale_snapshot(snap0));

        let snap1 = epochs.snapshot();
        assert_eq!(epochs.bump_l1_chunk_mask(), 1);
        assert_eq!(epochs.bump_l2_topology(), 1);
        assert_eq!(epochs.bump_l3_planet(), 1);
        assert!(epochs.is_stale_l1(0));
        assert!(epochs.is_stale_l2(0));
        assert!(epochs.is_stale_l3(0));
        assert!(epochs.is_stale_snapshot(snap1));
        assert!(!epochs.is_stale_snapshot(epochs.snapshot()));
    }
}

// Tier 1 GPU-tile kinematics + portal spillback (WBS-R4).
//
// - @workgroup_size(64,1,1): one invocation per Tier 1 entity lane.
// - Branchless kinematics: motion integration uses select()/arithmetic only.
// - Spillback: entities whose integrated position is outside their tile are
//   counted via a workgroup shared-memory reduction, then a single global
//   atomicAdd per workgroup publishes the out-of-bounds count to spill_counter.
// - Output: spill_counter.value is the sole output. The indirect args binding
//   is reserved for a future GPU-side draw count; this shader never writes
//   DrawIndexedIndirectArgs.instance_count, so indirect draws are not enabled
//   by this dispatch.

struct KinematicEntity {
    // world position.xy, velocity.xy
    pos_vel: vec4<f32>,
    // tile_origin.xy, tile_extent.xy
    tile: vec4<f32>,
};

struct SimParams {
    dt: f32,
    drag: f32,
    max_speed: f32,
    entity_count: u32,
};

// Matches the WebGPU/Vulkan DrawIndexedIndirectArgs layout (5 x u32).
struct DrawIndexedIndirectArgs {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};

struct SpillCounter {
    // Total portal spillbacks this dispatch. Updated via atomicAdd.
    value: atomic<u32>,
};

@group(0) @binding(0) var<storage, read> entities: array<KinematicEntity>;
@group(0) @binding(1) var<storage, read_write> out_entities: array<KinematicEntity>;
@group(0) @binding(2) var<uniform> params: SimParams;
@group(0) @binding(3) var<storage, read_write> indirect: DrawIndexedIndirectArgs;
@group(0) @binding(4) var<storage, read_write> spill_counter: SpillCounter;

const WORKGROUP_SIZE: u32 = 64u;

var<workgroup> spill_flags: array<u32, 64>;

fn clamp_speed(v: vec2<f32>, max_speed: f32) -> vec2<f32> {
    let speed = length(v);
    // Scale by the real speed so an over-limit velocity lands exactly on the
    // limit, including speeds below the old 1e-6 floor. Zero speed is kept.
    let scale = select(1.0, max_speed / max(speed, 1e-20), speed > max_speed);
    return v * scale;
}

@compute @workgroup_size(64, 1, 1)
fn main(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let idx = gid.x;
    let lane = lid.x;
    let is_active = idx < params.entity_count;

    // Default lane contribution is zero (inactive lanes do not participate).
    var spilled: u32 = 0u;
    var next: KinematicEntity;
    next.pos_vel = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    next.tile = vec4<f32>(0.0, 0.0, 0.0, 0.0);

    if (is_active) {
        let e = entities[idx];
        let pos = e.pos_vel.xy;
        let vel = e.pos_vel.zw;

        // Branchless drag/integration.
        let damp = max(1.0 - params.drag * params.dt, 0.0);
        let integrated_vel = clamp_speed(vel * damp, params.max_speed);
        let integrated_pos = pos + integrated_vel * params.dt;

        let min_xy = e.tile.xy;
        let max_xy = e.tile.xy + e.tile.zw;
        let inside =
            integrated_pos.x >= min_xy.x && integrated_pos.x < max_xy.x &&
            integrated_pos.y >= min_xy.y && integrated_pos.y < max_xy.y;

        // Out-of-bounds count (not new crossings): a stationary entity outside
        // its tile is counted on every dispatch until the host reassigns it.
        spilled = select(0u, 1u, !inside);

        // Keep entity state deterministic; spilled entities keep integrated pos
        // so the host-side hydration/migration pass can place them.
        next.pos_vel = vec4<f32>(integrated_pos, integrated_vel);
        next.tile = e.tile;
        out_entities[idx] = next;
    }

    // Shared-memory reduction of spill flags. Every lane writes its own slot.
    spill_flags[lane] = spilled;
    workgroupBarrier();

    // Tree reduction in shared memory (64 lanes).
    if (lane < 32u) { spill_flags[lane] = spill_flags[lane] + spill_flags[lane + 32u]; }
    workgroupBarrier();
    if (lane < 16u) { spill_flags[lane] = spill_flags[lane] + spill_flags[lane + 16u]; }
    workgroupBarrier();
    if (lane < 8u)  { spill_flags[lane] = spill_flags[lane] + spill_flags[lane + 8u]; }
    workgroupBarrier();
    if (lane < 4u)  { spill_flags[lane] = spill_flags[lane] + spill_flags[lane + 4u]; }
    workgroupBarrier();
    if (lane < 2u)  { spill_flags[lane] = spill_flags[lane] + spill_flags[lane + 2u]; }
    workgroupBarrier();
    if (lane < 1u) {
        let wg_spill = spill_flags[0] + spill_flags[1];
        // Single global atomicAdd per workgroup (portal spillback publish).
        if (wg_spill > 0u) {
            let _old = atomicAdd(&spill_counter.value, wg_spill);
            // No indirect draw is performed here: spill_counter.value is the
            // only output until a host/GPU path supplies a real draw count.
        }
    }
}

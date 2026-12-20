//! Tier 1 GPU-tile kinematics + Tier 2 hydration control (WBS-R4).
//!
//! This module wires the Tier 1 compute shader ([`TIER1_KINEMATICS_SPILLBACK_WGSL`])
//! and provides CPU-side scheduling/state types used by the host:
//!
//! - [`ReadbackRingState`]: 3-slot triple-buffered async readback ring, 2 Hz
//!   cadence, zero synchronous stalls.
//! - [`Tier2HydrationPool`]: fixed-capacity Tier 2 hydration pool with a
//!   1,024/frame budget, 1.35x hysteresis demotion radius, 3s cooldown, and
//!   Tier 3 direct-control pin lock.
//!
//! The shader performs branchless per-entity kinematics and workgroup-reduced
//! portal spillback counting. The host drains spill counts through the
//! readback ring and hydrates/demotes entities through the pool.

mod hydration;
mod ring;

pub use hydration::{
    DemotionDecision, EntityId, HydrationDecision, PinResult, Tier2HydrationPool,
};
pub use ring::{ReadbackRecord, ReadbackRingError, ReadbackRingState, ReadbackSlot};

/// WGSL compute shader: Tier 1 GPU-tile kinematics + portal spillback.
///
/// Workgroup size is 64x1x1. The shader integrates velocity, applies a
/// branchless speed clamp, detects tile-boundary crossings (portal spillback),
/// reduces spill flags in workgroup shared memory, then publishes one global
/// atomic add per workgroup.
pub const TIER1_KINEMATICS_SPILLBACK_WGSL: &str =
    include_str!("shaders/tier1_kinematics_spillback.wgsl");

/// Workgroup size used by [`TIER1_KINEMATICS_SPILLBACK_WGSL`].
pub const TIER1_WORKGROUP_SIZE: u32 = 64;

/// Number of slots in the async readback ring (triple-buffered).
pub const READBACK_RING_SLOTS: usize = 3;

/// Readback cadence in Hz (2 Hz = once every 500 ms).
pub const READBACK_CADENCE_HZ: u32 = 2;

/// Minimum interval between readback schedules at [`READBACK_CADENCE_HZ`].
pub const READBACK_INTERVAL_MS: u64 = 1_000 / READBACK_CADENCE_HZ as u64;

/// Fixed Tier 2 hydration pool capacity.
pub const TIER2_POOL_CAPACITY: usize = 16_384;

/// Maximum Tier 2 hydrations admitted per frame.
pub const TIER2_HYDRATION_BUDGET_PER_FRAME: usize = 1_024;

/// Demotion hysteresis multiplier applied to the focus radius.
pub const TIER2_DEMOTION_HYSTERESIS: f32 = 1.35;

/// Cooldown before a hydrated entity may be demoted (milliseconds).
pub const TIER2_DEMOTION_COOLDOWN_MS: u64 = 3_000;
#[cfg(test)]
mod tests {
    use super::*;

    fn slot_is_in_flight<T>(slot: &ReadbackSlot<T>) -> bool {
        matches!(slot, ReadbackSlot::InFlight { .. })
    }

    #[test]
    fn shader_is_wired_and_mentions_spillback_contract() {
        assert!(TIER1_KINEMATICS_SPILLBACK_WGSL.contains("@workgroup_size(64, 1, 1)"));
        assert!(TIER1_KINEMATICS_SPILLBACK_WGSL.contains("fn main("));
        assert!(TIER1_KINEMATICS_SPILLBACK_WGSL.contains("spill_counter"));
        assert!(TIER1_KINEMATICS_SPILLBACK_WGSL.contains("atomicAdd"));
        assert!(TIER1_KINEMATICS_SPILLBACK_WGSL.contains("is_active"));
        assert!(!TIER1_KINEMATICS_SPILLBACK_WGSL.contains("let active = "));
        assert_eq!(TIER1_WORKGROUP_SIZE, 64);
    }

    #[test]
    fn readback_ring_has_three_slots_and_2hz_cadence() {
        let ring: ReadbackRingState<u32> = ReadbackRingState::new();
        assert_eq!(ring.capacity(), 3);
        assert_eq!(ring.cadence_hz(), 2);
        assert_eq!(ring.interval_ms(), 500);
        assert_eq!(ring.slots().len(), READBACK_RING_SLOTS);
        assert!(ring.slots().iter().all(ReadbackSlot::is_idle));
    }

    #[test]
    fn readback_ring_cadence_gates_schedule_to_2hz() {
        let mut ring: ReadbackRingState<u32> = ReadbackRingState::new();

        let first = ring.try_schedule(10, 0).expect("first schedule at t=0");
        assert_eq!(first, 0);
        assert!(slot_is_in_flight(&ring.slots()[0]));

        let early = ring.try_schedule(11, 499);
        assert_eq!(
            early,
            Err(ReadbackRingError::CadenceNotElapsed { retry_after_ms: 1 })
        );

        let second = ring
            .try_schedule(11, 500)
            .expect("second schedule at t=500ms");
        assert_eq!(second, 1);
        assert_eq!(ring.scheduled_count(), 2);
        assert_eq!(ring.dropped_schedule_count(), 1);
    }

    #[test]
    fn readback_ring_zero_synchronous_stalls_schedule_and_take_are_nonblocking() {
        let mut ring: ReadbackRingState<&'static str> = ReadbackRingState::new();
        // No wait/poll loop exists; scheduling returns immediately.
        let slot = ring.try_schedule(1, 0).expect("schedule");
        // Completion is observed asynchronously via mark_ready; no blocking call.
        ring.mark_ready(slot, "payload").expect("mark ready");
        let rec = ring.take_latest_ready().expect("ready record");
        assert_eq!(rec.slot, slot);
        assert_eq!(rec.payload, "payload");
        assert!(ring.slots()[slot].is_idle());
    }

    #[test]
    fn readback_ring_triple_buffer_allows_three_inflight_slots() {
        let mut ring: ReadbackRingState<u32> = ReadbackRingState::new();
        let s0 = ring.try_schedule(100, 0).expect("slot 0");
        let s1 = ring.try_schedule(101, 500).expect("slot 1");
        let s2 = ring.try_schedule(102, 1000).expect("slot 2");
        assert_eq!((s0, s1, s2), (0, 1, 2));
        assert!(ring.slots().iter().all(ReadbackSlot::is_in_flight));

        // All slots in flight => no free slot, even if cadence allows.
        let err = ring.try_schedule(103, 1500).unwrap_err();
        assert_eq!(err, ReadbackRingError::NoSlotAvailable);
    }

    #[test]
    fn readback_ring_take_latest_ready_frees_slot_for_reuse() {
        let mut ring: ReadbackRingState<u32> = ReadbackRingState::new();
        let s0 = ring.try_schedule(1, 0).unwrap();
        let s1 = ring.try_schedule(2, 500).unwrap();
        let _s2 = ring.try_schedule(3, 1000).unwrap();
        ring.mark_ready(s1, 222).unwrap();
        ring.mark_ready(s0, 111).unwrap();

        let latest = ring.take_latest_ready().expect("latest");
        assert_eq!(latest.requested_frame, 2);
        assert_eq!(latest.payload, 222);

        // s1 is free now; cadence allows schedule at 1500ms.
        let reused = ring.try_schedule(4, 1500).expect("reuse freed slot");
        assert_eq!(reused, 1);
    }

    #[test]
    fn readback_ring_cancel_releases_reservation_without_payload() {
        let mut ring: ReadbackRingState<u32> = ReadbackRingState::new();
        let s0 = ring.try_schedule(1, 0).expect("slot 0");
        assert!(ring.cancel(s0));
        assert!(ring.slots()[s0].is_idle());
        assert!(!ring.cancel(s0));

        // The cancelled slot is idle; a later schedule can use any free slot.
        let reused = ring.try_schedule(2, 500).expect("reuse cancelled slot");
        assert!(ring.slots()[s0].is_idle() || reused == s0);
        assert!(slot_is_in_flight(&ring.slots()[reused]));
    }

    #[test]
    fn readback_ring_late_completion_is_rejected_after_cancellation() {
        let mut ring: ReadbackRingState<u32> = ReadbackRingState::new();
        let s0 = ring.try_schedule(1, 0).expect("slot 0");
        assert!(ring.cancel(s0));

        // Fill slots 1 and 2 so the next schedule must wrap to cancelled slot 0.
        let other1 = ring.try_schedule(98, 500).expect("slot 1");
        let other2 = ring.try_schedule(99, 1000).expect("slot 2");
        assert_ne!(other1, s0);
        assert_ne!(other2, s0);
        let reused = ring.try_schedule(2, 1500).expect("reuse cancelled slot 0");
        assert_eq!(reused, s0, "cancelled slot 0 must be reused");

        // A stale completion for the cancelled (frame=1, t=0) reservation is
        // rejected even though slot 0 is now in flight for a newer reservation.
        assert_eq!(
            ring.mark_ready_matching(s0, 1, 0, 111),
            Err(ReadbackRingError::SlotNotInFlight { slot: s0 })
        );
        assert!(slot_is_in_flight(&ring.slots()[reused]));

        // The valid completion for the reused reservation is accepted.
        ring.mark_ready_matching(reused, 2, 1500, 222)
            .expect("valid completion");
        assert_eq!(ring.take_latest_ready().expect("ready").payload, 222);
    }

    #[test]
    fn readback_ring_mark_ready_requires_inflight_slot() {
        let mut ring: ReadbackRingState<u32> = ReadbackRingState::new();
        assert_eq!(
            ring.mark_ready(0, 1).unwrap_err(),
            ReadbackRingError::SlotNotInFlight { slot: 0 }
        );
        assert_eq!(
            ring.mark_ready(9, 1).unwrap_err(),
            ReadbackRingError::InvalidSlot { slot: 9 }
        );
    }

    #[test]
    fn tier2_pool_fixed_capacity_16384() {
        let mut pool = Tier2HydrationPool::new();
        assert_eq!(pool.capacity(), 16_384);
        assert_eq!(pool.frame_budget(), 1_024);

        // Fill the pool across frames (budget-limited).
        let mut entity = 0u64;
        for frame in 0..16u64 {
            pool.begin_frame();
            let now_ms = frame * 10;
            for _ in 0..1_024 {
                let decision = pool.try_hydrate(entity, now_ms, 0.0, 100.0);
                assert_eq!(decision, HydrationDecision::Hydrated);
                entity += 1;
            }
        }
        assert_eq!(pool.len(), 16_384);
        assert_eq!(pool.total_hydrations(), 16_384);

        pool.begin_frame();
        let overflow = pool.try_hydrate(entity, 999, 0.0, 100.0);
        assert_eq!(overflow, HydrationDecision::PoolFull);
    }

    #[test]
    fn tier2_hydration_budget_cap_1024_per_frame() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        for entity in 0..1_024u64 {
            assert_eq!(
                pool.try_hydrate(entity, 0, 0.0, 50.0),
                HydrationDecision::Hydrated
            );
        }
        assert_eq!(pool.frame_hydrations(), 1_024);
        assert_eq!(pool.remaining_frame_budget(), 0);
        assert_eq!(
            pool.try_hydrate(9_999, 0, 0.0, 50.0),
            HydrationDecision::FrameBudgetExhausted
        );

        // New frame resets budget.
        pool.begin_frame();
        assert_eq!(pool.remaining_frame_budget(), 1_024);
        assert_eq!(
            pool.try_hydrate(9_999, 1, 0.0, 50.0),
            HydrationDecision::Hydrated
        );
    }

    #[test]
    fn tier2_hysteresis_demotion_radius_uses_1_35x() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        assert_eq!(
            pool.try_hydrate(7, 0, 10.0, 100.0),
            HydrationDecision::Hydrated
        );

        // Inside hysteresis band (> focus radius but <= 1.35x) must not demote.
        let within = pool.evaluate_demotion(7, 4_000, 130.0, 100.0);
        assert_eq!(within, DemotionDecision::WithinHysteresis);
        assert!(pool.contains(7));

        // Just above 1.35x boundary demotes once cooldown elapsed.
        let outside = pool.evaluate_demotion(7, 4_000, 135.1, 100.0);
        assert_eq!(outside, DemotionDecision::Demoted);
        assert!(!pool.contains(7));
        assert_eq!(pool.demotion_hysteresis(), 1.35);
    }

    #[test]
    fn tier2_demotion_cooldown_blocks_for_3_seconds() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        assert_eq!(
            pool.try_hydrate(42, 1_000, 0.0, 100.0),
            HydrationDecision::Hydrated
        );

        // Outside hysteresis but cooldown active.
        let blocked = pool.evaluate_demotion(42, 3_999, 500.0, 100.0);
        assert_eq!(
            blocked,
            DemotionDecision::CooldownActive { remaining_ms: 1 }
        );
        assert!(pool.contains(42));

        // Exactly at 3s cooldown boundary, demotion is allowed.
        let allowed = pool.evaluate_demotion(42, 4_000, 500.0, 100.0);
        assert_eq!(allowed, DemotionDecision::Demoted);
        assert!(!pool.contains(42));
    }

    #[test]
    fn tier3_direct_control_pin_lock_blocks_demotion() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        assert_eq!(
            pool.try_hydrate(9, 0, 0.0, 100.0),
            HydrationDecision::Hydrated
        );
        assert_eq!(pool.pin_tier3(9, 0), PinResult::Pinned);
        assert!(pool.is_pinned_tier3(9));

        // Even far outside hysteresis and after cooldown, pin blocks demotion.
        let blocked = pool.evaluate_demotion(9, 10_000, 9_999.0, 10.0);
        assert_eq!(blocked, DemotionDecision::PinnedByTier3);
        assert!(pool.contains(9));
        assert_eq!(pool.total_pin_blocks(), 1);

        // Unpin then demote.
        assert!(pool.unpin_tier3(9));
        assert!(!pool.is_pinned_tier3(9));
        let demoted = pool.evaluate_demotion(9, 10_000, 9_999.0, 10.0);
        assert_eq!(demoted, DemotionDecision::Demoted);
        assert!(!pool.contains(9));
    }

    #[test]
    fn tier3_pin_hydrates_missing_entity_and_respects_capacity() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        assert_eq!(pool.pin_tier3(77, 0), PinResult::Pinned);
        assert!(pool.contains(77));
        assert!(pool.is_pinned_tier3(77));

        // Fill remaining capacity.
        for entity in 0..16_383u64 {
            let res = pool.pin_tier3(entity + 1_000, 0);
            assert_eq!(res, PinResult::Pinned);
        }
        assert_eq!(pool.len(), 16_384);
        pool.begin_frame();
        assert_eq!(pool.pin_tier3(999_999, 1), PinResult::PoolFull);
    }

    #[test]
    fn unknown_distance_is_not_admitted_to_hydration_pool() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        assert_eq!(
            pool.try_hydrate(1, 0, f32::NAN, 100.0),
            HydrationDecision::OutsideFocusRadius
        );
        assert_eq!(
            pool.try_hydrate(2, 0, f32::INFINITY, 100.0),
            HydrationDecision::OutsideFocusRadius
        );
        assert_eq!(
            pool.try_hydrate(4, 0, -1.0, 100.0),
            HydrationDecision::OutsideFocusRadius
        );
        assert_eq!(pool.len(), 0);
        assert_eq!(pool.total_hydrations(), 0);

        // Finite radius boundary remains admissible.
        assert_eq!(
            pool.try_hydrate(3, 0, 100.0, 100.0),
            HydrationDecision::Hydrated
        );
    }

    #[test]
    fn unknown_distance_keeps_entity_hydrated_until_valid_measurement() {
        let mut pool = Tier2HydrationPool::new();
        pool.begin_frame();
        assert_eq!(
            pool.try_hydrate(7, 0, 0.0, 100.0),
            HydrationDecision::Hydrated
        );

        // NaN must not demote after cooldown.
        let unknown = pool.evaluate_demotion(7, 4_000, f32::NAN, 100.0);
        assert_eq!(unknown, DemotionDecision::WithinHysteresis);
        assert!(pool.contains(7));

        // A later valid out-of-range measurement still demotes.
        let valid = pool.evaluate_demotion(7, 4_000, 200.0, 100.0);
        assert_eq!(valid, DemotionDecision::Demoted);
        assert!(!pool.contains(7));
    }
}

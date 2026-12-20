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

use std::collections::BTreeMap;

use thiserror::Error;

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

/// Errors returned by readback ring operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ReadbackRingError {
    /// A readback was requested before the 2 Hz cadence interval elapsed.
    #[error("readback cadence not elapsed; retry after {retry_after_ms} ms")]
    CadenceNotElapsed {
        /// Milliseconds remaining until the next cadence window.
        retry_after_ms: u64,
    },
    /// No slot is available for a new async request (all in flight).
    #[error("no readback slot is available")]
    NoSlotAvailable,
    /// The referenced slot is not in flight.
    #[error("readback slot {slot} is not in flight")]
    SlotNotInFlight {
        /// Slot index.
        slot: usize,
    },
    /// The referenced slot index is out of range.
    #[error("invalid readback slot {slot}")]
    InvalidSlot {
        /// Slot index.
        slot: usize,
    },
}

/// State of one readback ring slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadbackSlot<T> {
    /// Slot is free and may be scheduled.
    Idle,
    /// An async GPU readback has been submitted; host must not stall.
    InFlight {
        /// Frame/tick that requested this readback.
        requested_frame: u64,
        /// Host timestamp in milliseconds when scheduled.
        requested_at_ms: u64,
    },
    /// Readback completed and payload is ready for consumption.
    Ready {
        /// Frame/tick that requested this readback.
        requested_frame: u64,
        /// Host timestamp in milliseconds when scheduled.
        requested_at_ms: u64,
        /// Readback payload (e.g. spill count / mapped bytes).
        payload: T,
    },
}

impl<T> ReadbackSlot<T> {
    /// Returns `true` when the slot is idle.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    /// Returns `true` when the slot is awaiting async completion.
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        matches!(self, Self::InFlight { .. })
    }

    /// Returns `true` when the slot holds a completed payload.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

/// Metadata for a completed readback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadbackRecord<T> {
    /// Slot index that produced this record.
    pub slot: usize,
    /// Frame/tick that requested this readback.
    pub requested_frame: u64,
    /// Host timestamp in milliseconds when scheduled.
    pub requested_at_ms: u64,
    /// Readback payload.
    pub payload: T,
}

/// 3-slot async readback ring with 2 Hz cadence and zero synchronous stalls.
///
/// The ring never blocks waiting for GPU map completion. Scheduling is
/// non-blocking and cadence-gated; completion is recorded by [`Self::mark_ready`]
/// when the async callback/poll observes readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadbackRingState<T> {
    slots: [ReadbackSlot<T>; READBACK_RING_SLOTS],
    write_cursor: usize,
    last_scheduled_at_ms: Option<u64>,
    latest_ready_slot: Option<usize>,
    scheduled_count: u64,
    completed_count: u64,
    dropped_schedule_count: u64,
}

impl<T> Default for ReadbackRingState<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ReadbackRingState<T> {
    /// Creates an empty readback ring.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: [(); READBACK_RING_SLOTS].map(|()| ReadbackSlot::Idle),
            write_cursor: 0,
            last_scheduled_at_ms: None,
            latest_ready_slot: None,
            scheduled_count: 0,
            completed_count: 0,
            dropped_schedule_count: 0,
        }
    }

    /// Returns the fixed slot count (3).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        READBACK_RING_SLOTS
    }

    /// Returns the configured cadence in Hz (2).
    #[must_use]
    pub const fn cadence_hz(&self) -> u32 {
        READBACK_CADENCE_HZ
    }

    /// Returns the configured minimum cadence interval in milliseconds.
    #[must_use]
    pub const fn interval_ms(&self) -> u64 {
        READBACK_INTERVAL_MS
    }

    /// Returns slot states.
    #[must_use]
    pub fn slots(&self) -> &[ReadbackSlot<T>; READBACK_RING_SLOTS] {
        &self.slots
    }

    /// Number of successful schedules.
    #[must_use]
    pub fn scheduled_count(&self) -> u64 {
        self.scheduled_count
    }

    /// Number of completed readbacks.
    #[must_use]
    pub fn completed_count(&self) -> u64 {
        self.completed_count
    }

    /// Number of schedule attempts rejected due to cadence/no slot.
    #[must_use]
    pub fn dropped_schedule_count(&self) -> u64 {
        self.dropped_schedule_count
    }

    /// Returns whether the cadence window allows a new schedule.
    #[must_use]
    pub fn cadence_allows(&self, now_ms: u64) -> bool {
        match self.last_scheduled_at_ms {
            None => true,
            Some(last) => now_ms.saturating_sub(last) >= READBACK_INTERVAL_MS,
        }
    }

    /// Milliseconds until the next schedule is permitted (0 when allowed).
    #[must_use]
    pub fn ms_until_next_schedule(&self, now_ms: u64) -> u64 {
        match self.last_scheduled_at_ms {
            None => 0,
            Some(last) => {
                let elapsed = now_ms.saturating_sub(last);
                READBACK_INTERVAL_MS.saturating_sub(elapsed)
            }
        }
    }

    fn find_free_slot(&self) -> Option<usize> {
        for offset in 0..READBACK_RING_SLOTS {
            let idx = (self.write_cursor + offset) % READBACK_RING_SLOTS;
            if self.slots[idx].is_idle() {
                return Some(idx);
            }
        }
        None
    }

    /// Attempts to schedule an async readback without blocking.
    ///
    /// Returns the assigned slot index. This never waits for GPU completion.
    pub fn try_schedule(
        &mut self,
        requested_frame: u64,
        now_ms: u64,
    ) -> Result<usize, ReadbackRingError> {
        if !self.cadence_allows(now_ms) {
            self.dropped_schedule_count += 1;
            return Err(ReadbackRingError::CadenceNotElapsed {
                retry_after_ms: self.ms_until_next_schedule(now_ms),
            });
        }
        let Some(slot) = self.find_free_slot() else {
            self.dropped_schedule_count += 1;
            return Err(ReadbackRingError::NoSlotAvailable);
        };

        self.slots[slot] = ReadbackSlot::InFlight {
            requested_frame,
            requested_at_ms: now_ms,
        };
        self.write_cursor = (slot + 1) % READBACK_RING_SLOTS;
        self.last_scheduled_at_ms = Some(now_ms);
        self.scheduled_count += 1;
        Ok(slot)
    }

    /// Cancels an in-flight readback, freeing its slot without a payload.
    ///
    /// Returns `true` when a reservation was released, `false` when the slot was
    /// already idle or ready. Late completions for a cancelled request are
    /// rejected by [`Self::mark_ready`] because the reservation identity
    /// (`requested_frame`, `requested_at_ms`) is cleared on cancellation.
    pub fn cancel(&mut self, slot: usize) -> bool {
        let Some(current) = self.slots.get_mut(slot) else {
            return false;
        };
        if matches!(current, ReadbackSlot::InFlight { .. }) {
            *current = ReadbackSlot::Idle;
            if self.latest_ready_slot == Some(slot) {
                self.latest_ready_slot = None;
            }
            return true;
        }
        false
    }

    /// Records async completion for an in-flight slot whose reservation still
    /// matches `requested_frame` / `requested_at_ms`.
    pub fn mark_ready_matching(
        &mut self,
        slot: usize,
        requested_frame: u64,
        requested_at_ms: u64,
        payload: T,
    ) -> Result<(), ReadbackRingError> {
        match self.slots.get(slot) {
            Some(ReadbackSlot::InFlight {
                requested_frame: frame,
                requested_at_ms: at_ms,
            }) if *frame == requested_frame && *at_ms == requested_at_ms => {
                self.mark_ready(slot, payload)
            }
            Some(ReadbackSlot::InFlight { .. }) | Some(ReadbackSlot::Idle) => {
                Err(ReadbackRingError::SlotNotInFlight { slot })
            }
            None => Err(ReadbackRingError::InvalidSlot { slot }),
            Some(ReadbackSlot::Ready { .. }) => Err(ReadbackRingError::SlotNotInFlight { slot }),
        }
    }

    /// Records async completion for an in-flight slot.
    pub fn mark_ready(&mut self, slot: usize, payload: T) -> Result<(), ReadbackRingError> {
        let Some(current) = self.slots.get_mut(slot) else {
            return Err(ReadbackRingError::InvalidSlot { slot });
        };
        match current {
            ReadbackSlot::InFlight {
                requested_frame,
                requested_at_ms,
            } => {
                let requested_frame = *requested_frame;
                let requested_at_ms = *requested_at_ms;
                *current = ReadbackSlot::Ready {
                    requested_frame,
                    requested_at_ms,
                    payload,
                };
                let is_latest = match self.latest_ready_slot.and_then(|idx| self.slots.get(idx)) {
                    Some(ReadbackSlot::Ready {
                        requested_frame: latest_frame,
                        ..
                    }) => requested_frame >= *latest_frame,
                    _ => true,
                };
                if is_latest {
                    self.latest_ready_slot = Some(slot);
                }
                self.completed_count += 1;
                Ok(())
            }
            _ => Err(ReadbackRingError::SlotNotInFlight { slot }),
        }
    }

    /// Takes the latest completed readback, freeing its slot.
    pub fn take_latest_ready(&mut self) -> Option<ReadbackRecord<T>> {
        let slot = self.latest_ready_slot?;
        let current = std::mem::replace(&mut self.slots[slot], ReadbackSlot::Idle);
        match current {
            ReadbackSlot::Ready {
                requested_frame,
                requested_at_ms,
                payload,
            } => {
                // Find next newest ready slot (highest requested_frame, then slot recency).
                self.latest_ready_slot = self
                    .slots
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, s)| match s {
                        ReadbackSlot::Ready {
                            requested_frame, ..
                        } => Some((idx, *requested_frame)),
                        _ => None,
                    })
                    .max_by_key(|(idx, frame)| (*frame, *idx))
                    .map(|(idx, _)| idx);
                Some(ReadbackRecord {
                    slot,
                    requested_frame,
                    requested_at_ms,
                    payload,
                })
            }
            other => {
                // State was not ready anymore; restore and clear pointer.
                self.slots[slot] = other;
                self.latest_ready_slot = None;
                None
            }
        }
    }

    /// Takes any ready readback (oldest frame first), freeing its slot.
    pub fn take_oldest_ready(&mut self) -> Option<ReadbackRecord<T>> {
        let candidate = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| match s {
                ReadbackSlot::Ready {
                    requested_frame, ..
                } => Some((idx, *requested_frame)),
                _ => None,
            })
            .min_by_key(|(idx, frame)| (*frame, *idx))
            .map(|(idx, _)| idx)?;

        let current = std::mem::replace(&mut self.slots[candidate], ReadbackSlot::Idle);
        match current {
            ReadbackSlot::Ready {
                requested_frame,
                requested_at_ms,
                payload,
            } => {
                if self.latest_ready_slot == Some(candidate) {
                    self.latest_ready_slot = self
                        .slots
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, s)| match s {
                            ReadbackSlot::Ready {
                                requested_frame, ..
                            } => Some((idx, *requested_frame)),
                            _ => None,
                        })
                        .max_by_key(|(idx, frame)| (*frame, *idx))
                        .map(|(idx, _)| idx);
                }
                Some(ReadbackRecord {
                    slot: candidate,
                    requested_frame,
                    requested_at_ms,
                    payload,
                })
            }
            other => {
                self.slots[candidate] = other;
                None
            }
        }
    }
}

/// Entity id used by the Tier 2 hydration pool.
pub type EntityId = u64;

/// Reason a hydration request was admitted or rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HydrationDecision {
    /// Entity was newly hydrated into Tier 2.
    Hydrated,
    /// Entity was already present in Tier 2 (refreshed).
    AlreadyHydrated,
    /// Hydration denied because the fixed pool capacity is exhausted.
    PoolFull,
    /// Hydration denied because the per-frame budget is exhausted.
    FrameBudgetExhausted,
    /// Hydration denied because the entity is outside the focus radius.
    OutsideFocusRadius,
}

/// Reason a demotion attempt was allowed or blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemotionDecision {
    /// Entity was demoted out of Tier 2.
    Demoted,
    /// Entity is not present in Tier 2.
    NotHydrated,
    /// Demotion blocked by Tier 3 direct-control pin lock.
    PinnedByTier3,
    /// Demotion blocked because the 3s cooldown has not elapsed.
    CooldownActive {
        /// Milliseconds remaining before demotion is allowed.
        remaining_ms: u64,
    },
    /// Entity remains inside the 1.35x hysteresis demotion radius.
    WithinHysteresis,
}

/// Result of a Tier 3 pin operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinResult {
    /// Entity was newly pinned (and hydrated if missing).
    Pinned,
    /// Entity was already pinned.
    AlreadyPinned,
    /// Pin denied because the entity is not hydrated and pool is full.
    PoolFull,
}

/// A single hydrated Tier 2 entity record.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HydrationEntry {
    hydrated_at_ms: u64,
    last_evaluated_at_ms: u64,
    pinned_tier3: bool,
}

/// Fixed-capacity Tier 2 hydration pool with hysteresis and pin lock.
///
/// - Capacity: [`TIER2_POOL_CAPACITY`] (16,384)
/// - Per-frame hydration budget: [`TIER2_HYDRATION_BUDGET_PER_FRAME`] (1,024)
/// - Demotion hysteresis: outside `focus_radius * TIER2_DEMOTION_HYSTERESIS`
/// - Demotion cooldown: [`TIER2_DEMOTION_COOLDOWN_MS`] (3s)
/// - Tier 3 direct-control pin lock blocks demotion while pinned.
#[derive(Debug, Clone, PartialEq)]
pub struct Tier2HydrationPool {
    entries: BTreeMap<EntityId, HydrationEntry>,
    frame_hydrations: usize,
    total_hydrations: u64,
    total_demotions: u64,
    total_pin_blocks: u64,
}

impl Default for Tier2HydrationPool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tier2HydrationPool {
    /// Creates an empty pool.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            frame_hydrations: 0,
            total_hydrations: 0,
            total_demotions: 0,
            total_pin_blocks: 0,
        }
    }

    /// Fixed pool capacity (16,384).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        TIER2_POOL_CAPACITY
    }

    /// Per-frame hydration budget cap (1,024).
    #[must_use]
    pub const fn frame_budget(&self) -> usize {
        TIER2_HYDRATION_BUDGET_PER_FRAME
    }

    /// Demotion hysteresis multiplier (1.35x).
    #[must_use]
    pub const fn demotion_hysteresis(&self) -> f32 {
        TIER2_DEMOTION_HYSTERESIS
    }

    /// Demotion cooldown in milliseconds (3,000 ms).
    #[must_use]
    pub const fn demotion_cooldown_ms(&self) -> u64 {
        TIER2_DEMOTION_COOLDOWN_MS
    }

    /// Number of currently hydrated entities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no entities are hydrated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns `true` when the entity is currently hydrated in Tier 2.
    #[must_use]
    pub fn contains(&self, entity: EntityId) -> bool {
        self.entries.contains_key(&entity)
    }

    /// Returns `true` when the entity is pinned by Tier 3 direct control.
    #[must_use]
    pub fn is_pinned_tier3(&self, entity: EntityId) -> bool {
        self.entries
            .get(&entity)
            .is_some_and(|entry| entry.pinned_tier3)
    }

    /// Number of hydrations admitted in the current frame.
    #[must_use]
    pub fn frame_hydrations(&self) -> usize {
        self.frame_hydrations
    }

    /// Remaining hydration budget for the current frame.
    #[must_use]
    pub fn remaining_frame_budget(&self) -> usize {
        TIER2_HYDRATION_BUDGET_PER_FRAME.saturating_sub(self.frame_hydrations)
    }

    /// Lifetime hydration count.
    #[must_use]
    pub fn total_hydrations(&self) -> u64 {
        self.total_hydrations
    }

    /// Lifetime demotion count.
    #[must_use]
    pub fn total_demotions(&self) -> u64 {
        self.total_demotions
    }

    /// Lifetime demotions blocked by Tier 3 pin.
    #[must_use]
    pub fn total_pin_blocks(&self) -> u64 {
        self.total_pin_blocks
    }

    /// Resets the per-frame hydration budget. Call once per frame.
    pub fn begin_frame(&mut self) {
        self.frame_hydrations = 0;
    }

    fn demotion_radius(focus_radius: f32) -> f32 {
        focus_radius.max(0.0) * TIER2_DEMOTION_HYSTERESIS
    }

    /// Attempts to hydrate an entity into Tier 2.
    ///
    /// Hydration is admitted only when inside `focus_radius`, capacity is free,
    /// and the per-frame budget is available.
    pub fn try_hydrate(
        &mut self,
        entity: EntityId,
        now_ms: u64,
        distance_to_focus: f32,
        focus_radius: f32,
    ) -> HydrationDecision {
        if let Some(entry) = self.entries.get_mut(&entity) {
            entry.last_evaluated_at_ms = now_ms;
            return HydrationDecision::AlreadyHydrated;
        }
        if distance_to_focus > focus_radius.max(0.0) {
            return HydrationDecision::OutsideFocusRadius;
        }
        if self.frame_hydrations >= TIER2_HYDRATION_BUDGET_PER_FRAME {
            return HydrationDecision::FrameBudgetExhausted;
        }
        if self.entries.len() >= TIER2_POOL_CAPACITY {
            return HydrationDecision::PoolFull;
        }

        self.entries.insert(
            entity,
            HydrationEntry {
                hydrated_at_ms: now_ms,
                last_evaluated_at_ms: now_ms,
                pinned_tier3: false,
            },
        );
        self.frame_hydrations += 1;
        self.total_hydrations += 1;
        HydrationDecision::Hydrated
    }

    /// Pins an entity for Tier 3 direct control.
    ///
    /// Pinning locks the entity against demotion. If the entity is not yet
    /// hydrated, this attempts to hydrate it (respecting capacity but not the
    /// focus-radius gate, since direct control is authoritative). Direct-control
    /// pin hydration bypasses the per-frame hydration budget.
    pub fn pin_tier3(&mut self, entity: EntityId, now_ms: u64) -> PinResult {
        if let Some(entry) = self.entries.get_mut(&entity) {
            if entry.pinned_tier3 {
                entry.last_evaluated_at_ms = now_ms;
                return PinResult::AlreadyPinned;
            }
            entry.pinned_tier3 = true;
            entry.last_evaluated_at_ms = now_ms;
            return PinResult::Pinned;
        }

        if self.entries.len() >= TIER2_POOL_CAPACITY {
            return PinResult::PoolFull;
        }

        self.entries.insert(
            entity,
            HydrationEntry {
                hydrated_at_ms: now_ms,
                last_evaluated_at_ms: now_ms,
                pinned_tier3: true,
            },
        );
        self.total_hydrations += 1;
        PinResult::Pinned
    }

    /// Removes the Tier 3 pin lock. The entity remains hydrated.
    pub fn unpin_tier3(&mut self, entity: EntityId) -> bool {
        let Some(entry) = self.entries.get_mut(&entity) else {
            return false;
        };
        let was_pinned = entry.pinned_tier3;
        entry.pinned_tier3 = false;
        was_pinned
    }

    /// Evaluates whether an entity should be demoted from Tier 2.
    ///
    /// Demotion is allowed only when all of the following are true:
    /// - entity is hydrated
    /// - entity is not Tier 3 pinned
    /// - cooldown has elapsed since hydration (`TIER2_DEMOTION_COOLDOWN_MS`)
    /// - distance is outside the hysteresis radius (`focus_radius * 1.35`)
    pub fn evaluate_demotion(
        &mut self,
        entity: EntityId,
        now_ms: u64,
        distance_to_focus: f32,
        focus_radius: f32,
    ) -> DemotionDecision {
        let Some(entry) = self.entries.get(&entity).copied() else {
            return DemotionDecision::NotHydrated;
        };

        if entry.pinned_tier3 {
            self.total_pin_blocks += 1;
            return DemotionDecision::PinnedByTier3;
        }

        let elapsed = now_ms.saturating_sub(entry.hydrated_at_ms);
        if elapsed < TIER2_DEMOTION_COOLDOWN_MS {
            return DemotionDecision::CooldownActive {
                remaining_ms: TIER2_DEMOTION_COOLDOWN_MS - elapsed,
            };
        }

        let demotion_radius = Self::demotion_radius(focus_radius);
        if distance_to_focus <= demotion_radius {
            // Still inside hysteresis band (or inside focus). Refresh evaluation time.
            if let Some(entry) = self.entries.get_mut(&entity) {
                entry.last_evaluated_at_ms = now_ms;
            }
            return DemotionDecision::WithinHysteresis;
        }

        self.entries.remove(&entity);
        self.total_demotions += 1;
        DemotionDecision::Demoted
    }
}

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

        let reused = ring.try_schedule(2, 500).expect("reuse slot");
        // A stale completion for the cancelled (frame=1, t=0) reservation is
        // rejected because the cancelled slot no longer holds that identity.
        assert_eq!(
            ring.mark_ready_matching(s0, 1, 0, 111),
            Err(ReadbackRingError::SlotNotInFlight { slot: s0 })
        );
        assert!(slot_is_in_flight(&ring.slots()[reused]));

        // The valid completion for the reused reservation is accepted.
        ring.mark_ready_matching(reused, 2, 500, 222)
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
}

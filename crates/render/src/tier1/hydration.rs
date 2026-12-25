//! Tier 2 hydration pool: bounded admits, hysteresis demotion, Tier 3 pin lock.

use std::collections::BTreeMap;

use super::{TIER2_DEMOTION_COOLDOWN_MS, TIER2_DEMOTION_HYSTERESIS, TIER2_HYDRATION_BUDGET_PER_FRAME, TIER2_POOL_CAPACITY};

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
        // NaN/infinite/negative distance cannot establish that the entity is in range.
        if !distance_to_focus.is_finite()
            || distance_to_focus < 0.0
            || distance_to_focus > focus_radius.max(0.0)
        {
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
        // NaN/unknown distance cannot establish that the entity is outside the
        // hysteresis radius; keep it hydrated until a valid measurement arrives.
        if !distance_to_focus.is_finite() || distance_to_focus <= demotion_radius {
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


//! Async readback ring state for Tier 1 spillback results.

use super::{READBACK_CADENCE_HZ, READBACK_INTERVAL_MS, READBACK_RING_SLOTS};

use thiserror::Error;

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
    /// already idle or ready. Late completions are rejected by
    /// [`Self::mark_ready_matching`], which checks the reservation identity
    /// (`requested_frame`, `requested_at_ms`); [`Self::mark_ready`] performs no
    /// token check. Callers must use `mark_ready_matching` when a completion may
    /// arrive after cancellation and slot reuse.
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

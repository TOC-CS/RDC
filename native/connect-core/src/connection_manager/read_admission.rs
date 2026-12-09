//! Process-local read-admission queue bookkeeping.
//!
//! Queue admission is neither durable ownership nor authority, and supplied
//! observations imply neither Ready status nor authorization. No runtime
//! dispatch may occur until the independently anchored owner validates all
//! anchor, authorization, deadline, cancellation, and dispatch checks.

use crate::pairing::{AuthorityRecordDigest, Generation};
use crate::PeerId;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::{sync::Arc, time::Instant};

const MAX_CURRENT_CONTEXTS: usize = 64;

fn has_nonzero_byte(value: &[u8; 32]) -> bool {
    value.iter().any(|byte| *byte != 0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadContext {
    pub local: PeerId,
    pub target: PeerId,
    pub generation: Generation,
    pub authority: AuthorityRecordDigest,
    pub route_generation: u64,
    pub session: [u8; 32],
}

impl ReadContext {
    fn valid_for(&self, queue_local: &PeerId) -> bool {
        has_nonzero_byte(&self.local)
            && has_nonzero_byte(&self.target)
            && self.generation.0 != 0
            && has_nonzero_byte(&self.authority.0)
            && self.route_generation != 0
            && has_nonzero_byte(&self.session)
            && self.local == *queue_local
            && self.target != self.local
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct ReadIntent {
    pub original: u128,
    pub context: ReadContext,
    pub deadline: Instant,
}

#[derive(Debug, Eq, PartialEq)]
pub enum QueueError {
    InvalidConfig,
    InvalidIntent,
    Expired,
    Duplicate,
    HistoryFull,
    QueueFull,
    TargetFull,
    InvalidObservation,
    InvalidBatch,
    Stopped,
    ClockRegression(Vec<DiscardedRead>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscardReason {
    Expired,
    ContextChanged,
    Cancelled,
    Stopped,
    ClockRegression,
}

#[derive(Debug, Eq, PartialEq)]
pub struct DiscardedRead {
    pub original: u128,
    pub reason: DiscardReason,
}

/// Opaque, one-shot selection. Holding this token alone cannot admit work.
/// The issuing queue retains the exact group until take_batch or invalidation.
/// Dropping the token cancels its group on the next valid poll. Expiry and
/// context changes take precedence. Cancelled originals cannot be replayed.
#[derive(Debug)]
pub struct ReadBatch {
    issued: Arc<IssuedBatch>,
}

#[derive(Debug)]
struct IssuedBatch {
    context: ReadContext,
    intents: Vec<ReadIntent>,
    issued_at: Instant,
    deadline: Instant,
}

impl ReadBatch {
    pub fn context(&self) -> ReadContext {
        self.issued.context
    }
    pub fn intents(&self) -> &[ReadIntent] {
        &self.issued.intents
    }
    pub fn issued_at(&self) -> Instant {
        self.issued.issued_at
    }
    pub fn deadline(&self) -> Instant {
        self.issued.deadline
    }
}

#[derive(Debug)]
pub struct ReadPoll {
    pub discarded: Vec<DiscardedRead>,
    pub batch: Option<ReadBatch>,
}

#[derive(Debug)]
pub struct ReadAdmissionQueue {
    local: PeerId,
    pending_limit: usize,
    per_target_limit: usize,
    history_limit: usize,
    group_limit: usize,
    pending: VecDeque<ReadIntent>,
    issued: Option<Arc<IssuedBatch>>,
    target_counts: BTreeMap<PeerId, usize>,
    history: BTreeSet<u128>,
    last_now: Option<Instant>,
    stopped: bool,
}

impl ReadAdmissionQueue {
    pub fn new(
        local: PeerId,
        pending_limit: usize,
        per_target_limit: usize,
        history_limit: usize,
        group_limit: usize,
    ) -> Result<Self, QueueError> {
        if !has_nonzero_byte(&local)
            || pending_limit == 0
            || pending_limit > 256
            || per_target_limit == 0
            || per_target_limit > pending_limit
            || history_limit < pending_limit
            || history_limit > 4096
            || group_limit == 0
            || group_limit > 16
            || group_limit > per_target_limit
        {
            return Err(QueueError::InvalidConfig);
        }

        Ok(Self {
            local,
            pending_limit,
            per_target_limit,
            history_limit,
            group_limit,
            pending: VecDeque::new(),
            issued: None,
            target_counts: BTreeMap::new(),
            history: BTreeSet::new(),
            last_now: None,
            stopped: false,
        })
    }

    pub fn enqueue(&mut self, intent: ReadIntent, now: Instant) -> Result<(), QueueError> {
        self.observe_clock(now)?;

        if intent.original == 0 || !intent.context.valid_for(&self.local) {
            return Err(QueueError::InvalidIntent);
        }
        if intent.deadline <= now {
            return Err(QueueError::Expired);
        }
        if self.history.contains(&intent.original) {
            return Err(QueueError::Duplicate);
        }
        if self.pending.len() + self.issued_count() >= self.pending_limit {
            return Err(QueueError::QueueFull);
        }

        let target = intent.context.target;
        let target_count = self.target_counts.get(&target).copied().unwrap_or(0);
        if target_count >= self.per_target_limit {
            return Err(QueueError::TargetFull);
        }
        if self.history.len() >= self.history_limit {
            return Err(QueueError::HistoryFull);
        }

        let next_target_count = target_count.checked_add(1).ok_or(QueueError::TargetFull)?;

        if !self.history.insert(intent.original) {
            return Err(QueueError::Duplicate);
        }
        self.target_counts.insert(target, next_target_count);
        self.pending.push_back(intent);
        Ok(())
    }

    pub fn poll(&mut self, now: Instant, current: &[ReadContext]) -> Result<ReadPoll, QueueError> {
        self.observe_clock(now)?;
        let observed = self.validate_observations(current)?;

        let reason = self.issued.as_ref().and_then(|issued| {
            if now >= issued.deadline {
                Some(DiscardReason::Expired)
            } else if observed.get(&issued.context.target) != Some(&issued.context) {
                Some(DiscardReason::ContextChanged)
            } else if Arc::strong_count(issued) == 1 {
                // Only the queue and the unique token can hold this private Arc.
                // With no token left, no caller can consume the issued group.
                Some(DiscardReason::Cancelled)
            } else {
                None
            }
        });
        let mut discarded = reason.map_or_else(Vec::new, |reason| self.discard_issued(reason));
        let mut retained = VecDeque::with_capacity(self.pending.len());

        while let Some(intent) = self.pending.pop_front() {
            let target = intent.context.target;
            let reason = if intent.deadline <= now {
                Some(DiscardReason::Expired)
            } else {
                match observed.get(&target) {
                    Some(observed_context) if *observed_context == intent.context => None,
                    _ => Some(DiscardReason::ContextChanged),
                }
            };

            match reason {
                Some(reason) => {
                    Self::decrement_target(&mut self.target_counts, target);
                    discarded.push(DiscardedRead {
                        original: intent.original,
                        reason,
                    });
                }
                None => retained.push_back(intent),
            }
        }
        self.pending = retained;
        // The single owner may not issue another batch until the current one
        // is taken or explicitly invalidated. Pending pruning still occurs.
        if self.issued.is_some() {
            return Ok(ReadPoll {
                discarded,
                batch: None,
            });
        }

        let context = match self.pending.front() {
            Some(intent) => intent.context,
            None => {
                return Ok(ReadPoll {
                    discarded,
                    batch: None,
                })
            }
        };

        let mut selected = Vec::with_capacity(self.group_limit);
        let mut remaining = VecDeque::with_capacity(self.pending.len());

        while let Some(intent) = self.pending.pop_front() {
            if selected.len() < self.group_limit && intent.context == context {
                selected.push(intent);
            } else {
                remaining.push_back(intent);
            }
        }
        self.pending = remaining;

        if selected.is_empty() {
            return Ok(ReadPoll {
                discarded,
                batch: None,
            });
        }

        let mut deadline = match selected.first() {
            Some(intent) => intent.deadline,
            None => {
                return Ok(ReadPoll {
                    discarded,
                    batch: None,
                })
            }
        };
        for intent in selected.iter().skip(1) {
            if intent.deadline < deadline {
                deadline = intent.deadline;
            }
        }

        let issued = Arc::new(IssuedBatch {
            context,
            intents: selected,
            issued_at: now,
            deadline,
        });
        self.issued = Some(Arc::clone(&issued));
        Ok(ReadPoll {
            discarded,
            batch: Some(ReadBatch { issued }),
        })
    }

    /// Consume only the exact currently-issued token of this queue. The
    /// returned intents still require owner authorization and durable anchor
    /// validation; this is not a permission or dispatch token. Once handed
    /// off, the host must serialize lifecycle events with reservation and
    /// maintain each original's cancellation flag through wire dispatch.
    /// A stale/foreign token cannot retire or consume another issued group.
    pub fn take_batch(
        &mut self,
        batch: ReadBatch,
        now: Instant,
        current: ReadContext,
    ) -> Result<Result<Vec<ReadIntent>, Vec<DiscardedRead>>, QueueError> {
        self.observe_clock(now)?;
        let issued = self.issued.as_ref().ok_or(QueueError::InvalidBatch)?;
        if !Arc::ptr_eq(issued, &batch.issued) {
            return Err(QueueError::InvalidBatch);
        }
        let reason = if now >= issued.deadline {
            Some(DiscardReason::Expired)
        } else if current != issued.context {
            Some(DiscardReason::ContextChanged)
        } else {
            None
        };
        if let Some(reason) = reason {
            return Ok(Err(self.discard_issued(reason)));
        }
        // The token cannot be cloned or constructed by a caller. Take the
        // queue's retained immutable intent list, release capacity, no requeue.
        let issued = self.issued.take().ok_or(QueueError::InvalidBatch)?;
        for intent in &issued.intents {
            Self::decrement_target(&mut self.target_counts, intent.context.target);
        }
        drop(batch);
        let intents = issued
            .intents
            .iter()
            .map(|intent| ReadIntent {
                original: intent.original,
                context: intent.context,
                deadline: intent.deadline,
            })
            .collect();
        Ok(Ok(intents))
    }

    /// Cancellation of any issued original retires the entire selected
    /// group before reservation. Every discarded ID is returned exactly once.
    pub fn cancel(
        &mut self,
        original: u128,
        now: Instant,
    ) -> Result<Vec<DiscardedRead>, QueueError> {
        self.observe_clock(now)?;
        if self.issued.as_ref().is_some_and(|batch| {
            batch
                .intents
                .iter()
                .any(|intent| intent.original == original)
        }) {
            return Ok(self.discard_issued(DiscardReason::Cancelled));
        }

        let position = self
            .pending
            .iter()
            .position(|intent| intent.original == original);

        if let Some(position) = position {
            if let Some(intent) = self.pending.remove(position) {
                Self::decrement_target(&mut self.target_counts, intent.context.target);
                return Ok(vec![DiscardedRead {
                    original: intent.original,
                    reason: DiscardReason::Cancelled,
                }]);
            }
        }

        Ok(Vec::new())
    }

    pub fn invalidate_target(
        &mut self,
        target: PeerId,
        now: Instant,
    ) -> Result<Vec<DiscardedRead>, QueueError> {
        self.observe_clock(now)?;

        let mut discarded = if self
            .issued
            .as_ref()
            .is_some_and(|batch| batch.context.target == target)
        {
            self.discard_issued(DiscardReason::ContextChanged)
        } else {
            Vec::new()
        };
        let mut retained = VecDeque::with_capacity(self.pending.len());

        while let Some(intent) = self.pending.pop_front() {
            if intent.context.target == target {
                Self::decrement_target(&mut self.target_counts, target);
                discarded.push(DiscardedRead {
                    original: intent.original,
                    reason: DiscardReason::ContextChanged,
                });
            } else {
                retained.push_back(intent);
            }
        }

        self.pending = retained;
        Ok(discarded)
    }

    pub fn stop(&mut self) -> Vec<DiscardedRead> {
        if self.stopped {
            return Vec::new();
        }

        self.stopped = true;
        self.drain_all(DiscardReason::Stopped)
    }

    pub(crate) fn has_seen(&self, original: u128) -> bool {
        self.history.contains(&original)
    }

    pub(crate) fn pending_targets(&self) -> Vec<PeerId> {
        self.target_counts.keys().copied().collect()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn issued_count(&self) -> usize {
        self.issued.as_ref().map_or(0, |batch| batch.intents.len())
    }

    pub fn seen_count(&self) -> usize {
        self.history.len()
    }

    fn observe_clock(&mut self, now: Instant) -> Result<(), QueueError> {
        if self.stopped {
            return Err(QueueError::Stopped);
        }

        if let Some(previous) = self.last_now {
            if now < previous {
                self.stopped = true;
                let discarded = self.drain_all(DiscardReason::ClockRegression);
                return Err(QueueError::ClockRegression(discarded));
            }
        }

        self.last_now = Some(now);
        Ok(())
    }

    fn validate_observations(
        &self,
        current: &[ReadContext],
    ) -> Result<BTreeMap<PeerId, ReadContext>, QueueError> {
        if current.len() > MAX_CURRENT_CONTEXTS {
            return Err(QueueError::InvalidObservation);
        }

        let mut observed = BTreeMap::new();
        for context in current {
            if !context.valid_for(&self.local) || observed.contains_key(&context.target) {
                return Err(QueueError::InvalidObservation);
            }
            observed.insert(context.target, *context);
        }

        Ok(observed)
    }

    fn discard_issued(&mut self, reason: DiscardReason) -> Vec<DiscardedRead> {
        let Some(issued) = self.issued.take() else {
            return Vec::new();
        };
        let mut discarded = Vec::with_capacity(issued.intents.len());
        for intent in &issued.intents {
            Self::decrement_target(&mut self.target_counts, intent.context.target);
            discarded.push(DiscardedRead {
                original: intent.original,
                reason,
            });
        }
        discarded
    }

    fn drain_all(&mut self, reason: DiscardReason) -> Vec<DiscardedRead> {
        let mut discarded = self.discard_issued(reason);
        discarded.extend(self.drain_pending(reason));
        discarded
    }

    fn drain_pending(&mut self, reason: DiscardReason) -> Vec<DiscardedRead> {
        let mut discarded = Vec::with_capacity(self.pending.len());
        while let Some(intent) = self.pending.pop_front() {
            discarded.push(DiscardedRead {
                original: intent.original,
                reason,
            });
        }
        self.target_counts.clear();
        discarded
    }

    fn decrement_target(counts: &mut BTreeMap<PeerId, usize>, target: PeerId) {
        let remove = match counts.get_mut(&target) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => true,
            None => false,
        };

        if remove {
            counts.remove(&target);
        }
    }
}

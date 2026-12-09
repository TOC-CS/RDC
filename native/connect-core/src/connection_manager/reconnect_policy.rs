//! Host-driven, single-dispatch reconnect timing. No transport or authority.
use super::ManagerStatus;
use crate::managed_connection::Retirement;
use crate::pairing::AuthorityRecordDigest;
use crate::PeerId;
use std::fmt;
use std::time::{Duration, Instant};

#[derive(Debug, Eq, PartialEq)]
pub enum ScheduleError {
    InvalidConfig,
    InvalidEvent,
    Ineligible,
    StaleEvent,
    Occupied,
    Capacity,
    ClockRegression,
    Exhausted,
}

#[derive(Eq, PartialEq)]
pub struct ReconnectTicket {
    target: PeerId,
    event: u64,
    authority: AuthorityRecordDigest,
    deadline: Instant,
}

impl ReconnectTicket {
    pub fn target(&self) -> PeerId {
        self.target
    }

    pub fn event(&self) -> u64 {
        self.event
    }

    pub fn authority(&self) -> AuthorityRecordDigest {
        self.authority
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

impl fmt::Debug for ReconnectTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReconnectTicket")
            .field("event", &self.event)
            .field("deadline", &self.deadline)
            .finish()
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Poll {
    Idle,
    Waiting { due_at: Instant },
    Dispatch(ReconnectTicket),
    Expired,
}

struct Pending {
    event: u64,
    authority: AuthorityRecordDigest,
    due: Instant,
    deadline: Instant,
}

struct TargetState {
    target: PeerId,
    watermark: u64,
    pending: Option<Pending>,
}

pub struct ReconnectPolicy {
    capacity: usize,
    base_delay: Duration,
    max_jitter: Duration,
    entries: Vec<TargetState>,
    last_observed: Option<Instant>,
    stopped: bool,
}

impl ReconnectPolicy {
    pub fn new(
        capacity: usize,
        base_delay: Duration,
        max_jitter: Duration,
    ) -> Result<Self, ScheduleError> {
        let valid = (1..=64).contains(&capacity)
            && base_delay >= Duration::from_millis(1)
            && base_delay <= Duration::from_secs(2)
            && max_jitter <= Duration::from_secs(1)
            && base_delay
                .checked_add(max_jitter)
                .is_some_and(|combined| combined <= Duration::from_secs(2));

        if !valid {
            return Err(ScheduleError::InvalidConfig);
        }

        Ok(Self {
            capacity,
            base_delay,
            max_jitter,
            entries: Vec::with_capacity(capacity),
            last_observed: None,
            stopped: false,
        })
    }

    pub fn schedule(
        &mut self,
        target: PeerId,
        event: u64,
        authority: AuthorityRecordDigest,
        status: ManagerStatus,
        now: Instant,
        deadline: Instant,
    ) -> Result<Instant, ScheduleError> {
        if self.stopped {
            return Err(ScheduleError::Exhausted);
        }
        self.observe_clock(now)?;

        if target == [0; 32] || event == 0 || authority.0 == [0; 32] {
            return Err(ScheduleError::InvalidEvent);
        }
        if !Self::eligible(status) {
            return Err(ScheduleError::Ineligible);
        }
        if deadline <= now {
            return Err(ScheduleError::InvalidEvent);
        }

        let delay = self
            .base_delay
            .checked_add(self.jitter(target, event))
            .ok_or(ScheduleError::InvalidEvent)?;
        let due = now.checked_add(delay).ok_or(ScheduleError::InvalidEvent)?;
        if due >= deadline {
            return Err(ScheduleError::InvalidEvent);
        }

        let pending = Pending {
            event,
            authority,
            due,
            deadline,
        };

        if let Some(index) = self.entries.iter().position(|entry| entry.target == target) {
            let entry = &mut self.entries[index];
            if event <= entry.watermark {
                return Err(ScheduleError::StaleEvent);
            }
            if entry.pending.is_some() {
                return Err(ScheduleError::Occupied);
            }
            entry.watermark = event;
            entry.pending = Some(pending);
        } else {
            if self.entries.len() >= self.capacity {
                return Err(ScheduleError::Capacity);
            }
            self.entries.push(TargetState {
                target,
                watermark: event,
                pending: Some(pending),
            });
        }

        Ok(due)
    }

    pub fn poll(&mut self, target: PeerId, now: Instant) -> Result<Poll, ScheduleError> {
        if self.stopped {
            return Err(ScheduleError::Exhausted);
        }
        self.observe_clock(now)?;

        let Some(index) = self.entries.iter().position(|entry| entry.target == target) else {
            return Ok(Poll::Idle);
        };

        let entry = &mut self.entries[index];
        let Some(pending) = entry.pending.as_ref() else {
            return Ok(Poll::Idle);
        };
        let due = pending.due;
        let deadline = pending.deadline;

        if now >= deadline {
            entry.pending = None;
            return Ok(Poll::Expired);
        }
        if now >= due {
            let Some(pending) = entry.pending.take() else {
                return Ok(Poll::Idle);
            };
            return Ok(Poll::Dispatch(ReconnectTicket {
                target,
                event: pending.event,
                authority: pending.authority,
                deadline: pending.deadline,
            }));
        }

        Ok(Poll::Waiting { due_at: due })
    }

    pub fn cancel(&mut self, target: PeerId) -> bool {
        self.entries
            .iter_mut()
            .find(|entry| entry.target == target)
            .and_then(|entry| entry.pending.take())
            .is_some()
    }

    pub fn cancel_all(&mut self) {
        self.stopped = true;
        for entry in &mut self.entries {
            entry.pending = None;
        }
    }

    fn observe_clock(&mut self, now: Instant) -> Result<(), ScheduleError> {
        if self
            .last_observed
            .is_some_and(|last_observed| now < last_observed)
        {
            self.cancel_all();
            return Err(ScheduleError::ClockRegression);
        }
        self.last_observed = Some(now);
        Ok(())
    }

    fn eligible(status: ManagerStatus) -> bool {
        matches!(
            status,
            ManagerStatus::RouteChanged
                | ManagerStatus::Retired(Retirement::Expired | Retirement::TransportFailed)
        )
    }

    fn jitter(&self, target: PeerId, event: u64) -> Duration {
        let max_nanos = self.max_jitter.as_nanos();
        if max_nanos == 0 {
            return Duration::ZERO;
        }

        let mut hash = 0xcbf29ce484222325u64;
        for &byte in &target {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x10000001b3);
        }
        for byte in event.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x10000001b3);
        }

        let nanos = u128::from(hash) % (max_nanos + 1);
        Duration::from_nanos(nanos as u64)
    }
}

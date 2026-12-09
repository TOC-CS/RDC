//! Bounded, sequential, already-admitted read execution. There is no public
//! reserved-operation token and no wire multiplexing or background retry.
use super::{AnchorError, PersistentConnectionManager, PersistentError};
use crate::connection_manager::{ManagerError, ManagerStatus, SlotState};
use crate::managed_connection::{ManagedError, Retirement};
use crate::outbound_claims::ClaimKind;
use crate::pairing::AuthorityRecordDigest;
use crate::session_stream::DeadlineIo;
use crate::{Outcome, PeerId};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Explicit trusted host intent. Cancellation is checked before dispatch only;
/// it does not abort a blocking read or revoke a remote operation.
pub struct GroupRead<'a> {
    pub original: u128,
    pub deadline: Instant,
    pub cancelled: &'a AtomicBool,
}

#[derive(Debug)]
pub enum GroupReadOutcome {
    CancelledBeforeReservation,
    ExpiredBeforeReservation,
    /// No wire request was attempted, but local consumption may have occurred.
    ReservationUnconfirmed,
    CancelledAfterReservation,
    ExpiredAfterReservation,
    /// Consumed by the group, but this invocation did not enter its wire path.
    NotDispatched,
    Completed(Outcome),
    /// An exact correlated observation exists, but the connection is retired
    /// and the result must not be treated as current verified readiness.
    ObservedRetired {
        observed: Outcome,
        retirement: Retirement,
    },
    /// Entered execution; remote outcome cannot be inferred. None denotes
    /// an unwinding transport or adapter panic. Never retry automatically.
    Indeterminate(Option<Box<ManagedError>>),
}

#[derive(Debug)]
pub struct GroupReadResult {
    pub original: u128,
    pub outcome: GroupReadOutcome,
}

#[derive(Debug)]
pub struct GroupReadReport {
    pub results: Vec<GroupReadResult>,
    /// A persistence/anchor failure may have durably consumed the active IDs.
    /// All active results are ReservationUnconfirmed and no wire dispatch occurs.
    pub reservation_error: Option<PersistentError>,
}

impl<S: DeadlineIo> PersistentConnectionManager<'_, S> {
    /// Execute at most sixteen explicit Read intents, on one exact live
    /// session and current authority, after independently anchored reservation.
    /// An outer Err is admission refusal before reservation. A returned report
    /// preserves every original in input order, including pre/post skips and
    /// ambiguous reservation. No automatic retry or crash-time replay.
    pub fn read_group(
        &mut self,
        target: PeerId,
        session: [u8; 32],
        digest: AuthorityRecordDigest,
        requests: &[GroupRead<'_>],
    ) -> Result<GroupReadReport, PersistentError> {
        self.ensure_anchor_ready()?;
        if self.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        if self.anchor.is_none() {
            return Err(AnchorError::Invalid.into());
        }
        if requests.is_empty()
            || requests.len() > 16
            || session == [0; 32]
            || digest.0 == [0; 32]
            || target == [0; 32]
            || target == self.manager.local
        {
            return Err(PersistentError::InvalidClaim);
        }
        for (i, request) in requests.iter().enumerate() {
            if request.original == 0 {
                return Err(PersistentError::InvalidClaim);
            }
            if self.manager.originals.contains(&request.original)
                || requests[..i]
                    .iter()
                    .any(|old| old.original == request.original)
            {
                return Err(PersistentError::DuplicateOriginal);
            }
        }
        // Exclusive &mut owner and borrowed store serialize admission, commit
        // and execution. There are no scheduler locks or callbacks to rebind it.
        if self.manager.session_id(self.store, target)? != session
            || self
                .manager
                .slots
                .get(&target)
                .and_then(|s| s.authority_digest)
                != Some(digest)
        {
            return Err(PersistentError::AuthorityChanged);
        }
        let mut results = Vec::with_capacity(requests.len());
        let mut active = Vec::with_capacity(requests.len());
        for (i, request) in requests.iter().enumerate() {
            let outcome = if request.cancelled.load(Ordering::Acquire) {
                GroupReadOutcome::CancelledBeforeReservation
            } else if Instant::now() >= request.deadline {
                GroupReadOutcome::ExpiredBeforeReservation
            } else {
                active.push(i);
                GroupReadOutcome::NotDispatched
            };
            results.push(GroupReadResult {
                original: request.original,
                outcome,
            });
        }
        if active.is_empty() {
            return Ok(GroupReadReport {
                results,
                reservation_error: None,
            });
        }
        if active.len()
            > self
                .manager
                .original_capacity
                .saturating_sub(self.manager.originals.len())
        {
            return Err(PersistentError::HistoryFull);
        }
        let mut originals: Vec<_> = active.iter().map(|&i| requests[i].original).collect();
        let slot = self
            .manager
            .slots
            .get_mut(&target)
            .ok_or(ManagerError::NotReady(ManagerStatus::Unknown))?;
        match &mut slot.state {
            SlotState::Live(connection) => connection
                .preflight_group(self.store, &originals)
                .map_err(|e| ManagerError::Managed(Box::new(e)))?,
            _ => return Err(ManagerError::NotReady(ManagerStatus::Unknown).into()),
        }
        // Recheck cancellation and deadlines immediately before entering the
        // durable reservation. Nothing removed here is persisted or dispatched.
        active.retain(|&i| {
            let r = &requests[i];
            if r.cancelled.load(Ordering::Acquire) {
                results[i].outcome = GroupReadOutcome::CancelledBeforeReservation;
                false
            } else if Instant::now() >= r.deadline {
                results[i].outcome = GroupReadOutcome::ExpiredBeforeReservation;
                false
            } else {
                true
            }
        });
        if active.is_empty() {
            return Ok(GroupReadReport {
                results,
                reservation_error: None,
            });
        }
        originals.clear();
        originals.extend(active.iter().map(|&i| requests[i].original));
        let reservation = catch_unwind(AssertUnwindSafe(|| {
            self.reserve_many(&originals, target, digest, ClaimKind::Read)
        }));
        let reservation_error = match reservation {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error),
            Err(_) => {
                self.manager.shutdown();
                Some(AnchorError::Uncertain.into())
            }
        };
        if let Some(error) = reservation_error {
            for i in active {
                results[i].outcome = GroupReadOutcome::ReservationUnconfirmed;
            }
            return Ok(GroupReadReport {
                results,
                reservation_error: Some(error),
            });
        }
        // The private single reservation path has not yet inserted its ID;
        // all admitted IDs must be consumed before the first send.
        self.manager.originals.extend(originals.iter().copied());
        for i in active {
            let r = &requests[i];
            // Stop on lost session/authority or prior terminal transport outcome.
            // This code never redirects a reserved read to a replacement slot.
            let attempt = catch_unwind(AssertUnwindSafe(|| {
                if self.manager.session_id(self.store, target).ok() != Some(session)
                    || self
                        .manager
                        .slots
                        .get(&target)
                        .and_then(|s| s.authority_digest)
                        != Some(digest)
                {
                    return None;
                }
                if r.cancelled.load(Ordering::Acquire) {
                    return Some(GroupReadOutcome::CancelledAfterReservation);
                }
                if Instant::now() >= r.deadline {
                    return Some(GroupReadOutcome::ExpiredAfterReservation);
                }
                // Dispatch boundary: cancellation racing after this check
                // cannot erase an actual correlated response.
                let slot = self.manager.slots.get_mut(&target)?;
                let SlotState::Live(connection) = &mut slot.state else {
                    return None;
                };
                let outcome = match connection.read_before(self.store, r.original, r.deadline) {
                    Ok(value) => GroupReadOutcome::Completed(value),
                    Err(ManagedError::PostRead {
                        observed,
                        retirement,
                    }) => GroupReadOutcome::ObservedRetired {
                        observed,
                        retirement,
                    },
                    Err(error) => GroupReadOutcome::Indeterminate(Some(Box::new(error))),
                };
                Some(outcome)
            }));
            let outcome = match attempt {
                Ok(Some(value)) => value,
                Ok(None) => break,
                Err(_) => {
                    self.manager.shutdown();
                    results[i].outcome = GroupReadOutcome::Indeterminate(None);
                    break;
                }
            };
            let stop = matches!(
                &outcome,
                GroupReadOutcome::ObservedRetired { .. }
                    | GroupReadOutcome::Indeterminate(_)
                    | GroupReadOutcome::Completed(
                        Outcome::Denied
                            | Outcome::Uncertain
                            | Outcome::Unknown
                            | Outcome::Conflict
                            | Outcome::Full
                            | Outcome::Unsupported
                            | Outcome::Closed
                    )
            );
            results[i].outcome = outcome;
            // Refresh known retirement without extra wire I/O. No subsequent
            // read after an uncertain exchange, rejection, or retired stream.
            if let Some(slot) = self.manager.slots.get_mut(&target) {
                crate::connection_manager::ConnectionManager::<S>::retire_known(slot);
            }
            if stop {
                break;
            }
        }
        Ok(GroupReadReport {
            results,
            reservation_error: None,
        })
    }
}

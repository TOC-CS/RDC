//! Scoped, anchored owner with exclusive connection setup and concurrent
//! inbound/outbound operation. No detached claim or mutable store escape.
use super::*;
use crate::connection_manager::SlotState;
use crate::managed_connection::{ManagedError, ManagedStatus};
use crate::pairing::AuthorityRecordDigest;
use crate::pairing::{Generation, LeafPin};
use crate::session_stream::{SessionStream, StreamError};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, TryLockError};

pub struct SharedPersistentConnectionManager<'a, S: DeadlineIo> {
    store: Mutex<DurableCore>,
    manager: ConnectionManager<S>,
    anchor: Option<AnchorGate<'a>>,
}

impl<'a, S: DeadlineIo> SharedPersistentConnectionManager<'a, S> {
    pub fn new_anchored(
        store: DurableCore,
        local: PeerId,
        target_capacity: usize,
        original_capacity: usize,
        session_history_capacity: usize,
        anchor: &'a mut dyn ClaimAnchor,
    ) -> Result<Self, PersistentError> {
        let gate = AnchorGate::new(&store, local, anchor)?;
        let manager = load_registry(
            &store,
            local,
            target_capacity,
            original_capacity,
            session_history_capacity,
            store.outbound_checkpoint()?,
        )?;
        Ok(Self {
            store: Mutex::new(store),
            manager,
            anchor: Some(gate),
        })
    }

    pub fn new_file_anchored(
        store: DurableCore,
        local: PeerId,
        target_capacity: usize,
        original_capacity: usize,
        session_history_capacity: usize,
        anchor: &'a mut crate::durable::claim_anchor::FileClaimAnchor,
    ) -> Result<Self, PersistentError> {
        anchor.matches_store(&store)?;
        Self::new_anchored(
            store,
            local,
            target_capacity,
            original_capacity,
            session_history_capacity,
            anchor,
        )
    }

    /// Establish connections only in the exclusive setup phase. A live
    /// direction pair borrows this owner, so setup cannot race its operations.
    /// No mutex guard is held across the connector.
    pub fn connect_setup<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<(), PersistentError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        let store = self.store.get_mut().map_err(|_| StoreError::Poisoned)?;
        ExclusiveParts {
            manager: &mut self.manager,
            store,
            anchor: &mut self.anchor,
        }
        .open(ledger, selected, settings, ClaimKind::Connect, connector)
    }

    /// Reconnect only after the owner has retired its earlier route and
    /// ended the current directional borrow. A fresh original is required.
    pub fn reconnect_setup<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<(), PersistentError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        let store = self.store.get_mut().map_err(|_| StoreError::Poisoned)?;
        ExclusiveParts {
            manager: &mut self.manager,
            store,
            anchor: &mut self.anchor,
        }
        .open(ledger, selected, settings, ClaimKind::Reconnect, connector)
    }

    /// Explicit trusted-owner enrollment of the current connection before reads.
    pub fn bind_read_admission(
        &mut self,
        target: PeerId,
        host: std::sync::Arc<crate::runtime_admission::HostAdmission>,
        physical_device: [u8; 32],
        route_id: [u8; 32],
        route_generation: u64,
        demand: crate::runtime_admission::WorkDemand,
    ) -> Result<(), PersistentError> {
        if self.anchor.as_ref().is_none_or(|gate| !gate.is_ready()) {
            return Err(AnchorError::Uncertain.into());
        }
        Ok(self.manager.bind_read_admission(
            target,
            host,
            physical_device,
            route_id,
            route_generation,
            demand,
        )?)
    }

    pub fn route_changed(&mut self, target: PeerId) -> ManagerStatus {
        self.manager.route_changed(target)
    }

    pub fn close(&mut self, target: PeerId) -> ManagerStatus {
        self.manager.close(target)
    }

    /// Both directions reference exactly the same owned durable store.
    /// The outbound registry and anchor remain exclusively borrowed.
    pub fn split(&mut self) -> (SharedInbound<'_>, SharedOutbound<'_, 'a, S>) {
        (
            SharedInbound { store: &self.store },
            SharedOutbound {
                store: &self.store,
                manager: &mut self.manager,
                anchor: &mut self.anchor,
            },
        )
    }

    pub fn checkpoint(&mut self) -> Result<ClaimCheckpoint, PersistentError> {
        Ok(self
            .store
            .get_mut()
            .map_err(|_| StoreError::Poisoned)?
            .outbound_checkpoint()?)
    }

    pub fn shutdown(&mut self) {
        self.manager.shutdown();
    }
}

pub struct SharedInbound<'a> {
    store: &'a Mutex<DurableCore>,
}
impl SharedInbound<'_> {
    pub fn serve_one<S: DeadlineIo>(
        &self,
        stream: &mut SessionStream<S>,
        generation: Generation,
        remote_pin: LeafPin,
    ) -> Result<(), StreamError> {
        stream.serve_one_paired_shared(self.store, generation, remote_pin)
    }
}

pub struct SharedOutbound<'b, 'a, S: DeadlineIo> {
    store: &'b Mutex<DurableCore>,
    manager: &'b mut ConnectionManager<S>,
    anchor: &'b mut Option<AnchorGate<'a>>,
}
impl<S: DeadlineIo> SharedOutbound<'_, '_, S> {
    /// Observe the exact authenticated session and authority of a live slot.
    pub fn binding(
        &mut self,
        target: PeerId,
    ) -> Result<([u8; 32], AuthorityRecordDigest), PersistentError> {
        if self.anchor.as_ref().is_none_or(|gate| !gate.is_ready()) {
            self.manager.shutdown();
            return Err(AnchorError::Uncertain.into());
        }
        if self.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        let slot = self
            .manager
            .slots
            .get_mut(&target)
            .ok_or(ManagerError::NotReady(ManagerStatus::Unknown))?;
        let fallback = ConnectionManager::slot_status(slot);
        let SlotState::Live(connection) = &mut slot.state else {
            return Err(ManagerError::NotReady(fallback).into());
        };
        let result = connection
            .shared_session_id(self.store)
            .map_err(|e| ManagerError::Managed(Box::new(e)));
        ConnectionManager::retire_known(slot);
        let session = result?;
        let digest = slot
            .authority_digest
            .ok_or(PersistentError::AuthorityChanged)?;
        Ok((session, digest))
    }

    /// Anchored singleton read. The durable claim is committed and confirmed
    /// before dispatch. Contention refuses admission; no automatic retry.
    pub fn read(&mut self, target: PeerId, original: u128) -> Result<Outcome, PersistentError> {
        if self.anchor.as_ref().is_none_or(|gate| !gate.is_ready()) {
            self.manager.shutdown();
            return Err(AnchorError::Uncertain.into());
        }
        if self.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        self.manager.validate_original(original)?;
        let slot = self
            .manager
            .slots
            .get_mut(&target)
            .ok_or(ManagerError::NotReady(ManagerStatus::Unknown))?;
        let fallback = ConnectionManager::slot_status(slot);
        let SlotState::Live(connection) = &mut slot.state else {
            return Err(ManagerError::NotReady(fallback).into());
        };
        if let ManagedStatus::Retired(reason) = connection.shared_status(self.store) {
            ConnectionManager::retire_known(slot);
            return Err(ManagerError::NotReady(ManagerStatus::Retired(reason)).into());
        }
        let digest = slot
            .authority_digest
            .ok_or(ManagerError::NotReady(fallback))?;
        let reservation = {
            let mut store = self.store.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => StoreError::Busy,
                TryLockError::Poisoned(_) => StoreError::Poisoned,
            })?;
            reserve_claims(
                &mut store,
                self.anchor,
                &[original],
                target,
                digest,
                ClaimKind::Read,
                self.manager.original_capacity,
            )
        };
        // Never close or dispose a transport while the shared store is locked.
        if self.anchor.as_ref().is_none_or(|gate| !gate.is_ready()) {
            self.manager.shutdown();
        }
        reservation?;
        self.manager.originals.insert(original);
        let slot = self
            .manager
            .slots
            .get_mut(&target)
            .ok_or(ManagerError::NotReady(ManagerStatus::Unknown))?;
        let SlotState::Live(connection) = &mut slot.state else {
            return Err(ManagerError::NotReady(ManagerStatus::Unknown).into());
        };
        let result = connection
            .read_shared(self.store, original)
            .map_err(|error| ManagerError::Managed(Box::new(error)));
        ConnectionManager::retire_known(slot);
        result.map_err(Into::into)
    }
}

impl<S: DeadlineIo> SharedOutbound<'_, '_, S> {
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
        if self.anchor.as_ref().is_none_or(|gate| !gate.is_ready()) {
            self.manager.shutdown();
            return Err(AnchorError::Uncertain.into());
        }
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
        // Exclusive outbound registry prevents rebinding during this group.
        if self.binding(target)? != (session, digest) {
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
                .preflight_shared_group(self.store, &originals)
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
            let mut store = self.store.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => StoreError::Busy,
                TryLockError::Poisoned(_) => StoreError::Poisoned,
            })?;
            reserve_claims(
                &mut store,
                self.anchor,
                &originals,
                target,
                digest,
                ClaimKind::Read,
                self.manager.original_capacity,
            )
        }));
        if self.anchor.as_ref().is_none_or(|gate| !gate.is_ready()) {
            self.manager.shutdown();
        }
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
                if self.binding(target).ok() != Some((session, digest)) {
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
                let outcome =
                    match connection.read_shared_before(self.store, r.original, r.deadline) {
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

mod queued;
pub use queued::{SharedQueuedConnectionManager, SharedQueuedOutbound};

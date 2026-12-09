//! Shared owner with a private, bounded admission queue that survives scoped
//! directional borrows. No caller can bypass its original-ID history.
use super::*;
use crate::connection_manager::persistent::scheduled::ReconnectPoll;
use crate::connection_manager::persistent::scheduled::{
    QueuedError, QueuedLifecycle, QueuedReadBatch, QueuedReadPoll, ReadCancellation,
    ReadQueueConfig, ScheduledError,
};
use crate::connection_manager::read_admission::{
    DiscardReason, DiscardedRead, QueueError, ReadAdmissionQueue, ReadContext, ReadIntent,
};
use crate::connection_manager::reconnect_policy::{Poll, ReconnectPolicy, ScheduleError};
use crate::managed_connection::Retirement;
use crate::measured_route::{SelectionFailure, SelectionPolicy};
use crate::PROTOCOL;
use std::collections::BTreeMap;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Duration;

pub struct SharedQueuedConnectionManager<'a, S: DeadlineIo> {
    owner: SharedPersistentConnectionManager<'a, S>,
    queue: ReadAdmissionQueue,
    cancellations: BTreeMap<u128, ReadCancellation>,
    epochs: BTreeMap<PeerId, u64>,
    policy: ReconnectPolicy,
}

impl<'a, S: DeadlineIo> SharedQueuedConnectionManager<'a, S> {
    pub fn new(
        owner: SharedPersistentConnectionManager<'a, S>,
        config: ReadQueueConfig,
    ) -> Result<Self, QueuedError> {
        Self::new_with_reconnect(owner, config, Duration::from_millis(50), Duration::ZERO)
    }

    /// Explicit host configuration for bounded one-shot route recovery.
    pub fn new_with_reconnect(
        owner: SharedPersistentConnectionManager<'a, S>,
        config: ReadQueueConfig,
        base_delay: Duration,
        max_jitter: Duration,
    ) -> Result<Self, QueuedError> {
        if owner.manager.stopped || !owner.manager.slots.is_empty() {
            return Err(ScheduledError::InvalidOwner.into());
        }
        let queue = ReadAdmissionQueue::new(
            owner.manager.local,
            config.pending,
            config.per_target,
            config.history,
            config.group,
        )?;
        let policy = ReconnectPolicy::new(owner.manager.target_capacity, base_delay, max_jitter)
            .map_err(ScheduledError::from)?;
        Ok(Self {
            owner,
            queue,
            cancellations: BTreeMap::new(),
            epochs: BTreeMap::new(),
            policy,
        })
    }

    pub fn connect_setup<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<(), QueuedError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        let target = selected.request.context.target_id;
        if self.queue.has_seen(selected.request.original_id) {
            return Err(PersistentError::DuplicateOriginal.into());
        }
        self.owner
            .connect_setup(ledger, selected, settings, connector)?;
        self.epochs.insert(target, 1);
        Ok(())
    }

    pub fn reconnect_setup<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<Vec<DiscardedRead>, QueuedError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        let target = selected.request.context.target_id;
        if self.queue.has_seen(selected.request.original_id) {
            return Err(PersistentError::DuplicateOriginal.into());
        }
        let epoch = self
            .epochs
            .get(&target)
            .and_then(|v| v.checked_add(1))
            .ok_or(ScheduledError::InvalidOwner)?;
        self.policy.cancel(target);
        self.owner
            .reconnect_setup(ledger, selected, settings, connector)?;
        self.epochs.insert(target, epoch);
        // On failure old pending IDs remain visible to poll/close, rather
        // than losing their terminal discard receipts inside an error.
        self.invalidate(target)
    }

    fn current_authority(
        &mut self,
        target: PeerId,
    ) -> Result<(ManagerStatus, AuthorityRecordDigest), ScheduledError> {
        if self
            .owner
            .anchor
            .as_ref()
            .is_none_or(|gate| !gate.is_ready())
        {
            self.owner.shutdown();
            self.policy.cancel_all();
            return Err(PersistentError::Anchor(AnchorError::Uncertain).into());
        }
        if self.owner.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        let store = self
            .owner
            .store
            .get_mut()
            .map_err(|_| PersistentError::Store(StoreError::Poisoned))?;
        let status = self.owner.manager.status(store, target);
        if !matches!(
            status,
            ManagerStatus::RouteChanged
                | ManagerStatus::Retired(Retirement::Expired | Retirement::TransportFailed)
        ) {
            return Err(ScheduleError::Ineligible.into());
        }
        let expected = self
            .owner
            .manager
            .slots
            .get(&target)
            .and_then(|slot| slot.authority_digest)
            .ok_or(ScheduleError::Ineligible)?;
        let record = store
            .pairing_state(target)
            .map_err(PersistentError::Store)?
            .and_then(|state| state.active_record())
            .ok_or(ScheduledError::AuthorityChanged)?;
        match store
            .check_paired_peer(target, record.generation, record.remote_leaf_pin, PROTOCOL)
            .map_err(PersistentError::Store)?
        {
            Ok(current)
                if current.local_peer.0 == self.owner.manager.local
                    && current.remote_peer.0 == target
                    && current.target.0 == self.owner.manager.local
                    && current.digest() == expected =>
            {
                Ok((status, expected))
            }
            _ => Err(ScheduledError::AuthorityChanged),
        }
    }

    /// Trusted host route-restoration event. At most one ticket per epoch.
    pub fn arm(&mut self, target: PeerId, deadline: Instant) -> Result<Instant, QueuedError> {
        let event = *self
            .epochs
            .get(&target)
            .ok_or(ScheduledError::Policy(ScheduleError::Ineligible))?;
        let (status, digest) = self.current_authority(target)?;
        let now = Instant::now();
        if deadline
            .checked_duration_since(now)
            .is_none_or(|left| left > Duration::from_secs(5))
        {
            return Err(ScheduledError::Policy(ScheduleError::InvalidEvent).into());
        }
        Ok(self
            .policy
            .schedule(target, event, digest, status, now, deadline)
            .map_err(ScheduledError::from)?)
    }

    /// Poll one due reconnect. Selection and original must be fresh.
    /// Never replay application work, and never retry a consumed ticket.
    pub fn poll_reconnect<P, F, B>(
        &mut self,
        target: PeerId,
        ledger: &mut RequestLedger,
        prepare: B,
        connector: F,
    ) -> Result<(ReconnectPoll, Vec<DiscardedRead>), QueuedError>
    where
        P: DnsSdMdnsProvider,
        B: FnOnce(
            &mut RequestLedger,
            Instant,
        ) -> Result<(SelectedRequest<P>, OutboundSettings), SelectionFailure>,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        if self.owner.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        let ticket = match self
            .policy
            .poll(target, Instant::now())
            .map_err(ScheduledError::from)?
        {
            Poll::Idle => return Ok((ReconnectPoll::Idle, Vec::new())),
            Poll::Waiting { due_at } => return Ok((ReconnectPoll::Waiting { due_at }, Vec::new())),
            Poll::Expired => return Ok((ReconnectPoll::Expired, Vec::new())),
            Poll::Dispatch(ticket) => ticket,
        };
        if ticket.target() != target || self.epochs.get(&target) != Some(&ticket.event()) {
            return Err(ScheduledError::Policy(ScheduleError::StaleEvent).into());
        }
        if self.current_authority(target)?.1 != ticket.authority() {
            return Err(ScheduledError::AuthorityChanged.into());
        }
        let dispatch_at = Instant::now();
        if dispatch_at >= ticket.deadline() {
            return Ok((ReconnectPoll::Expired, Vec::new()));
        }
        let (selected, settings) = prepare(ledger, ticket.deadline())
            .map_err(|e| ScheduledError::Selection(Box::new(e)))?;
        if selected.request.context.target_id != target
            || selected.request.policy != SelectionPolicy::Refresh
            || selected.selected_at < dispatch_at
            || selected.request.deadline > ticket.deadline()
        {
            return Err(ScheduledError::InvalidSelection.into());
        }
        if Instant::now() >= ticket.deadline() {
            return Ok((ReconnectPoll::Expired, Vec::new()));
        }
        let discarded = self.reconnect_setup(ledger, selected, settings, connector)?;
        Ok((ReconnectPoll::Connected, discarded))
    }

    pub fn cancel_reconnect(&mut self, target: PeerId) -> bool {
        self.policy.cancel(target)
    }

    fn invalidate(&mut self, target: PeerId) -> Result<Vec<DiscardedRead>, QueuedError> {
        match self.queue.invalidate_target(target, Instant::now()) {
            Ok(discarded) => {
                for item in &discarded {
                    self.cancellations.remove(&item.original);
                }
                Ok(discarded)
            }
            Err(error) => {
                self.owner.shutdown();
                self.policy.cancel_all();
                self.cancellations.clear();
                Err(error.into())
            }
        }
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
    ) -> Result<(), QueuedError> {
        Ok(self.owner.bind_read_admission(
            target,
            host,
            physical_device,
            route_id,
            route_generation,
            demand,
        )?)
    }

    pub fn route_changed(&mut self, target: PeerId) -> Result<QueuedLifecycle, QueuedError> {
        let status = self.owner.route_changed(target);
        Ok(QueuedLifecycle {
            status,
            discarded: self.invalidate(target)?,
        })
    }
    pub fn close(&mut self, target: PeerId) -> Result<QueuedLifecycle, QueuedError> {
        self.policy.cancel(target);
        let status = self.owner.close(target);
        Ok(QueuedLifecycle {
            status,
            discarded: self.invalidate(target)?,
        })
    }
    pub fn split(&mut self) -> (SharedInbound<'_>, SharedQueuedOutbound<'_, 'a, S>) {
        let (inbound, outbound) = self.owner.split();
        (
            inbound,
            SharedQueuedOutbound {
                outbound,
                queue: &mut self.queue,
                cancellations: &mut self.cancellations,
                epochs: &self.epochs,
            },
        )
    }
    pub fn checkpoint(&mut self) -> Result<ClaimCheckpoint, QueuedError> {
        Ok(self.owner.checkpoint()?)
    }
    pub fn shutdown(&mut self) -> Vec<DiscardedRead> {
        self.owner.shutdown();
        self.policy.cancel_all();
        self.cancellations.clear();
        self.queue.stop()
    }
}

pub struct SharedQueuedOutbound<'b, 'a, S: DeadlineIo> {
    outbound: SharedOutbound<'b, 'a, S>,
    queue: &'b mut ReadAdmissionQueue,
    cancellations: &'b mut BTreeMap<u128, ReadCancellation>,
    epochs: &'b BTreeMap<PeerId, u64>,
}

impl<S: DeadlineIo> SharedQueuedOutbound<'_, '_, S> {
    fn context(&mut self, target: PeerId) -> Result<ReadContext, ScheduledError> {
        let (session, digest) = self.outbound.binding(target)?;
        let generation = *self
            .epochs
            .get(&target)
            .ok_or(ScheduledError::InvalidOwner)?;
        let local = self.outbound.manager.local;
        let authority_generation = {
            let store = self.outbound.store.try_lock().map_err(|e| {
                PersistentError::Store(match e {
                    TryLockError::WouldBlock => StoreError::Busy,
                    TryLockError::Poisoned(_) => StoreError::Poisoned,
                })
            })?;
            let record = store
                .pairing_state(target)
                .map_err(PersistentError::Store)?
                .and_then(|state| state.active_record())
                .ok_or(ScheduledError::AuthorityChanged)?;
            if record.digest() != digest
                || record.local_peer.0 != local
                || record.remote_peer.0 != target
                || record.target.0 != local
                || record.generation.0 == 0
            {
                return Err(ScheduledError::AuthorityChanged);
            }
            record.generation
        };
        Ok(ReadContext {
            local,
            target,
            generation: authority_generation,
            authority: digest,
            route_generation: generation,
            session,
        })
    }
    pub fn enqueue(
        &mut self,
        target: PeerId,
        original: u128,
        deadline: Instant,
    ) -> Result<ReadCancellation, QueuedError> {
        self.outbound.manager.validate_original(original)?;
        let context = self.context(target)?;
        let handle = ReadCancellation(Arc::new(AtomicBool::new(false)));
        if let Err(error) = self.queue.enqueue(
            ReadIntent {
                original,
                context,
                deadline,
            },
            Instant::now(),
        ) {
            if matches!(error, QueueError::ClockRegression(_)) {
                self.shutdown();
            }
            return Err(error.into());
        }
        self.cancellations.insert(original, handle.clone());
        Ok(handle)
    }
    fn remove_discarded(&mut self, discarded: &[DiscardedRead]) {
        for item in discarded {
            self.cancellations.remove(&item.original);
        }
    }
    fn shutdown(&mut self) -> Vec<DiscardedRead> {
        self.outbound.manager.shutdown();
        self.cancellations.clear();
        self.queue.stop()
    }
    fn queue_failure(&mut self, report: &mut QueuedReadPoll, error: QueueError) {
        report.queue_error = Some(error);
        report.discarded.extend(self.shutdown());
    }
    pub fn pending_count(&self) -> usize {
        self.queue.pending_count()
    }
    fn discard_batch(
        &mut self,
        report: &mut QueuedReadPoll,
        originals: &[u128],
        reason: DiscardReason,
    ) {
        for &original in originals {
            self.cancellations.remove(&original);
            report.discarded.push(DiscardedRead { original, reason });
        }
    }
    /// Poll a single bounded group immediately; there is no artificial wait
    /// to accumulate requests. Each selected ID is reported exactly once.
    pub fn poll_reads(&mut self) -> QueuedReadPoll {
        let mut report = QueuedReadPoll::default();
        if self
            .outbound
            .anchor
            .as_ref()
            .is_none_or(|gate| !gate.is_ready())
            || self.outbound.manager.stopped
        {
            report.discarded.extend(self.shutdown());
            return report;
        }
        let now = Instant::now();
        let cancelled: Vec<_> = self
            .cancellations
            .iter()
            .filter(|(_, handle)| handle.is_cancelled())
            .map(|(&original, _)| original)
            .collect();
        for original in cancelled {
            match self.queue.cancel(original, now) {
                Ok(discarded) => {
                    self.remove_discarded(&discarded);
                    report.discarded.extend(discarded);
                }
                Err(error) => {
                    self.queue_failure(&mut report, error);
                    return report;
                }
            }
        }
        let observed = catch_unwind(AssertUnwindSafe(|| {
            self.queue
                .pending_targets()
                .into_iter()
                .filter_map(|target| self.context(target).ok())
                .collect::<Vec<_>>()
        }));
        let current = match observed {
            Ok(current) => current,
            Err(_) => {
                report.discarded.extend(self.shutdown());
                return report;
            }
        };
        if self.outbound.manager.stopped {
            report.discarded.extend(self.shutdown());
            return report;
        }
        let polled = match self.queue.poll(Instant::now(), &current) {
            Ok(polled) => polled,
            Err(error) => {
                self.queue_failure(&mut report, error);
                return report;
            }
        };
        self.remove_discarded(&polled.discarded);
        report.discarded.extend(polled.discarded);
        let Some(batch) = polled.batch else {
            return report;
        };
        let originals: Vec<_> = batch
            .intents()
            .iter()
            .map(|intent| intent.original)
            .collect();
        let context = batch.context();
        // Keep the issued batch inside this exclusive owner. No caller can
        // retain it across close, route invalidation, reconnect or shutdown.
        let current = match catch_unwind(AssertUnwindSafe(|| self.context(context.target))) {
            Ok(Ok(current)) => current,
            Ok(Err(_)) => {
                match self.queue.invalidate_target(context.target, Instant::now()) {
                    Ok(discarded) => {
                        self.remove_discarded(&discarded);
                        report.discarded.extend(discarded);
                    }
                    Err(error) => self.queue_failure(&mut report, error),
                }
                if self.outbound.manager.stopped {
                    report.discarded.extend(self.shutdown());
                }
                return report;
            }
            Err(_) => {
                // The queue still owns the issued batch; drain it exactly once.
                report.discarded.extend(self.shutdown());
                return report;
            }
        };
        if let Some(original) = originals.iter().copied().find(|id| {
            self.cancellations
                .get(id)
                .is_some_and(ReadCancellation::is_cancelled)
        }) {
            // Cancellation while the queue owns the issued group retires the
            // group; after take, each original has its independent flag.
            match self.queue.cancel(original, Instant::now()) {
                Ok(discarded) => {
                    self.remove_discarded(&discarded);
                    report.discarded.extend(discarded);
                }
                Err(error) => self.queue_failure(&mut report, error),
            }
            return report;
        }
        let intents = match self.queue.take_batch(batch, Instant::now(), current) {
            Ok(Ok(intents)) => intents,
            Ok(Err(discarded)) => {
                self.remove_discarded(&discarded);
                report.discarded.extend(discarded);
                return report;
            }
            Err(error) => {
                self.queue_failure(&mut report, error);
                return report;
            }
        };
        let flags: Option<Vec<_>> = intents
            .iter()
            .map(|intent| self.cancellations.remove(&intent.original))
            .collect();
        let Some(flags) = flags else {
            self.discard_batch(&mut report, &originals, DiscardReason::Stopped);
            report.discarded.extend(self.shutdown());
            return report;
        };
        let requests: Vec<_> = intents
            .iter()
            .zip(&flags)
            .map(|(intent, flag)| GroupRead {
                original: intent.original,
                deadline: intent.deadline,
                cancelled: flag.0.as_ref(),
            })
            .collect();
        report.batch = Some(
            match catch_unwind(AssertUnwindSafe(|| {
                self.outbound.read_group(
                    context.target,
                    context.session,
                    context.authority,
                    &requests,
                )
            })) {
                Ok(Ok(result)) => QueuedReadBatch::Executed(result),
                Ok(Err(error)) => QueuedReadBatch::Rejected {
                    originals,
                    error: error.into(),
                },
                Err(_) => {
                    self.outbound.manager.shutdown();
                    QueuedReadBatch::Interrupted { originals }
                }
            },
        );
        if self.outbound.manager.stopped {
            report.discarded.extend(self.shutdown());
        }
        report
    }
}

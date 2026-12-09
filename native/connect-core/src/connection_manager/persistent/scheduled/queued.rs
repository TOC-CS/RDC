//! Exclusive, host-polled queued read owner. A batch is never exposed to the
//! caller: selection, fresh context validation and execution are one owner
//! operation. There is no worker thread, timer, public dispatch token or retry.
use super::{ReconnectPoll, ScheduledConnectionManager, ScheduledError};
use crate::connection_manager::persistent::{
    GroupRead, GroupReadReport, PersistentConnectionManager, PersistentError,
};
use crate::connection_manager::read_admission::{
    DiscardReason, DiscardedRead, QueueError, ReadAdmissionQueue, ReadContext, ReadIntent,
};
use crate::connection_manager::{ManagerError, ManagerStatus};
use crate::measured_route::{SelectedRequest, SelectionFailure};
use crate::outbound_attempt::{AttemptSpec, AuthenticatedStream, ConnectorError};
use crate::outbound_claims::ClaimCheckpoint;
use crate::request_controller::OutboundSettings;
use crate::request_timing::RequestLedger;
use crate::route_capture::AttemptToken;
use crate::session_stream::DeadlineIo;
use crate::PeerId;
use rdc_fc1_discovery::{ConnectPermit, DnsSdMdnsProvider};
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct ReadQueueConfig {
    pub pending: usize,
    pub per_target: usize,
    pub history: usize,
    pub group: usize,
}

#[derive(Debug)]
pub enum QueuedError {
    Queue(QueueError),
    Scheduled(ScheduledError),
}

impl From<QueueError> for QueuedError {
    fn from(error: QueueError) -> Self {
        Self::Queue(error)
    }
}

impl From<ScheduledError> for QueuedError {
    fn from(error: ScheduledError) -> Self {
        Self::Scheduled(error)
    }
}

impl From<PersistentError> for QueuedError {
    fn from(error: PersistentError) -> Self {
        Self::Scheduled(error.into())
    }
}

impl From<ManagerError> for QueuedError {
    fn from(error: ManagerError) -> Self {
        Self::Scheduled(error.into())
    }
}

/// Cancellation is monotonic and only checked before dispatch. It does not
/// interrupt an in-flight exchange, revoke authority or release a consumed ID.
#[derive(Clone, Debug)]
pub struct ReadCancellation(pub(in crate::connection_manager::persistent) Arc<AtomicBool>);

impl ReadCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub enum QueuedReadBatch {
    Executed(GroupReadReport),
    /// Admission refused before durable reservation; each selected ID is
    /// retired in process-local queue history, never silently re-enqueued.
    Rejected {
        originals: Vec<u128>,
        error: ScheduledError,
    },
    /// A panic escaped execution. Remote and reservation outcomes are not
    /// inferred; the entire owner is shut down and the IDs are never retried.
    Interrupted {
        originals: Vec<u128>,
    },
}

#[derive(Debug, Default)]
pub struct QueuedReadPoll {
    pub discarded: Vec<DiscardedRead>,
    pub batch: Option<QueuedReadBatch>,
    /// ClockRegression retains the associated terminal discard list.
    pub queue_error: Option<QueueError>,
}

#[derive(Debug)]
pub struct QueuedLifecycle {
    pub status: ManagerStatus,
    pub discarded: Vec<DiscardedRead>,
}

/// Owns the scheduled connection manager and never returns a mutable reference
/// to it. The raw queue's issued batches remain entirely private to this
/// adapter. Ordinary owner access is serialized by Rust's exclusive borrow.
pub struct QueuedConnectionManager<'a, S: DeadlineIo> {
    scheduled: ScheduledConnectionManager<'a, S>,
    queue: ReadAdmissionQueue,
    cancellations: BTreeMap<u128, ReadCancellation>,
}

impl<'a, S: DeadlineIo> QueuedConnectionManager<'a, S> {
    pub fn new(
        owner: PersistentConnectionManager<'a, S>,
        base_delay: Duration,
        max_jitter: Duration,
        config: ReadQueueConfig,
    ) -> Result<Self, QueuedError> {
        if owner.anchor.is_none() {
            return Err(ScheduledError::InvalidOwner.into());
        }
        let queue = ReadAdmissionQueue::new(
            owner.manager.local,
            config.pending,
            config.per_target,
            config.history,
            config.group,
        )?;
        Ok(Self {
            scheduled: ScheduledConnectionManager::new(owner, base_delay, max_jitter)?,
            queue,
            cancellations: BTreeMap::new(),
        })
    }

    pub fn connect<P, F>(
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
        if self.queue.has_seen(selected.request.original_id) {
            return Err(PersistentError::DuplicateOriginal.into());
        }
        Ok(self
            .scheduled
            .connect(ledger, selected, settings, connector)?)
    }

    pub fn arm(&mut self, target: PeerId, deadline: Instant) -> Result<Instant, QueuedError> {
        Ok(self.scheduled.arm(target, deadline)?)
    }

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
        let queue = &self.queue;
        let outcome =
            self.scheduled
                .poll_reconnect_checked(target, ledger, prepare, connector, |id| {
                    !queue.has_seen(id)
                })?;
        // A newly authenticated session can never inherit queued intents
        // from the previous connection, even if the authority digest matches.
        let discarded = if outcome == ReconnectPoll::Connected {
            self.invalidate(target)?
        } else {
            Vec::new()
        };
        Ok((outcome, discarded))
    }

    // Only owner-observed current binding, not caller-supplied route/Ready
    // claims. The scheduler's connection epoch changes on fresh reconnection.
    fn context(&mut self, target: PeerId) -> Result<ReadContext, ScheduledError> {
        let session = self.scheduled.session_id(target)?;
        let generation = *self
            .scheduled
            .epochs
            .get(&target)
            .ok_or(ScheduledError::InvalidOwner)?;
        let owner = &self.scheduled.owner;
        let digest = owner
            .manager
            .slots
            .get(&target)
            .and_then(|slot| slot.authority_digest)
            .ok_or(ScheduledError::AuthorityChanged)?;
        let record = owner
            .store
            .pairing_state(target)
            .map_err(PersistentError::Store)?
            .and_then(|state| state.active_record())
            .ok_or(ScheduledError::AuthorityChanged)?;
        if record.digest() != digest
            || record.local_peer.0 != owner.manager.local
            || record.remote_peer.0 != target
            || record.target.0 != owner.manager.local
            || record.generation.0 == 0
        {
            return Err(ScheduledError::AuthorityChanged);
        }
        Ok(ReadContext {
            local: owner.manager.local,
            target,
            generation: record.generation,
            authority: digest,
            route_generation: generation,
            session,
        })
    }

    /// Submit only a new original for a presently authenticated live slot.
    /// The queue remains process-local; durable reservation occurs at poll.
    pub fn enqueue(
        &mut self,
        target: PeerId,
        original: u128,
        deadline: Instant,
    ) -> Result<ReadCancellation, QueuedError> {
        self.scheduled.owner.ensure_anchor_ready()?;
        if self.scheduled.owner.manager.stopped {
            return Err(QueueError::Stopped.into());
        }
        self.scheduled.owner.manager.validate_original(original)?;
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
                self.scheduled.shutdown();
                self.cancellations.clear();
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

    fn invalidate(&mut self, target: PeerId) -> Result<Vec<DiscardedRead>, QueuedError> {
        match self.queue.invalidate_target(target, Instant::now()) {
            Ok(discarded) => {
                self.remove_discarded(&discarded);
                Ok(discarded)
            }
            Err(error) => {
                if matches!(error, QueueError::ClockRegression(_)) {
                    self.scheduled.shutdown();
                    self.cancellations.clear();
                }
                Err(error.into())
            }
        }
    }

    fn queue_failure(&mut self, report: &mut QueuedReadPoll, error: QueueError) {
        // The error carries any clock-regression drain. All other remaining
        // pending IDs are returned by the queue's terminal stop.
        if let QueueError::ClockRegression(ref discarded) = error {
            self.remove_discarded(discarded);
        }
        report.queue_error = Some(error);
        report.discarded.extend(self.shutdown());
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
        if self.scheduled.owner.ensure_anchor_ready().is_err()
            || self.scheduled.owner.manager.stopped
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
        if self.scheduled.owner.manager.stopped {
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
                if self.scheduled.owner.manager.stopped {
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
                self.scheduled.read_group(
                    context.target,
                    context.session,
                    context.authority,
                    &requests,
                )
            })) {
                Ok(Ok(result)) => QueuedReadBatch::Executed(result),
                Ok(Err(error)) => QueuedReadBatch::Rejected { originals, error },
                Err(_) => {
                    self.scheduled.shutdown();
                    QueuedReadBatch::Interrupted { originals }
                }
            },
        );
        if self.scheduled.owner.manager.stopped {
            report.discarded.extend(self.shutdown());
        }
        report
    }

    pub fn route_changed(&mut self, target: PeerId) -> Result<QueuedLifecycle, QueuedError> {
        let status = self.scheduled.route_changed(target);
        Ok(QueuedLifecycle {
            status,
            discarded: self.invalidate(target)?,
        })
    }

    pub fn close(&mut self, target: PeerId) -> Result<QueuedLifecycle, QueuedError> {
        let status = self.scheduled.close(target);
        Ok(QueuedLifecycle {
            status,
            discarded: self.invalidate(target)?,
        })
    }

    pub fn cancel_reconnect(&mut self, target: PeerId) -> bool {
        self.scheduled.cancel(target)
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
        Ok(self.scheduled.bind_read_admission(
            target,
            host,
            physical_device,
            route_id,
            route_generation,
            demand,
        )?)
    }

    pub fn status(&mut self, target: PeerId) -> ManagerStatus {
        self.scheduled.status(target)
    }

    pub fn checkpoint(&self) -> Result<ClaimCheckpoint, QueuedError> {
        Ok(self.scheduled.checkpoint()?)
    }

    pub fn pending_count(&self) -> usize {
        self.queue.pending_count()
    }

    pub fn shutdown(&mut self) -> Vec<DiscardedRead> {
        self.scheduled.shutdown();
        self.cancellations.clear();
        self.queue.stop()
    }
}

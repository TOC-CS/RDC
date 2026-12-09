//! Exclusive host-driven owner for one-shot automatic transport recovery.
//! A trusted host reports route readiness and drives polls. No timers, retries,
//! background service or replay of the original application operation.
mod queued;
use super::{PersistentConnectionManager, PersistentError};
use crate::connection_manager::reconnect_policy::{Poll, ReconnectPolicy, ScheduleError};
use crate::connection_manager::{ManagerError, ManagerStatus};
use crate::managed_connection::Retirement;
use crate::measured_route::{SelectedRequest, SelectionFailure, SelectionPolicy};
use crate::outbound_attempt::{AttemptSpec, AuthenticatedStream, ConnectorError};
use crate::outbound_claims::ClaimCheckpoint;
use crate::pairing::AuthorityRecordDigest;
use crate::request_controller::OutboundSettings;
use crate::request_timing::RequestLedger;
use crate::route_capture::AttemptToken;
use crate::session_stream::DeadlineIo;
use crate::{Outcome, PeerId, PROTOCOL};
pub use queued::{
    QueuedConnectionManager, QueuedError, QueuedLifecycle, QueuedReadBatch, QueuedReadPoll,
    ReadCancellation, ReadQueueConfig,
};
use rdc_fc1_discovery::{ConnectPermit, DnsSdMdnsProvider};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const MAX_WINDOW: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum ScheduledError {
    Policy(ScheduleError),
    Owner(Box<PersistentError>),
    Selection(Box<SelectionFailure>),
    InvalidSelection,
    AuthorityChanged,
    InvalidOwner,
}

impl From<ScheduleError> for ScheduledError {
    fn from(error: ScheduleError) -> Self {
        Self::Policy(error)
    }
}
impl From<PersistentError> for ScheduledError {
    fn from(error: PersistentError) -> Self {
        Self::Owner(Box::new(error))
    }
}
impl From<ManagerError> for ScheduledError {
    fn from(error: ManagerError) -> Self {
        PersistentError::from(error).into()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReconnectPoll {
    Idle,
    Waiting { due_at: Instant },
    Expired,
    Connected,
}

/// The wrapped owner is private and never exposed while scheduling is active.
/// Successful connection generations are bounded by its non-evicting original
/// history. A retirement permits at most one scheduled dispatch until a new
/// authenticated connection succeeds.
pub struct ScheduledConnectionManager<'a, S: DeadlineIo> {
    owner: PersistentConnectionManager<'a, S>,
    policy: ReconnectPolicy,
    epochs: BTreeMap<PeerId, u64>,
}

impl<'a, S: DeadlineIo> ScheduledConnectionManager<'a, S> {
    pub fn new(
        owner: PersistentConnectionManager<'a, S>,
        base_delay: Duration,
        max_jitter: Duration,
    ) -> Result<Self, ScheduledError> {
        if owner.manager.stopped || !owner.manager.slots.is_empty() {
            return Err(ScheduledError::InvalidOwner);
        }
        let policy = ReconnectPolicy::new(owner.manager.target_capacity, base_delay, max_jitter)?;
        Ok(Self {
            owner,
            policy,
            epochs: BTreeMap::new(),
        })
    }

    pub fn connect<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<(), ScheduledError>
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
        self.owner.connect(ledger, selected, settings, connector)?;
        self.epochs.insert(target, 1);
        Ok(())
    }

    /// Trusted host reports a restored usable route (not a remote Ready claim).
    /// The current durable authority must still match the prior live session.
    /// Route restoration must not carry a previously submitted operation ID.
    pub fn arm(&mut self, target: PeerId, deadline: Instant) -> Result<Instant, ScheduledError> {
        self.owner.ensure_anchor_ready()?;
        if self.owner.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        let event = *self.epochs.get(&target).ok_or(ScheduleError::Ineligible)?;
        let status = self.owner.status(target);
        let digest = self.current_authority(target, status)?;
        let now = Instant::now();
        if deadline
            .checked_duration_since(now)
            .is_none_or(|left| left > MAX_WINDOW)
        {
            return Err(ScheduleError::InvalidEvent.into());
        }
        Ok(self
            .policy
            .schedule(target, event, digest, status, now, deadline)?)
    }

    /// Poll from the trusted owner loop. Only a due ticket invokes prepare.
    /// The trusted factory must select a fresh route and a fresh original using
    /// the supplied absolute deadline. Keep the caller's ledger for evidence.
    /// No automatic retry of a failed selection, connect or application read.
    pub fn poll_reconnect<P, F, B>(
        &mut self,
        target: PeerId,
        ledger: &mut RequestLedger,
        prepare: B,
        connector: F,
    ) -> Result<ReconnectPoll, ScheduledError>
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
        self.poll_reconnect_checked(target, ledger, prepare, connector, |_| true)
    }

    fn poll_reconnect_checked<P, F, B, C>(
        &mut self,
        target: PeerId,
        ledger: &mut RequestLedger,
        prepare: B,
        connector: F,
        admit_original: C,
    ) -> Result<ReconnectPoll, ScheduledError>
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
        C: FnOnce(u128) -> bool,
    {
        self.owner.ensure_anchor_ready()?;
        let ticket = match self.policy.poll(target, Instant::now())? {
            Poll::Idle => return Ok(ReconnectPoll::Idle),
            Poll::Waiting { due_at } => return Ok(ReconnectPoll::Waiting { due_at }),
            Poll::Expired => return Ok(ReconnectPoll::Expired),
            Poll::Dispatch(ticket) => ticket,
        };
        // The ticket is consumed within this owner and never returned to the
        // host. A panicking or failed factory cannot cause a second dispatch.
        if ticket.target() != target || self.epochs.get(&target) != Some(&ticket.event()) {
            return Err(ScheduleError::StaleEvent.into());
        }
        let status = self.owner.status(target);
        if self.current_authority(target, status)? != ticket.authority() {
            return Err(ScheduledError::AuthorityChanged);
        }
        let next = ticket
            .event()
            .checked_add(1)
            .ok_or(ScheduleError::Exhausted)?;
        let dispatch_at = Instant::now();
        if dispatch_at >= ticket.deadline() {
            return Ok(ReconnectPoll::Expired);
        }
        let (selected, settings) = prepare(ledger, ticket.deadline())
            .map_err(|error| ScheduledError::Selection(Box::new(error)))?;
        // Never use a pre-existing selection or extend the scheduled window.
        if selected.request.context.target_id != target
            || selected.request.policy != SelectionPolicy::Refresh
            || selected.selected_at < dispatch_at
            || selected.request.deadline > ticket.deadline()
        {
            return Err(ScheduledError::InvalidSelection);
        }
        if Instant::now() >= ticket.deadline() {
            return Ok(ReconnectPoll::Expired);
        }
        // Revalidate exact authority and consume the fresh original in the
        // existing durable owner before the connector can be called.
        if !admit_original(selected.request.original_id) {
            return Err(PersistentError::DuplicateOriginal.into());
        }
        self.owner
            .reconnect(ledger, selected, settings, connector)?;
        self.epochs.insert(target, next);
        Ok(ReconnectPoll::Connected)
    }

    fn current_authority(
        &self,
        target: PeerId,
        status: ManagerStatus,
    ) -> Result<AuthorityRecordDigest, ScheduledError> {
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
        let store = &*self.owner.store;
        let record = store
            .pairing_state(target)
            .map_err(PersistentError::Store)?
            .and_then(|state| state.active_record())
            .ok_or(ScheduledError::AuthorityChanged)?;
        let approved = store
            .check_paired_peer(target, record.generation, record.remote_leaf_pin, PROTOCOL)
            .map_err(PersistentError::Store)?;
        match approved {
            Ok(current)
                if current.local_peer.0 == self.owner.manager.local
                    && current.remote_peer.0 == target
                    && current.target.0 == self.owner.manager.local
                    && current.digest() == expected =>
            {
                Ok(expected)
            }
            _ => Err(ScheduledError::AuthorityChanged),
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
    ) -> Result<(), ScheduledError> {
        Ok(self.owner.bind_read_admission(
            target,
            host,
            physical_device,
            route_id,
            route_generation,
            demand,
        )?)
    }

    pub fn status(&mut self, target: PeerId) -> ManagerStatus {
        self.owner.status(target)
    }
    pub fn session_id(&mut self, target: PeerId) -> Result<[u8; 32], ScheduledError> {
        Ok(self.owner.session_id(target)?)
    }
    pub fn read(&mut self, target: PeerId, original: u128) -> Result<Outcome, ScheduledError> {
        Ok(self.owner.read(target, original)?)
    }
    pub fn read_group(
        &mut self,
        target: PeerId,
        session: [u8; 32],
        digest: crate::pairing::AuthorityRecordDigest,
        requests: &[super::GroupRead<'_>],
    ) -> Result<super::GroupReadReport, ScheduledError> {
        Ok(self.owner.read_group(target, session, digest, requests)?)
    }

    pub fn route_changed(&mut self, target: PeerId) -> ManagerStatus {
        self.owner.route_changed(target)
    }
    pub fn cancel(&mut self, target: PeerId) -> bool {
        self.policy.cancel(target)
    }
    pub fn close(&mut self, target: PeerId) -> ManagerStatus {
        self.policy.cancel(target);
        self.owner.close(target)
    }
    pub fn shutdown(&mut self) {
        self.policy.cancel_all();
        self.owner.shutdown();
    }
    pub fn checkpoint(&self) -> Result<ClaimCheckpoint, ScheduledError> {
        Ok(self.owner.checkpoint()?)
    }
}

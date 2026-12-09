use crate::durable::DurableCore;
use crate::measured_route::SelectedRequest;
use crate::outbound_attempt::{AttemptSpec, AuthenticatedStream, ConnectorError};
use crate::pairing::{self, AuthorityRecordDigest, LeafPin};
use crate::request_controller::{
    ControllerError, OutboundSettings, RequestController, RequestFailure,
};
use crate::request_timing::RequestLedger;
use crate::route_capture::AttemptToken;
use crate::runtime_admission::{
    Admission, AdmissionError, AuthenticatedTarget, HostAdmission, OriginalOperation, Settlement,
    WorkBinding, WorkDemand,
};
use crate::session_stream::{DeadlineIo, SessionStream, StreamError};
use crate::wire::{self, Kind};
use crate::{OperationId, Outcome, PeerId};
use rdc_fc1_discovery::capture::ObservedOutcome;
use rdc_fc1_discovery::{ConnectPermit, DnsSdMdnsProvider};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retirement {
    Closed,
    Expired,
    AuthorityChanged,
    StoreUnavailable,
    TransportFailed,
    RemoteDenied,
    RemoteUncertain,
    RemoteRejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManagedStatus {
    LocallyReady,
    Retired(Retirement),
}

#[derive(Debug)]
pub enum ManagedError {
    InvalidCapacity,
    InvalidEvidence,
    Admission(AdmissionError),
    AdmissionRequired,
    Controller(Box<ControllerError>),
    Request(Box<RequestFailure>),
    Retired(Retirement),
    DuplicateOriginal,
    HistoryFull,
    InvalidOriginal,
    Stream(Box<StreamError>),
    PostRead {
        observed: Outcome,
        retirement: Retirement,
    },
}

struct ReadAdmission {
    host: Arc<HostAdmission>,
    target: AuthenticatedTarget,
    demand: WorkDemand,
}

pub struct ManagedConnection<S: DeadlineIo> {
    stream: Option<SessionStream<S>>,
    peer_id: PeerId,
    target_id: PeerId,
    authority_generation: u64,
    original_id: u128,
    local_pin: LeafPin,
    remote_pin: LeafPin,
    protocol: u16,
    deadline: Instant,
    authority_digest: AuthorityRecordDigest,
    session_id: [u8; 32],
    history_capacity: usize,
    claimed: BTreeSet<u128>,
    retired: Option<Retirement>,
    read_admission: Option<ReadAdmission>,
}

impl<S: DeadlineIo> fmt::Debug for ManagedConnection<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedConnection")
            .field("original_id", &self.original_id)
            .field("history_len", &self.claimed.len())
            .field("retired", &self.retired)
            .finish_non_exhaustive()
    }
}

impl<S: DeadlineIo> ManagedConnection<S> {
    pub fn connect<P, F>(
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        store: &DurableCore,
        history_capacity: usize,
        connector: F,
    ) -> Result<Self, ManagedError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        if !(1..=4096).contains(&history_capacity) {
            return Err(ManagedError::InvalidCapacity);
        }

        let original_id = selected.request.original_id;
        let context = selected.request.context;
        let peer_id = context.peer_id;
        let target_id = context.target_id;
        let authority_generation = context.authority_generation;
        let deadline = selected.request.deadline.min(selected.route.expires_at());
        let local_pin = settings.local_pin;
        let remote_pin = settings.remote_pin;
        let protocol = settings.local_offer.protocol;

        let mut controller = RequestController::new(ledger, selected, settings)
            .map_err(|e| ManagedError::Controller(Box::new(e)))?;
        let ready = controller
            .run(ledger, store, connector)
            .map_err(|e| ManagedError::Request(Box::new(e)))?;

        let (session_id, authority_digest) = {
            let evidence = ready.evidence();
            if evidence.original_id() != original_id
                || evidence.context() != context
                || !matches!(evidence.observation(), Some(ObservedOutcome::ReadyReported))
                || !matches!(evidence.decoded_outcome(), Some(Outcome::Value(_)))
            {
                return Err(ManagedError::InvalidEvidence);
            }
            match (evidence.session_id(), evidence.authority_digest()) {
                (Some(session_id), Some(digest)) => (session_id, digest),
                _ => return Err(ManagedError::InvalidEvidence),
            }
        };

        let mut stream = ready.into_stream();
        match stream.session_id() {
            Ok(actual) if actual == session_id => {}
            Ok(_) => {
                stream.close();
                return Err(ManagedError::InvalidEvidence);
            }
            Err(e) => {
                stream.close();
                return Err(ManagedError::Stream(Box::new(e)));
            }
        }

        let mut claimed = BTreeSet::new();
        claimed.insert(original_id);

        let mut connection = Self {
            stream: Some(stream),
            peer_id,
            target_id,
            authority_generation,
            original_id,
            local_pin,
            remote_pin,
            protocol,
            deadline,
            authority_digest,
            session_id,
            history_capacity,
            claimed,
            retired: None,
            read_admission: None,
        };

        if let Some(reason) = connection.ensure_live(store) {
            return Err(ManagedError::Retired(reason));
        }
        Ok(connection)
    }

    pub fn status(&mut self, store: &DurableCore) -> ManagedStatus {
        match self.ensure_live(store) {
            Some(reason) => ManagedStatus::Retired(reason),
            None => ManagedStatus::LocallyReady,
        }
    }

    /// Attach the trusted owner's shared read-admission context once, before
    /// the first read. Physical device and route identities must be supplied by
    /// the authenticated runtime owner; a target alias or generation alone is
    /// not an identity. This staged API does not protect the earlier handshake
    /// or qualify legacy unbound connections for production.
    pub fn bind_read_admission(
        &mut self,
        host: Arc<HostAdmission>,
        physical_device: [u8; 32],
        route_id: [u8; 32],
        route_generation: u64,
        demand: WorkDemand,
    ) -> Result<(), ManagedError> {
        if self.read_admission.is_some()
            || self.claimed.len() != 1
            || !self.claimed.contains(&self.original_id)
            || self.retirement_hint().is_some()
        {
            return Err(ManagedError::Admission(AdmissionError::InvalidTransition));
        }
        let target = AuthenticatedTarget::from_authenticated_parts(
            physical_device,
            self.target_id,
            self.session_id,
            route_id,
            route_generation,
        )
        .map_err(ManagedError::Admission)?;
        self.read_admission = Some(ReadAdmission {
            host,
            target,
            demand,
        });
        Ok(())
    }

    pub fn read(&mut self, store: &DurableCore, original: u128) -> Result<Outcome, ManagedError> {
        self.read_inner(store, original, None)
    }

    /// Execute a read with short, independent authority checks before and
    /// after transport I/O. The trusted owner must supply the same durable
    /// store used at connection establishment. This primitive does not
    /// replace the persistent manager's independently anchored claim ledger.
    /// Store contention or poisoning is terminal; never replay the read.
    pub fn read_shared(
        &mut self,
        store: &std::sync::Mutex<DurableCore>,
        original: u128,
    ) -> Result<Outcome, ManagedError> {
        self.read_validated(original, None, |connection| {
            connection.ensure_shared_live(store)
        })
    }

    pub(crate) fn shared_session_id(
        &mut self,
        store: &std::sync::Mutex<DurableCore>,
    ) -> Result<[u8; 32], ManagedError> {
        if let Some(reason) = self.ensure_shared_live(store) {
            return Err(ManagedError::Retired(reason));
        }
        Ok(self.session_id)
    }

    pub(crate) fn preflight_shared_group(
        &mut self,
        store: &std::sync::Mutex<DurableCore>,
        originals: &[u128],
    ) -> Result<(), ManagedError> {
        if let Some(reason) = self.ensure_shared_live(store) {
            return Err(ManagedError::Retired(reason));
        }
        self.validate_group_capacity(originals)
    }

    pub(crate) fn read_shared_before(
        &mut self,
        store: &std::sync::Mutex<DurableCore>,
        original: u128,
        deadline: Instant,
    ) -> Result<Outcome, ManagedError> {
        self.read_validated(original, Some(deadline.min(self.deadline)), |connection| {
            connection.ensure_shared_live(store)
        })
    }

    pub(crate) fn shared_status(&mut self, store: &std::sync::Mutex<DurableCore>) -> ManagedStatus {
        match self.ensure_shared_live(store) {
            Some(reason) => ManagedStatus::Retired(reason),
            None => ManagedStatus::LocallyReady,
        }
    }

    fn ensure_shared_live(&mut self, store: &std::sync::Mutex<DurableCore>) -> Option<Retirement> {
        if let Some(reason) = self.retirement_hint() {
            return Some(self.retire_now(reason));
        }
        // Transport callbacks and destruction occur outside the guard.
        if let Some(reason) = self.check_transport() {
            return Some(reason);
        }
        let failure = match store.try_lock() {
            Ok(guard) => self.authority_failure(&guard),
            Err(_) => Some(Retirement::StoreUnavailable),
        };
        failure.map(|reason| self.retire_now(reason))
    }

    pub(crate) fn preflight_group(
        &mut self,
        store: &DurableCore,
        originals: &[u128],
    ) -> Result<(), ManagedError> {
        if let Some(reason) = self.ensure_live(store) {
            return Err(ManagedError::Retired(reason));
        }
        self.validate_group_capacity(originals)
    }

    fn validate_group_capacity(&self, originals: &[u128]) -> Result<(), ManagedError> {
        if !self
            .stream
            .as_ref()
            .is_some_and(SessionStream::supports_operation_deadline)
        {
            return Err(ManagedError::Stream(Box::new(StreamError::Io(
                std::io::ErrorKind::Unsupported,
            ))));
        }
        if originals.iter().any(|id| self.claimed.contains(id)) {
            return Err(ManagedError::DuplicateOriginal);
        }
        if originals.len() > self.history_capacity.saturating_sub(self.claimed.len()) {
            return Err(ManagedError::HistoryFull);
        }
        Ok(())
    }

    pub(crate) fn read_before(
        &mut self,
        store: &DurableCore,
        original: u128,
        deadline: Instant,
    ) -> Result<Outcome, ManagedError> {
        self.read_inner(store, original, Some(deadline.min(self.deadline)))
    }

    fn read_inner(
        &mut self,
        store: &DurableCore,
        original: u128,
        deadline: Option<Instant>,
    ) -> Result<Outcome, ManagedError> {
        self.read_validated(original, deadline, |connection| {
            connection.ensure_live(store)
        })
    }

    // The validator is private and cannot be supplied by host callers. No
    // admission token or detached transport is exposed.
    fn read_validated<F>(
        &mut self,
        original: u128,
        deadline: Option<Instant>,
        mut validate: F,
    ) -> Result<Outcome, ManagedError>
    where
        F: FnMut(&mut Self) -> Option<Retirement>,
    {
        if let Some(reason) = validate(self) {
            return Err(ManagedError::Retired(reason));
        }
        if original == 0 {
            return Err(ManagedError::InvalidOriginal);
        }
        if self.claimed.contains(&original) {
            return Err(ManagedError::DuplicateOriginal);
        }
        if self.claimed.len() >= self.history_capacity {
            return Err(ManagedError::HistoryFull);
        }

        self.claimed.insert(original);
        let operation: OperationId = original.to_be_bytes();
        let frame = wire::encode(self.peer_id, self.target_id, operation, Kind::Read);
        if self.stream.is_none() {
            self.retire(Retirement::TransportFailed);
            return Err(ManagedError::Retired(Retirement::TransportFailed));
        }
        let scope = self
            .read_admission
            .as_ref()
            .ok_or(ManagedError::AdmissionRequired)?;
        let mut admitted = {
            // Hash the actual canonical frame, rather than trusting caller-supplied
            // payload evidence. The immutable scope is owned by this connection.
            let op = OriginalOperation::from_authenticated_parts(
                operation,
                Sha256::digest(frame).into(),
            )
            .map_err(ManagedError::Admission)?;
            let expected = WorkBinding::new(
                scope.target.clone(),
                op,
                deadline.unwrap_or(self.deadline).min(self.deadline),
            );
            match scope
                .host
                .try_admit(expected.clone(), scope.demand, Instant::now())
                .map_err(ManagedError::Admission)?
            {
                Admission::Admitted(grant) => Some((grant, expected)),
                Admission::Duplicate(_) => return Err(ManagedError::DuplicateOriginal),
            }
        };
        let mut stream = match self.stream.take() {
            Some(stream) => stream,
            None => {
                self.retire(Retirement::TransportFailed);
                return Err(ManagedError::Retired(Retirement::TransportFailed));
            }
        };

        if let Some((grant, expected)) = &mut admitted {
            if let Err(error) =
                scope
                    .host
                    .begin_bound_effect(grant, expected, scope.demand, Instant::now())
            {
                self.stream = Some(stream);
                if let Some((grant, _)) = admitted.take() {
                    grant
                        .settle(Settlement::NotStarted, Instant::now())
                        .map_err(ManagedError::Admission)?;
                }
                return Err(ManagedError::Admission(error));
            }
        }
        let result = match deadline {
            Some(limit) => stream.call_before(&frame, limit),
            None => stream.call(&frame).map(|outcome| (outcome, true)),
        };
        self.stream = Some(stream);

        let outcome = match result {
            Err(e) => {
                let reason = if self.deadline_passed()
                    || deadline.is_some_and(|limit| Instant::now() >= limit)
                {
                    Retirement::Expired
                } else {
                    Retirement::TransportFailed
                };
                self.retire(reason);
                Err(ManagedError::Stream(Box::new(e)))
            }
            Ok((outcome, reusable)) => {
                if !reusable || deadline.is_some_and(|limit| Instant::now() >= limit) {
                    let reason = if self.deadline_passed()
                        || deadline.is_some_and(|limit| Instant::now() >= limit)
                    {
                        Retirement::Expired
                    } else {
                        Retirement::TransportFailed
                    };
                    self.retire(reason);
                    return Err(ManagedError::PostRead {
                        observed: outcome,
                        retirement: reason,
                    });
                }
                match outcome {
                    Outcome::Value(_) => {
                        if let Some(reason) = validate(self) {
                            Err(ManagedError::PostRead {
                                observed: outcome,
                                retirement: reason,
                            })
                        } else if deadline.is_some_and(|limit| Instant::now() >= limit) {
                            self.retire(Retirement::Expired);
                            Err(ManagedError::PostRead {
                                observed: outcome,
                                retirement: Retirement::Expired,
                            })
                        } else {
                            Ok(outcome)
                        }
                    }
                    Outcome::Denied => {
                        self.retire(Retirement::RemoteDenied);
                        Ok(outcome)
                    }
                    Outcome::Uncertain => {
                        self.retire(Retirement::RemoteUncertain);
                        Ok(outcome)
                    }
                    _ => {
                        self.retire(Retirement::RemoteRejected);
                        Ok(outcome)
                    }
                }
            }
        };
        // Only a fully validated successful read can release its reservation.
        // Every ambiguous result, early return, or unwind retains ownership.
        if matches!(outcome, Ok(Outcome::Value(_))) {
            if let Some((grant, _)) = admitted.take() {
                if let Err(error) = grant.settle(Settlement::Completed, Instant::now()) {
                    self.retire(Retirement::TransportFailed);
                    return Err(ManagedError::Admission(error));
                }
            }
        }
        outcome
    }

    // Inspect only known local retirement; never infer remote reachability.
    pub(crate) fn retirement_hint(&self) -> Option<Retirement> {
        self.retired.or_else(|| {
            if self.deadline_passed() {
                Some(Retirement::Expired)
            } else if self.stream.as_ref().is_none_or(SessionStream::is_closed) {
                Some(Retirement::TransportFailed)
            } else {
                None
            }
        })
    }

    pub(crate) fn authority_digest(&self) -> AuthorityRecordDigest {
        self.authority_digest
    }

    pub fn close(&mut self) {
        self.retire(Retirement::Closed);
    }

    pub fn session_id(&mut self, store: &DurableCore) -> Result<[u8; 32], ManagedError> {
        if let Some(reason) = self.ensure_live(store) {
            return Err(ManagedError::Retired(reason));
        }
        Ok(self.session_id)
    }

    fn deadline_passed(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn authority_matches(&self, record: &pairing::AuthorityRecord) -> bool {
        record.local_peer.0 == self.peer_id
            && record.remote_peer.0 == self.target_id
            && record.target.0 == self.peer_id
            && record.generation == pairing::Generation(self.authority_generation)
            && record.local_leaf_pin == self.local_pin
            && record.remote_leaf_pin == self.remote_pin
            && record.digest() == self.authority_digest
    }

    fn ensure_live(&mut self, store: &DurableCore) -> Option<Retirement> {
        if let Some(reason) = self.retired {
            return Some(reason);
        }
        if self.deadline_passed() {
            return Some(self.retire_now(Retirement::Expired));
        }
        if self.stream.is_none() {
            return Some(self.retire_now(Retirement::TransportFailed));
        }

        if let Some(reason) = self.authority_failure(store) {
            return Some(self.retire_now(reason));
        }
        self.check_transport()
    }

    fn authority_failure(&self, store: &DurableCore) -> Option<Retirement> {
        let generation = pairing::Generation(self.authority_generation);
        match store.check_paired_peer(self.target_id, generation, self.remote_pin, self.protocol) {
            Err(_) => return Some(Retirement::StoreUnavailable),
            Ok(Err(_)) => return Some(Retirement::AuthorityChanged),
            Ok(Ok(record)) => {
                if !self.authority_matches(&record) {
                    return Some(Retirement::AuthorityChanged);
                }
            }
        }

        if self.deadline_passed() {
            return Some(Retirement::Expired);
        }

        None
    }

    fn check_transport(&mut self) -> Option<Retirement> {
        let transport_ok = match self.stream.as_mut() {
            Some(stream) => stream.check_live().is_ok() && !stream.is_closed(),
            None => false,
        };
        if !transport_ok {
            let reason = if self.deadline_passed() {
                Retirement::Expired
            } else {
                Retirement::TransportFailed
            };
            return Some(self.retire_now(reason));
        }

        if self.deadline_passed() {
            return Some(self.retire_now(Retirement::Expired));
        }
        None
    }

    fn retire_now(&mut self, reason: Retirement) -> Retirement {
        self.retire(reason);
        reason
    }

    fn retire(&mut self, reason: Retirement) {
        if self.retired.is_some() {
            return;
        }
        self.retired = Some(reason);
        if let Some(mut stream) = self.stream.take() {
            stream.close();
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) mod resource_tests;

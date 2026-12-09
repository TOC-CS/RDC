#[cfg(unix)]
pub mod export;
use crate::deadline_io::DeadlineStream;
#[cfg(unix)]
use crate::durable::wire::exchange::{DurableExchangeError, DurableSessionExchange};
#[cfg(unix)]
use crate::durable::{DurableCore, ResourceCompletion};
use crate::offer_handshake::{exchange as offer_exchange, HandshakeError, OfferExchange, Role};
#[cfg(unix)]
use crate::runtime_admission::{
    Admission, AdmissionError, AuthenticatedTarget, DurableRecoveryEvidence, HostAdmission,
    OriginalOperation, RecoveryQuery, Settlement, WorkBinding, WorkDemand,
};
use crate::session_exchange::{
    ChannelContext, Direction, SessionError, SessionOffer, REQUEST_LEN, RESPONSE_LEN,
};
use crate::Outcome;
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::sync::Arc;
use std::time::Instant;

pub trait DeadlineIo: Read + Write {
    fn check_deadline(&mut self) -> io::Result<()>;

    /// Opt in only when every underlying I/O uses the shorter absolute cap.
    fn supports_operation_deadline(&self) -> bool {
        false
    }
    fn begin_operation(&mut self, _deadline: Instant) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn finish_operation(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl DeadlineIo for DeadlineStream {
    fn check_deadline(&mut self) -> io::Result<()> {
        DeadlineStream::check_deadline(self)
    }
    fn supports_operation_deadline(&self) -> bool {
        true
    }
    fn begin_operation(&mut self, deadline: Instant) -> io::Result<()> {
        DeadlineStream::begin_operation(self, deadline)
    }
    fn finish_operation(&mut self) -> io::Result<()> {
        DeadlineStream::finish_operation(self)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum StreamError {
    Io(io::ErrorKind),
    Handshake(HandshakeError),
    Session(SessionError),
    #[cfg(unix)]
    Durable(DurableExchangeError),
    #[cfg(unix)]
    AuthorityMismatch,
    #[cfg(unix)]
    AdmissionRequired,
    #[cfg(unix)]
    ResourceAdmission(AdmissionError),
    #[cfg(unix)]
    RecoveryAdmissionRequired,
    Closed,
}

#[cfg(unix)]
#[derive(Clone, Copy, Eq, PartialEq)]
enum ServingAuthority {
    Legacy,
    Paired {
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
    },
}

#[cfg(unix)]
struct InboundAdmission {
    host: Arc<HostAdmission>,
    target: AuthenticatedTarget,
    demand: WorkDemand,
    deadline: Instant,
    settle_recovery: bool,
}

#[cfg(unix)]
struct ProcessedResponse {
    bytes: [u8; RESPONSE_LEN],
    recovery: Option<DurableRecoveryEvidence>,
    completion: Option<ResourceCompletion>,
    persistent: bool,
}

pub struct SessionStream<S: DeadlineIo> {
    stream: Option<S>,
    role: Role,
    exchange: OfferExchange,
    #[cfg(unix)]
    serving_authority: Option<ServingAuthority>,
    #[cfg(unix)]
    inbound_admission: Option<InboundAdmission>,
}

impl<S: DeadlineIo> std::fmt::Debug for SessionStream<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionStream")
            .field("stream_open", &self.stream.is_some())
            .field("role", &self.role)
            .finish()
    }
}

impl<S: DeadlineIo> SessionStream<S> {
    pub fn establish(
        mut stream: S,
        role: Role,
        channel: ChannelContext,
        local: &SessionOffer,
    ) -> Result<Self, StreamError> {
        stream.check_deadline().map_err(io_error)?;
        let exchange =
            offer_exchange(&mut stream, role, channel, local).map_err(StreamError::Handshake)?;
        stream.check_deadline().map_err(io_error)?;
        Ok(Self {
            stream: Some(stream),
            role,
            exchange,
            #[cfg(unix)]
            serving_authority: None,
            #[cfg(unix)]
            inbound_admission: None,
        })
    }

    pub fn is_closed(&self) -> bool {
        self.stream.is_none()
    }

    /// Checks the owned stream's immutable deadline, without asserting remote
    /// reachability. A failed check irreversibly retires the transport.
    #[cfg(unix)]
    pub(crate) fn check_live(&mut self) -> Result<(), StreamError> {
        // Retain ownership locally until the check succeeds. If a custom
        // DeadlineIo panics, unwinding drops it and the stream stays retired.
        let mut stream = self.stream.take().ok_or(StreamError::Closed)?;
        stream.check_deadline().map_err(io_error)?;
        self.stream = Some(stream);
        Ok(())
    }

    pub fn close(&mut self) {
        self.stream = None;
    }

    pub fn session_id(&self) -> Result<[u8; 32], StreamError> {
        if self.stream.is_none() {
            return Err(StreamError::Closed);
        }
        Ok(self.exchange.session().id())
    }

    pub fn call(&mut self, inner: &[u8]) -> Result<Outcome, StreamError> {
        if self.stream.is_none() {
            return Err(StreamError::Closed);
        }
        let request = match self
            .exchange
            .session()
            .encode_request(outgoing_direction(self.role), inner)
        {
            Ok(request) => request,
            Err(error) => {
                self.close();
                return Err(StreamError::Session(error));
            }
        };
        let result = self.call_encoded(&request);
        if result.is_err() {
            self.close();
        }
        result
    }

    #[cfg(unix)]
    pub(crate) fn supports_operation_deadline(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(DeadlineIo::supports_operation_deadline)
    }

    /// The bool is stream reusability. Preserve an already correlated timely
    /// observation if cleanup fails, but retire the transport in that case.
    #[cfg(unix)]
    pub(crate) fn call_before(
        &mut self,
        inner: &[u8],
        deadline: Instant,
    ) -> Result<(Outcome, bool), StreamError> {
        let mut stream = self.stream.take().ok_or(StreamError::Closed)?;
        stream.begin_operation(deadline).map_err(io_error)?;
        self.stream = Some(stream);
        let observed = self.call(inner)?;
        let mut stream = self.stream.take().ok_or(StreamError::Closed)?;
        if stream.finish_operation().is_err() {
            return Ok((observed, false));
        }
        self.stream = Some(stream);
        Ok((observed, true))
    }

    fn call_encoded(&mut self, request: &[u8; REQUEST_LEN]) -> Result<Outcome, StreamError> {
        let mut response = [0u8; RESPONSE_LEN];
        {
            let stream = self.stream.as_mut().ok_or(StreamError::Closed)?;
            stream.check_deadline().map_err(io_error)?;
            stream.write_all(request).map_err(io_error)?;
            stream.flush().map_err(io_error)?;
            stream.check_deadline().map_err(io_error)?;
            stream.read_exact(&mut response).map_err(io_error)?;
            stream.check_deadline().map_err(io_error)?;
        }
        let outcome = self
            .exchange
            .session()
            .decode_response(outgoing_direction(self.role), request, &response)
            .map_err(StreamError::Session)?;
        self.stream
            .as_mut()
            .ok_or(StreamError::Closed)?
            .check_deadline()
            .map_err(io_error)?;
        Ok(outcome)
    }

    /// Serves one request through the legacy durable admission path.
    ///
    /// The first serving call freezes this stream's serving authority. Mixing
    /// legacy and paired serving, or changing paired generation/pin, closes the
    /// stream with `AuthorityMismatch` before transport I/O, deadline callbacks,
    /// or durable admission.
    #[cfg(unix)]
    pub fn serve_one(&mut self, store: &mut DurableCore) -> Result<(), StreamError> {
        self.serve_authorized(store, ServingAuthority::Legacy)
    }

    /// Serves one request through paired durable admission.
    ///
    /// The caller must supply an already authenticated transport, the
    /// authenticated remote leaf pin, and the out-of-band channel binding;
    /// these types alone prove none of those properties. `generation` and
    /// `authenticated_remote_pin` must come from that authenticated pairing
    /// state, never from discovery or capability labels.
    ///
    /// The first serving call freezes the supplied paired authority and
    /// matching calls may continue explicit recovery on this stream. Every
    /// request rechecks current Core admission, and paired denial never falls
    /// back to legacy admission. Existing deadline, error-close, and exactly-once
    /// durable-close behavior is unchanged; flushing a response does not prove
    /// remote reception.
    #[cfg(unix)]
    pub fn serve_one_paired(
        &mut self,
        store: &mut DurableCore,
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
    ) -> Result<(), StreamError> {
        self.serve_authorized(
            store,
            ServingAuthority::Paired {
                generation,
                authenticated_remote_pin,
            },
        )
    }

    /// Paired inbound serving with a single shared durable store. No store
    /// guard is held while receiving a frame or transmitting its response.
    /// Contention or poisoning retires the channel without dispatch; never
    /// retry an original automatically. Authentication prerequisites are
    /// identical to serve_one_paired.
    #[cfg(unix)]
    pub fn serve_one_paired_shared(
        &mut self,
        store: &std::sync::Mutex<DurableCore>,
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
    ) -> Result<(), StreamError> {
        use crate::durable::StoreError;
        use std::sync::TryLockError;
        self.serve_authorized_using(
            ServingAuthority::Paired {
                generation,
                authenticated_remote_pin,
            },
            |session, authority, request| {
                let mut guard = store.try_lock().map_err(|error| {
                    StreamError::Durable(DurableExchangeError::Store(match error {
                        TryLockError::WouldBlock => StoreError::Busy,
                        TryLockError::Poisoned(_) => StoreError::Poisoned,
                    }))
                })?;
                session.process_request(&mut guard, authority, request)
            },
            |proof| {
                let mut guard = store.try_lock().map_err(|error| {
                    StreamError::Durable(DurableExchangeError::Store(match error {
                        TryLockError::WouldBlock => StoreError::Busy,
                        TryLockError::Poisoned(_) => StoreError::Poisoned,
                    }))
                })?;
                guard
                    .finish_resource_completion(proof)
                    .map_err(|error| StreamError::Durable(DurableExchangeError::Store(error)))
            },
        )
    }

    /// One-time enrollment by the trusted runtime before paired serving.
    /// Demand is a conservative classified bound for every accepted request
    /// on this stream; the owner supplies the actual physical and route identity.
    /// Legacy fixture serving is not a qualified runtime path.
    #[cfg(unix)]
    pub fn bind_inbound_admission(
        &mut self,
        host: Arc<HostAdmission>,
        physical_device: [u8; 32],
        route_id: [u8; 32],
        route_generation: u64,
        demand: WorkDemand,
        deadline: Instant,
    ) -> Result<(), StreamError> {
        if self.stream.is_none()
            || self.serving_authority.is_some()
            || self.inbound_admission.is_some()
        {
            return Err(StreamError::ResourceAdmission(
                AdmissionError::InvalidTransition,
            ));
        }
        if deadline <= Instant::now() {
            return Err(StreamError::ResourceAdmission(
                AdmissionError::DeadlineExceeded,
            ));
        }
        let channel = self.exchange.channel();
        let local_target = match self.role {
            Role::Initiator => channel.initiator_target,
            Role::Responder => channel.responder_target,
        };
        let target = AuthenticatedTarget::from_authenticated_parts(
            physical_device,
            local_target,
            self.exchange.session().id(),
            route_id,
            route_generation,
        )
        .map_err(StreamError::ResourceAdmission)?;
        self.inbound_admission = Some(InboundAdmission {
            host,
            target,
            demand,
            deadline,
            settle_recovery: false,
        });
        Ok(())
    }

    /// Explicit trusted-owner enrollment for proof-backed settlement.
    /// Read-only recovery remains available without releasing reservations.
    #[cfg(unix)]
    pub fn enable_authoritative_recovery_settlement(&mut self) -> Result<(), StreamError> {
        if self.serving_authority.is_some() || self.stream.is_none() {
            return Err(StreamError::ResourceAdmission(
                AdmissionError::InvalidTransition,
            ));
        }
        let scope = self
            .inbound_admission
            .as_mut()
            .ok_or(StreamError::AdmissionRequired)?;
        scope.settle_recovery = true;
        Ok(())
    }

    #[cfg(unix)]
    fn freeze_serving_authority(
        &mut self,
        requested: ServingAuthority,
    ) -> Result<ServingAuthority, StreamError> {
        if self.stream.is_none() {
            return Err(StreamError::Closed);
        }
        match self.serving_authority {
            None => {
                self.serving_authority = Some(requested);
                Ok(requested)
            }
            Some(current) if current == requested => Ok(current),
            Some(_) => {
                self.close();
                Err(StreamError::AuthorityMismatch)
            }
        }
    }

    #[cfg(unix)]
    fn serve_authorized(
        &mut self,
        store: &mut DurableCore,
        requested: ServingAuthority,
    ) -> Result<(), StreamError> {
        let store = std::cell::RefCell::new(store);
        self.serve_authorized_using(
            requested,
            |session, authority, request| {
                session.process_request(&mut store.borrow_mut(), authority, request)
            },
            |proof| {
                store
                    .borrow_mut()
                    .finish_resource_completion(proof)
                    .map_err(|error| StreamError::Durable(DurableExchangeError::Store(error)))
            },
        )
    }

    #[cfg(unix)]
    fn serve_authorized_using<F, C>(
        &mut self,
        requested: ServingAuthority,
        process: F,
        cleanup: C,
    ) -> Result<(), StreamError>
    where
        F: FnOnce(
            &mut Self,
            ServingAuthority,
            &[u8; REQUEST_LEN],
        ) -> Result<ProcessedResponse, StreamError>,
        C: FnOnce(ResourceCompletion) -> Result<(), StreamError>,
    {
        let authority = self.freeze_serving_authority(requested)?;
        let result = (|| {
            let paired = matches!(authority, ServingAuthority::Paired { .. });
            if paired && self.inbound_admission.is_none() {
                return Err(StreamError::AdmissionRequired);
            }
            if !paired && self.inbound_admission.is_some() {
                return Err(StreamError::AuthorityMismatch);
            }
            // Reject an expired enrolled operation before consuming any
            // request bytes. This does not renew the underlying session cap.
            if self
                .inbound_admission
                .as_ref()
                .is_some_and(|scope| Instant::now() >= scope.deadline)
            {
                return Err(StreamError::ResourceAdmission(
                    AdmissionError::DeadlineExceeded,
                ));
            }
            let request = self.receive_request()?;
            let reservation = if let Some(scope) = &self.inbound_admission {
                // receive_request validates the exact session frame. Decode the
                // typed inner operation again at this admission boundary.
                let inner = self
                    .exchange
                    .session()
                    .decode_request(incoming_direction(self.role), &request)
                    .map_err(StreamError::Session)?;
                let channel = self.exchange.channel();
                let (peer, target) = match self.role {
                    Role::Initiator => (channel.responder, channel.initiator_target),
                    Role::Responder => (channel.initiator, channel.responder_target),
                };
                let op = match crate::wire::decode(&inner, peer, target)
                    .map_err(|e| StreamError::Session(SessionError::Wire(e)))?
                {
                    crate::wire::Decoded::Execute(op) => op,
                    crate::wire::Decoded::Recover(id) => {
                        // The original ID stays in the durable peer namespace.
                        // The separate bounded local query slot never admits
                        // another execute or settles an uncertain original.
                        let query =
                            RecoveryQuery::new(scope.target.clone(), peer, id, scope.deadline)
                                .map_err(StreamError::ResourceAdmission)?;
                        let host = Arc::clone(&scope.host);
                        let settle = scope.settle_recovery;
                        // process uses the existing paired authority, decoded
                        // Recover branch, and closes the durable session before
                        // response I/O. Keep the slot through response delivery.
                        return host
                            .run_recovery_query(&query, || {
                                let response = process(self, authority, &request)?;
                                self.send_response(&response.bytes)?;
                                if settle {
                                    if let Some(evidence) = response.recovery {
                                        if response.persistent {
                                            let Some(proof) = response.completion else {
                                                return Ok(());
                                            };
                                            if !host
                                                .recovery_matches_intent(
                                                    &query,
                                                    &evidence,
                                                    proof.intent(),
                                                    Instant::now(),
                                                )
                                                .map_err(StreamError::ResourceAdmission)?
                                            {
                                                return Ok(());
                                            }
                                            cleanup(proof)?;
                                        }
                                        host.settle_durable_recovery(
                                            &query,
                                            &evidence,
                                            Instant::now(),
                                        )
                                        .map_err(StreamError::ResourceAdmission)?;
                                    }
                                }
                                Ok(())
                            })
                            .map_err(|error| match error {
                                AdmissionError::InvalidTransition => {
                                    StreamError::RecoveryAdmissionRequired
                                }
                                other => StreamError::ResourceAdmission(other),
                            })?;
                    }
                };
                let original = OriginalOperation::from_authenticated_parts(
                    op.id,
                    Sha256::digest(inner).into(),
                )
                .map_err(StreamError::ResourceAdmission)?;
                let binding = WorkBinding::new(scope.target.clone(), original, scope.deadline);
                let mut grant = match scope
                    .host
                    .try_admit(binding.clone(), scope.demand, Instant::now())
                    .map_err(StreamError::ResourceAdmission)?
                {
                    Admission::Admitted(g) => g,
                    Admission::Duplicate(_) => {
                        return Err(StreamError::ResourceAdmission(AdmissionError::Conflict))
                    }
                };
                if let Err(error) = scope.host.begin_bound_effect(
                    &mut grant,
                    &binding,
                    scope.demand,
                    Instant::now(),
                ) {
                    grant
                        .settle(Settlement::NotStarted, Instant::now())
                        .map_err(StreamError::ResourceAdmission)?;
                    return Err(StreamError::ResourceAdmission(error));
                }
                Some(grant)
            } else {
                None
            };
            let response = match process(self, authority, &request) {
                Ok(response) => response,
                Err(
                    error @ StreamError::Durable(DurableExchangeError::Admission(Outcome::Denied)),
                ) => {
                    // DurableExchangeError::Admission is produced only while opening
                    // the durable session, before handle/dispatch. This denial is
                    // authoritative proof of no effect; ambiguous errors still
                    // retain the armed grant on drop.
                    if let Some(grant) = reservation {
                        grant
                            .settle(Settlement::NoEffect, Instant::now())
                            .map_err(StreamError::ResourceAdmission)?;
                    }
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            self.send_response(&response.bytes)?;
            if let Some(grant) = reservation {
                let outcome = self
                    .exchange
                    .session()
                    .decode_response(incoming_direction(self.role), &request, &response.bytes)
                    .map_err(StreamError::Session)?;
                let persistent_finished = if let Some(proof) = response.completion {
                    cleanup(proof)?;
                    true
                } else {
                    !response.persistent
                };
                if !persistent_finished || matches!(outcome, Outcome::Uncertain | Outcome::Unknown)
                {
                    // Dropping an armed grant retains uncertain ownership.
                    // No recovery receipt is issued by this staged ingress API.
                    drop(grant);
                } else {
                    grant
                        .settle(Settlement::Completed, Instant::now())
                        .map_err(StreamError::ResourceAdmission)?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.close();
        }
        result
    }

    #[cfg(unix)]
    fn receive_request(&mut self) -> Result<[u8; REQUEST_LEN], StreamError> {
        let mut request = [0u8; REQUEST_LEN];
        {
            let stream = self.stream.as_mut().ok_or(StreamError::Closed)?;
            stream.check_deadline().map_err(io_error)?;
            stream.read_exact(&mut request).map_err(io_error)?;
            stream.check_deadline().map_err(io_error)?;
        }
        self.exchange
            .session()
            .decode_request(incoming_direction(self.role), &request)
            .map_err(StreamError::Session)?;
        self.stream
            .as_mut()
            .ok_or(StreamError::Closed)?
            .check_deadline()
            .map_err(io_error)?;
        Ok(request)
    }

    #[cfg(unix)]
    fn process_request(
        &mut self,
        store: &mut DurableCore,
        authority: ServingAuthority,
        request: &[u8; REQUEST_LEN],
    ) -> Result<ProcessedResponse, StreamError> {
        let mut durable = match authority {
            ServingAuthority::Legacy => DurableSessionExchange::open(
                store,
                self.exchange.channel(),
                self.exchange.initiator_offer(),
                self.exchange.responder_offer(),
                incoming_direction(self.role),
            ),
            ServingAuthority::Paired {
                generation,
                authenticated_remote_pin,
            } => DurableSessionExchange::open_paired(
                store,
                self.exchange.channel(),
                self.exchange.initiator_offer(),
                self.exchange.responder_offer(),
                incoming_direction(self.role),
                generation,
                authenticated_remote_pin,
            ),
        }
        .map_err(StreamError::Durable)?;
        let mut primary_error = None;
        let mut response = None;
        match self.stream.as_mut() {
            Some(stream) => {
                if let Err(error) = stream.check_deadline() {
                    primary_error = Some(io_error(error));
                }
            }
            None => primary_error = Some(StreamError::Closed),
        }
        if primary_error.is_none() {
            let processed = (|| {
                let mut intent = None;
                let mut execute_owner = None;
                if let Some(scope) = &self.inbound_admission {
                    let owner = durable.durable_owner(store).map_err(StreamError::Durable)?;
                    let store_scope = store
                        .resource_intent_inventory()
                        .map_err(|error| StreamError::Durable(DurableExchangeError::Store(error)))?
                        .map(|(scope, _)| scope);
                    scope
                        .host
                        .verify_restored_store(store_scope, owner)
                        .map_err(StreamError::ResourceAdmission)?;
                    let inner = self
                        .exchange
                        .session()
                        .decode_request(incoming_direction(self.role), request)
                        .map_err(StreamError::Session)?;
                    let channel = self.exchange.channel();
                    let (peer, target) = match self.role {
                        Role::Initiator => (channel.responder, channel.initiator_target),
                        Role::Responder => (channel.initiator, channel.responder_target),
                    };
                    if let crate::wire::Decoded::Execute(op) =
                        crate::wire::decode(&inner, peer, target)
                            .map_err(|error| StreamError::Session(SessionError::Wire(error)))?
                    {
                        let original = OriginalOperation::from_authenticated_parts(
                            op.id,
                            Sha256::digest(inner).into(),
                        )
                        .map_err(StreamError::ResourceAdmission)?;
                        let binding =
                            WorkBinding::new(scope.target.clone(), original, scope.deadline);
                        let owner = durable.durable_owner(store).map_err(StreamError::Durable)?;
                        scope
                            .host
                            .bind_durable_owner(&binding, owner)
                            .map_err(StreamError::ResourceAdmission)?;
                        if let Some((store_scope, _)) =
                            store.resource_intent_inventory().map_err(|error| {
                                StreamError::Durable(DurableExchangeError::Store(error))
                            })?
                        {
                            execute_owner = Some(owner);
                            intent = Some(binding.durable_intent(owner, store_scope, scope.demand));
                        }
                    }
                }
                let bytes = durable
                    .handle_with_resource_intent(store, request, intent.clone())
                    .map_err(StreamError::Durable)?;
                let recovery = if self
                    .inbound_admission
                    .as_ref()
                    .is_some_and(|scope| scope.settle_recovery)
                    && matches!(
                        self.exchange
                            .session()
                            .decode_response(incoming_direction(self.role), request, &bytes)
                            .map_err(StreamError::Session)?,
                        Outcome::Value(_)
                    ) {
                    durable
                        .recovery_evidence(store, request)
                        .map_err(StreamError::Durable)?
                } else {
                    None
                };
                let persistent = store
                    .resource_intent_inventory()
                    .map_err(|error| StreamError::Durable(DurableExchangeError::Store(error)))?
                    .is_some();
                let outcome = self
                    .exchange
                    .session()
                    .decode_response(incoming_direction(self.role), request, &bytes)
                    .map_err(StreamError::Session)?;
                let completion = if let Outcome::Value(value) = outcome {
                    let key = match (execute_owner, intent.as_ref(), recovery.as_ref()) {
                        (Some(owner), Some(intent), _) => {
                            Some((owner, intent.original_id, intent.payload_digest))
                        }
                        (_, _, Some(evidence)) => Some((
                            evidence.owner,
                            evidence.original_id,
                            evidence.payload_digest,
                        )),
                        _ => None,
                    };
                    match key {
                        Some((owner, id, digest)) => store
                            .resource_completion(owner, id, digest, value)
                            .map_err(|error| {
                                StreamError::Durable(DurableExchangeError::Store(error))
                            })?,
                        None => None,
                    }
                } else {
                    None
                };
                Ok(ProcessedResponse {
                    bytes,
                    recovery,
                    completion,
                    persistent,
                })
            })();
            match processed {
                Ok(value) => response = Some(value),
                Err(error) => primary_error = Some(error),
            }
        }
        let close_result = durable.close(store);
        if let Some(error) = primary_error {
            return Err(error);
        }
        match close_result {
            Ok(true) => {}
            Ok(false) => {
                return Err(StreamError::Durable(DurableExchangeError::Closed));
            }
            Err(error) => return Err(StreamError::Durable(error)),
        }
        response.ok_or(StreamError::Closed)
    }

    #[cfg(unix)]
    fn send_response(&mut self, response: &[u8; RESPONSE_LEN]) -> Result<(), StreamError> {
        let stream = self.stream.as_mut().ok_or(StreamError::Closed)?;
        stream.check_deadline().map_err(io_error)?;
        stream.write_all(response).map_err(io_error)?;
        stream.flush().map_err(io_error)?;
        stream.check_deadline().map_err(io_error)?;
        Ok(())
    }
}

fn io_error(error: io::Error) -> StreamError {
    StreamError::Io(error.kind())
}

fn outgoing_direction(role: Role) -> Direction {
    match role {
        Role::Initiator => Direction::InitiatorToResponder,
        Role::Responder => Direction::ResponderToInitiator,
    }
}

#[cfg(unix)]
fn incoming_direction(role: Role) -> Direction {
    match role {
        Role::Initiator => Direction::ResponderToInitiator,
        Role::Responder => Direction::InitiatorToResponder,
    }
}

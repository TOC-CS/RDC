//! One consumed outbound NativePeer attempt and its correlated fixture read.
//!
//! Discovery supplies a route, while a trusted adapter authenticates the exact
//! connected stream, endpoint/interface, peer pins and fresh channel binding.
//! Neither a constructor nor the returned local evidence performs cryptography
//! or attests the remote authority generation. Local pairing admission grants
//! no outgoing operation: Ready requires a correlated remote Value response.
//! The adapter must enforce the supplied deadline on connection and stream I/O.
//! Checks here reject late completion; they cannot forcibly cancel a callback.

#![forbid(unsafe_code)]

use crate::device_profile::ConnectionMode;
use crate::durable::{DurableCore, StoreError};
use crate::offer_handshake::{HandshakeError, Role};
use crate::pairing::{self, AuthorityRecord, AuthorityRecordDigest, Generation, LeafPin, TargetId};
use crate::route_capture::{self, AttemptContext, AttemptToken, BoundRecord, ConnectionCapture};
use crate::session_exchange::{ChannelContext, SessionOffer};
use crate::session_stream::{DeadlineIo, SessionStream, StreamError};
use crate::wire::{self, Kind};
use crate::{OperationId, Outcome, PeerId};
use rdc_fc1_discovery::capture::{
    CaptureError, CaptureReport, EndpointObservation, ObservedOutcome, SecurityFlags,
};
use rdc_fc1_discovery::{
    AttemptStage, CandidateSource, ConnectPermit, DnsSdMdnsProvider, InterfaceScope, RouteError,
    RouteHandle,
};
use sha2::{Digest, Sha256};
use std::io;
use std::net::IpAddr;
use std::time::Instant;

/// Caller-approved inputs for one original. Callers must supply fresh originals
/// across reconnects and process restarts; this module has no persistent allocator.
#[derive(Clone, Debug)]
pub struct AttemptSpec {
    pub original_id: u128,
    pub route: RouteHandle,
    pub local_peer: PeerId,
    pub remote_peer: PeerId,
    pub local_generation: Generation,
    pub local_pin: LeafPin,
    pub remote_pin: LeafPin,
    pub local_offer: SessionOffer,
    pub deadline: Instant,
}

/// Claims copied from a trusted authentication adapter for this particular stream.
/// The adapter must authenticate the issued endpoint and interface, both peer
/// identities and pins, and a fresh channel binding. A raw socket or this typed
/// wrapper alone establishes none of those properties.
pub struct AuthenticatedStream<S> {
    stream: S,
    token: AttemptToken,
    permit: ConnectPermit,
    channel: ChannelContext,
    local_pin: LeafPin,
    remote_pin: LeafPin,
}

impl<S> AuthenticatedStream<S> {
    pub fn from_trusted_adapter(
        stream: S,
        token: &AttemptToken,
        permit: &ConnectPermit,
        channel: ChannelContext,
        local_pin: LeafPin,
        remote_pin: LeafPin,
    ) -> Self {
        Self {
            stream,
            token: token.clone(),
            permit: permit.clone(),
            channel,
            local_pin,
            remote_pin,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectorError {
    Io(io::ErrorKind),
    Authentication,
    Cancelled,
    Uncertain,
}

#[derive(Debug)]
pub enum AttemptError {
    InvalidInput,
    AlreadyRun,
    ClockRegression,
    Deadline,
    Capture(Box<route_capture::Error>),
    Store(StoreError),
    Admission(Outcome),
    AuthenticationMismatch,
    Connector(ConnectorError),
    Stream(Box<StreamError>),
    ProbeOutcome(Outcome),
}

/// Stable categories used by the versioned evidence encoding. The exact typed
/// cause remains available from AttemptFailure and is never replaced by text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureCategory {
    InvalidInput,
    AlreadyRun,
    ClockRegression,
    TimedOut,
    Route,
    Capture,
    Store,
    Admission,
    Authentication,
    Connector,
    Cancelled,
    Uncertain,
    Stream,
    ProbeOutcome,
}

/// A failure keeps the original cause and any separate failure encountered
/// while ending a stage or publishing the capture observation. Evidence remains
/// pending when a truthful terminal timestamp or capture finish is unavailable.
#[derive(Debug)]
pub struct AttemptFailure {
    cause: AttemptError,
    evidence: Box<AttemptEvidence>,
    finalization_error: Option<Box<AttemptError>>,
}

impl AttemptFailure {
    pub fn cause(&self) -> &AttemptError {
        &self.cause
    }

    pub fn evidence(&self) -> &AttemptEvidence {
        &self.evidence
    }

    pub fn finalization_error(&self) -> Option<&AttemptError> {
        self.finalization_error.as_deref()
    }
}

/// Immutable local observation, with no remote generation attestation. An absent
/// observation means capture remains pending or was never begun. The authority
/// digest identifies only the checked local record. Readiness is a point-in-time
/// read result and does not grant later operations on the returned stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptEvidence {
    run_id: u128,
    original_id: u128,
    context: AttemptContext,
    route_generation: u64,
    address: IpAddr,
    port: u16,
    source: CandidateSource,
    interface: Option<InterfaceScope>,
    local_generation: Generation,
    authority_digest: Option<AuthorityRecordDigest>,
    session_id: Option<[u8; 32]>,
    probe_id: Option<OperationId>,
    request_sha256: Option<[u8; 32]>,
    decoded_outcome: Option<Outcome>,
    stage: Option<AttemptStage>,
    elapsed_us: Option<u64>,
    observation: Option<ObservedOutcome>,
    failure_category: Option<FailureCategory>,
}

impl AttemptEvidence {
    fn pending(run_id: u128, spec: &AttemptSpec) -> Self {
        Self {
            run_id,
            original_id: spec.original_id,
            context: AttemptContext {
                peer_id: spec.local_peer,
                target_id: spec.remote_peer,
                authority_generation: spec.local_generation.0,
            },
            route_generation: spec.route.generation(),
            address: spec.route.address(),
            port: spec.route.port(),
            source: spec.route.source(),
            interface: spec.route.interface().cloned(),
            local_generation: spec.local_generation,
            authority_digest: None,
            session_id: None,
            probe_id: None,
            request_sha256: None,
            decoded_outcome: None,
            stage: None,
            elapsed_us: None,
            observation: None,
            failure_category: None,
        }
    }

    pub fn run_id(&self) -> u128 {
        self.run_id
    }
    pub fn original_id(&self) -> u128 {
        self.original_id
    }
    pub fn context(&self) -> AttemptContext {
        self.context
    }
    pub fn route_generation(&self) -> u64 {
        self.route_generation
    }
    pub fn address(&self) -> IpAddr {
        self.address
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn source(&self) -> CandidateSource {
        self.source
    }
    pub fn interface(&self) -> Option<&InterfaceScope> {
        self.interface.as_ref()
    }
    pub fn local_generation(&self) -> Generation {
        self.local_generation
    }
    pub fn authority_digest(&self) -> Option<AuthorityRecordDigest> {
        self.authority_digest
    }
    pub fn session_id(&self) -> Option<[u8; 32]> {
        self.session_id
    }
    pub fn probe_id(&self) -> Option<OperationId> {
        self.probe_id
    }
    /// SHA-256 of the exact 128-byte inner Read request, before session framing.
    pub fn request_sha256(&self) -> Option<[u8; 32]> {
        self.request_sha256
    }
    pub fn decoded_outcome(&self) -> Option<Outcome> {
        self.decoded_outcome
    }
    pub fn stage(&self) -> Option<AttemptStage> {
        self.stage
    }
    pub fn elapsed_us(&self) -> Option<u64> {
        self.elapsed_us
    }
    pub fn observation(&self) -> Option<ObservedOutcome> {
        self.observation
    }
    pub fn failure_category(&self) -> Option<FailureCategory> {
        self.failure_category
    }
    pub fn independently_verified(&self) -> bool {
        false
    }

    /// Versioned deterministic bytes. Integers and lengths are big endian;
    /// options have explicit tags. No Instant, pointer, Debug output, channel
    /// secret, or raw authentication material is serialized.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut bytes = b"RDC-OUTBOUND-ATTEMPT\0".to_vec();
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&self.run_id.to_be_bytes());
        bytes.extend_from_slice(&self.original_id.to_be_bytes());
        bytes.extend_from_slice(&self.context.peer_id);
        bytes.extend_from_slice(&self.context.target_id);
        bytes.extend_from_slice(&self.context.authority_generation.to_be_bytes());
        bytes.extend_from_slice(&self.route_generation.to_be_bytes());
        match self.address {
            IpAddr::V4(address) => {
                bytes.push(4);
                bytes.extend_from_slice(&address.octets());
            }
            IpAddr::V6(address) => {
                bytes.push(6);
                bytes.extend_from_slice(&address.octets());
            }
        }
        bytes.extend_from_slice(&self.port.to_be_bytes());
        bytes.push(match self.source {
            CandidateSource::ConfiguredPeerHint => 1,
            CandidateSource::DnsSdMdnsHint => 2,
        });
        match &self.interface {
            None => bytes.push(0),
            Some(scope) => {
                bytes.push(1);
                match scope.name() {
                    None => bytes.push(0),
                    Some(name) => {
                        bytes.push(1);
                        bytes.extend_from_slice(&(name.len() as u64).to_be_bytes());
                        bytes.extend_from_slice(name.as_bytes());
                    }
                }
                match scope.index() {
                    None => bytes.push(0),
                    Some(index) => {
                        bytes.push(1);
                        bytes.extend_from_slice(&index.to_be_bytes());
                    }
                }
            }
        }
        bytes.extend_from_slice(&self.local_generation.0.to_be_bytes());
        append_optional_bytes(
            &mut bytes,
            self.authority_digest.as_ref().map(|digest| &digest.0[..]),
        );
        append_optional_bytes(&mut bytes, self.session_id.as_ref().map(|id| &id[..]));
        append_optional_bytes(&mut bytes, self.probe_id.as_ref().map(|id| &id[..]));
        append_optional_bytes(
            &mut bytes,
            self.request_sha256.as_ref().map(|hash| &hash[..]),
        );
        match self.decoded_outcome {
            None => bytes.push(0),
            Some(outcome) => {
                bytes.push(1);
                bytes.push(match outcome {
                    Outcome::Value(_) => 1,
                    Outcome::Denied => 2,
                    Outcome::Conflict => 3,
                    Outcome::Uncertain => 4,
                    Outcome::Unknown => 5,
                    Outcome::Full => 6,
                    Outcome::Unsupported => 7,
                    Outcome::Closed => 8,
                });
                if let Outcome::Value(value) = outcome {
                    bytes.extend_from_slice(&value.to_be_bytes());
                }
            }
        }
        bytes.push(match self.stage {
            None => 0,
            Some(AttemptStage::Discovery) => 1,
            Some(AttemptStage::RouteValidation) => 2,
            Some(AttemptStage::Connect) => 3,
            Some(AttemptStage::Transport) => 4,
            Some(AttemptStage::Application) => 5,
        });
        match self.elapsed_us {
            None => bytes.push(0),
            Some(elapsed) => {
                bytes.push(1);
                bytes.extend_from_slice(&elapsed.to_be_bytes());
            }
        }
        bytes.push(match self.observation {
            None => 0,
            Some(ObservedOutcome::CandidateVisible) => 1,
            Some(ObservedOutcome::ReadyReported) => 2,
            Some(ObservedOutcome::ActionableFailure) => 3,
            Some(ObservedOutcome::TransportOnly) => 4,
            Some(ObservedOutcome::Failed) => 5,
            Some(ObservedOutcome::TimedOut) => 6,
            Some(ObservedOutcome::Cancelled) => 7,
            Some(ObservedOutcome::Interrupted) => 8,
            Some(ObservedOutcome::Uncertain) => 9,
        });
        bytes.push(match self.failure_category {
            None => 0,
            Some(FailureCategory::InvalidInput) => 1,
            Some(FailureCategory::AlreadyRun) => 2,
            Some(FailureCategory::ClockRegression) => 3,
            Some(FailureCategory::TimedOut) => 4,
            Some(FailureCategory::Route) => 5,
            Some(FailureCategory::Capture) => 6,
            Some(FailureCategory::Store) => 7,
            Some(FailureCategory::Admission) => 8,
            Some(FailureCategory::Authentication) => 9,
            Some(FailureCategory::Connector) => 10,
            Some(FailureCategory::Cancelled) => 11,
            Some(FailureCategory::Uncertain) => 12,
            Some(FailureCategory::Stream) => 13,
            Some(FailureCategory::ProbeOutcome) => 14,
        });
        bytes.push(0); // Independent verification is always false.
        bytes
    }

    pub fn sha256_hex(&self) -> String {
        crate::benchmark_evidence::sha256_hex(&self.canonical_bytes())
    }
}

fn append_optional_bytes(output: &mut Vec<u8>, value: Option<&[u8]>) {
    match value {
        None => output.push(0),
        Some(bytes) => {
            output.push(1);
            output.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
            output.extend_from_slice(bytes);
        }
    }
}

/// Owns a negotiated stream and its completed local observation. Later calls on
/// the extracted SessionStream still depend on the remote serving admission.
pub struct ReadyConnection<S: DeadlineIo> {
    stream: SessionStream<S>,
    evidence: AttemptEvidence,
}

impl<S: DeadlineIo> std::fmt::Debug for ReadyConnection<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReadyConnection")
            .field("stream", &self.stream)
            .field("evidence", &self.evidence)
            .finish()
    }
}

impl<S: DeadlineIo> ReadyConnection<S> {
    pub fn evidence(&self) -> &AttemptEvidence {
        &self.evidence
    }
    pub fn session_id(&self) -> Result<[u8; 32], StreamError> {
        self.stream.session_id()
    }
    pub fn close(&mut self) {
        self.stream.close();
    }
    pub fn is_closed(&self) -> bool {
        self.stream.is_closed()
    }
    pub fn into_stream(self) -> SessionStream<S> {
        self.stream
    }
}

pub struct OutboundAttempt<P: DnsSdMdnsProvider> {
    capture: ConnectionCapture<P>,
    spec: AttemptSpec,
    used: bool,
    token: Option<AttemptToken>,
    authority: Option<AuthorityRecord>,
    evidence: Option<AttemptEvidence>,
    started_at: Option<Instant>,
    last_at: Option<Instant>,
    open_stage: Option<AttemptStage>,
    capture_fault: bool,
    finalization_attempted: bool,
}

impl<P: DnsSdMdnsProvider> OutboundAttempt<P> {
    /// Takes exclusive ownership without callbacks, discovery, store or stream I/O.
    pub fn new(capture: ConnectionCapture<P>, spec: AttemptSpec) -> Self {
        Self {
            capture,
            spec,
            used: false,
            token: None,
            authority: None,
            evidence: None,
            started_at: None,
            last_at: None,
            open_stage: None,
            capture_fault: false,
            finalization_attempted: false,
        }
    }

    pub fn run<S, F>(
        &mut self,
        store: &DurableCore,
        connector: F,
    ) -> Result<ReadyConnection<S>, AttemptFailure>
    where
        S: DeadlineIo,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        self.run_with_clock(store, connector, Instant::now)
    }

    pub fn run_with_clock<S, F, C>(
        &mut self,
        store: &DurableCore,
        connector: F,
        mut clock: C,
    ) -> Result<ReadyConnection<S>, AttemptFailure>
    where
        S: DeadlineIo,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
        C: FnMut() -> Instant,
    {
        if self.used {
            return Err(AttemptFailure {
                cause: AttemptError::AlreadyRun,
                evidence: Box::new(self.evidence_snapshot()),
                finalization_error: None,
            });
        }
        // Consume before even the clock callback. Panic leaves the current
        // pending evidence and the capture's own dispatch guard intact.
        self.used = true;
        self.evidence = Some(AttemptEvidence::pending(
            self.capture.cohort().run_id,
            &self.spec,
        ));
        match self.execute(store, connector, &mut clock) {
            Ok(ready) => Ok(ready),
            Err(cause) => Err(self.finish_failure(cause, &mut clock)),
        }
    }

    /// Returns the retained observation for this consumed original. An unresolved
    /// panic, clock, or capture failure has observation()==None, never Ready.
    pub fn terminal_evidence(&self) -> Option<&AttemptEvidence> {
        self.evidence.as_ref()
    }

    /// Borrows the same owning capture for immutable cohort evidence export.
    /// Its records, clock, opaque owner and dispatch state remain unchanged.
    pub fn capture(&self) -> &ConnectionCapture<P> {
        &self.capture
    }

    /// Consumes this controller and moves its exact capture to the caller.
    /// The owner, routes, clocks, pending/terminal records and dispatch flags
    /// are preserved. Retain any desired attempt evidence before this move,
    /// and supply a fresh planned original for the next controller.
    pub fn into_capture(self) -> ConnectionCapture<P> {
        self.capture
    }

    pub fn raw_records(&self) -> Vec<BoundRecord> {
        self.capture.raw_records()
    }
    pub fn report(&self) -> Result<CaptureReport, route_capture::Error> {
        self.capture.report()
    }

    fn execute<S, F, C>(
        &mut self,
        store: &DurableCore,
        connector: F,
        clock: &mut C,
    ) -> Result<ReadyConnection<S>, AttemptError>
    where
        S: DeadlineIo,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
        C: FnMut() -> Instant,
    {
        self.validate_spec()?;
        let authority = self.check_authority(store)?;
        self.evidence_mut().authority_digest = Some(authority.digest());
        self.authority = Some(authority);
        let at = self.tick(clock)?;
        self.check_deadline(at)?;
        self.evidence_mut().stage = Some(AttemptStage::RouteValidation);
        let context = self.context();
        let route = self.spec.route.clone();
        let token = self
            .capture
            .begin(self.spec.original_id, context, route, at)
            .map_err(capture_error)?;
        self.started_at = Some(at);
        self.token = Some(token.clone());
        self.start_stage(AttemptStage::RouteValidation, at)?;
        self.capture
            .revalidate_route(&token, at)
            .map_err(capture_error)?;
        let at = self.tick(clock)?;
        self.check_deadline(at)?;
        self.end_stage(at)?;
        self.start_stage(AttemptStage::Connect, at)?;

        let spec = &self.spec;
        let (issued, connected) = self
            .capture
            .with_route(&token, at, |permit, _| {
                let deadline = spec.deadline.min(permit.valid_until());
                (permit.clone(), connector(permit, &token, spec, deadline))
            })
            .map_err(capture_error)?;
        let authenticated = connected.map_err(AttemptError::Connector)?;
        let at = self.tick(clock)?;
        self.check_deadline(at)?;
        self.check_authenticated(&authenticated, &token, &issued, at)?;
        let at = self.check_current(store, &token, clock)?;
        self.end_stage(at)?;
        self.start_stage(AttemptStage::Transport, at)?;

        let mut stream = SessionStream::establish(
            authenticated.stream,
            Role::Initiator,
            authenticated.channel,
            &self.spec.local_offer,
        )
        .map_err(stream_error)?;
        self.evidence_mut().session_id = Some(stream.session_id().map_err(stream_error)?);
        let at = self.check_current(store, &token, clock)?;
        self.end_stage(at)?;
        self.start_stage(AttemptStage::Application, at)?;

        // Freshness is checked after handshake and immediately before the only
        // command. No grant, Write, Recover, retry or alternate admission exists.
        self.check_current(store, &token, clock)?;
        let probe_id = self.spec.original_id.to_be_bytes();
        let request = wire::encode(
            self.spec.local_peer,
            self.spec.remote_peer,
            probe_id,
            Kind::Read,
        );
        self.evidence_mut().probe_id = Some(probe_id);
        self.evidence_mut().request_sha256 = Some(Sha256::digest(request).into());
        let outcome = stream.call(&request).map_err(stream_error)?;
        self.evidence_mut().decoded_outcome = Some(outcome);
        if !matches!(outcome, Outcome::Value(_)) {
            return Err(AttemptError::ProbeOutcome(outcome));
        }

        let at = self.check_current(store, &token, clock)?;
        self.end_stage(at)?;
        let mut evidence = self.evidence_snapshot();
        evidence.elapsed_us = Some(self.elapsed(at)?);
        evidence.observation = Some(ObservedOutcome::ReadyReported);
        evidence.failure_category = None;
        self.finalization_attempted = true;
        self.capture
            .finish(
                &token,
                at,
                endpoint_observation(&evidence, ObservedOutcome::ReadyReported),
            )
            .map_err(capture_error)?;
        // Proposed Ready evidence is published only after exact capture finish.
        self.evidence = Some(evidence.clone());
        Ok(ReadyConnection { stream, evidence })
    }

    fn validate_spec(&self) -> Result<(), AttemptError> {
        let spec = &self.spec;
        if spec.original_id == 0
            || spec.local_generation.0 == 0
            || spec.local_peer == [0; 32]
            || spec.remote_peer == [0; 32]
            || spec.local_peer == spec.remote_peer
            || spec.local_pin.0 == [0; 32]
            || spec.remote_pin.0 == [0; 32]
            || spec.local_offer.nonce == [0; 32]
            || spec.local_offer.profile.mode != ConnectionMode::NativePeer
            || spec.local_offer.profile.validate(spec.local_peer).is_err()
            || spec
                .local_offer
                .profile
                .qualified_version(spec.local_peer, "rdc.fixture.read")
                .ok()
                .flatten()
                != Some(1)
        {
            return Err(AttemptError::InvalidInput);
        }
        // Protocol precedence belongs to current pairing admission, below.
        Ok(())
    }

    fn context(&self) -> AttemptContext {
        AttemptContext {
            peer_id: self.spec.local_peer,
            target_id: self.spec.remote_peer,
            authority_generation: self.spec.local_generation.0,
        }
    }

    fn check_authority(&self, store: &DurableCore) -> Result<AuthorityRecord, AttemptError> {
        let record = store
            .check_paired_peer(
                self.spec.remote_peer,
                self.spec.local_generation,
                self.spec.remote_pin,
                self.spec.local_offer.protocol,
            )
            .map_err(AttemptError::Store)?
            .map_err(AttemptError::Admission)?;
        if record.local_peer != pairing::PeerId(self.spec.local_peer)
            || record.remote_peer != pairing::PeerId(self.spec.remote_peer)
            || record.target != TargetId(self.spec.local_peer)
            || record.generation != self.spec.local_generation
            || record.local_leaf_pin != self.spec.local_pin
            || record.remote_leaf_pin != self.spec.remote_pin
            || self
                .authority
                .as_ref()
                .is_some_and(|original| original != &record)
        {
            return Err(AttemptError::Admission(Outcome::Denied));
        }
        Ok(record)
    }

    fn check_authenticated<S>(
        &mut self,
        returned: &AuthenticatedStream<S>,
        token: &AttemptToken,
        issued: &ConnectPermit,
        at: Instant,
    ) -> Result<(), AttemptError> {
        if returned.token.run_id() != token.run_id()
            || returned.token.original_id() != token.original_id()
            || returned.token.context() != token.context()
            || returned.token.route_generation() != token.route_generation()
        {
            return Err(AttemptError::AuthenticationMismatch);
        }
        // Public equality cannot establish owner/cache identity. This call
        // validates the returned opaque token through this capture first.
        self.capture
            .revalidate_route(&returned.token, at)
            .map_err(capture_error)?;
        if &returned.permit != issued
            || returned.local_pin != self.spec.local_pin
            || returned.remote_pin != self.spec.remote_pin
            || returned.channel.initiator != self.spec.local_peer
            || returned.channel.responder != self.spec.remote_peer
            || returned.channel.initiator_target != self.spec.local_peer
            || returned.channel.responder_target != self.spec.remote_peer
            || returned.channel.binding == [0; 32]
        {
            return Err(AttemptError::AuthenticationMismatch);
        }
        Ok(())
    }

    fn check_current<C: FnMut() -> Instant>(
        &mut self,
        store: &DurableCore,
        token: &AttemptToken,
        clock: &mut C,
    ) -> Result<Instant, AttemptError> {
        let at = self.tick(clock)?;
        self.check_deadline(at)?;
        self.check_authority(store)?;
        // Durable admission includes filesystem reads. Timestamp the final
        // deadline/route checks after those reads so delayed validation cannot
        // turn an earlier clock sample into a late probe or Ready observation.
        let at = self.tick(clock)?;
        self.check_deadline(at)?;
        self.capture
            .revalidate_route(token, at)
            .map_err(capture_error)?;
        Ok(at)
    }

    fn tick<C: FnMut() -> Instant>(&mut self, clock: &mut C) -> Result<Instant, AttemptError> {
        let at = clock();
        if self.last_at.is_some_and(|last| at < last) {
            return Err(AttemptError::ClockRegression);
        }
        self.last_at = Some(at);
        Ok(at)
    }

    fn check_deadline(&self, at: Instant) -> Result<(), AttemptError> {
        if at >= self.spec.deadline {
            Err(AttemptError::Deadline)
        } else {
            Ok(())
        }
    }

    fn start_stage(&mut self, stage: AttemptStage, at: Instant) -> Result<(), AttemptError> {
        let token = self.token.as_ref().ok_or(AttemptError::InvalidInput)?;
        if let Err(error) = self.capture.stage_start(token, stage, at) {
            self.capture_fault = true;
            return Err(capture_error(error));
        }
        self.open_stage = Some(stage);
        self.evidence_mut().stage = Some(stage);
        Ok(())
    }

    fn end_stage(&mut self, at: Instant) -> Result<(), AttemptError> {
        if let Some(stage) = self.open_stage {
            let token = self.token.as_ref().ok_or(AttemptError::InvalidInput)?;
            if let Err(error) = self.capture.stage_end(token, stage, at) {
                self.capture_fault = true;
                return Err(capture_error(error));
            }
            self.open_stage = None;
        }
        Ok(())
    }

    fn elapsed(&self, at: Instant) -> Result<u64, AttemptError> {
        let duration = at
            .checked_duration_since(self.started_at.ok_or(AttemptError::InvalidInput)?)
            .ok_or(AttemptError::ClockRegression)?;
        u64::try_from(duration.as_nanos().div_ceil(1_000))
            .map_err(|_| capture_error(route_capture::Error::Capture(CaptureError::ClockOverflow)))
    }

    fn evidence_mut(&mut self) -> &mut AttemptEvidence {
        let run_id = self.capture.cohort().run_id;
        let spec = &self.spec;
        self.evidence
            .get_or_insert_with(|| AttemptEvidence::pending(run_id, spec))
    }

    fn evidence_snapshot(&self) -> AttemptEvidence {
        self.evidence
            .clone()
            .unwrap_or_else(|| AttemptEvidence::pending(self.capture.cohort().run_id, &self.spec))
    }

    fn finish_failure<C: FnMut() -> Instant>(
        &mut self,
        cause: AttemptError,
        clock: &mut C,
    ) -> AttemptFailure {
        let (category, observation) =
            failure_classification(&cause, self.evidence_snapshot().stage);
        let pending = self.evidence_mut();
        pending.failure_category = Some(category);
        pending.observation = None;
        pending.elapsed_us = None;
        let finalization_error = if self.token.is_some()
            && !self.capture_fault
            && !self.finalization_attempted
            && !invalid_clock(&cause)
        {
            self.finish_failure_capture(clock, observation)
                .err()
                .map(Box::new)
        } else {
            None
        };
        AttemptFailure {
            cause,
            evidence: Box::new(self.evidence_snapshot()),
            finalization_error,
        }
    }

    fn finish_failure_capture<C: FnMut() -> Instant>(
        &mut self,
        clock: &mut C,
        observation: ObservedOutcome,
    ) -> Result<(), AttemptError> {
        // A failure can finish after the deadline, using its actual timestamp.
        // A regressed/overflowing clock cannot end stages or fabricate a finish.
        let at = self.tick(clock)?;
        self.end_stage(at)?;
        let mut evidence = self.evidence_snapshot();
        evidence.elapsed_us = Some(self.elapsed(at)?);
        evidence.observation = Some(observation);
        let token = self.token.as_ref().ok_or(AttemptError::InvalidInput)?;
        self.finalization_attempted = true;
        self.capture
            .finish(token, at, endpoint_observation(&evidence, observation))
            .map_err(capture_error)?;
        self.evidence = Some(evidence);
        Ok(())
    }
}

fn capture_error(error: route_capture::Error) -> AttemptError {
    AttemptError::Capture(Box::new(error))
}

fn stream_error(error: StreamError) -> AttemptError {
    AttemptError::Stream(Box::new(error))
}

fn endpoint_observation(
    evidence: &AttemptEvidence,
    outcome: ObservedOutcome,
) -> EndpointObservation {
    EndpointObservation {
        original_id: evidence.original_id,
        route_generation: evidence.route_generation,
        outcome,
        evidence_sha256: evidence.sha256_hex(),
        flags: SecurityFlags::default(),
    }
}

fn invalid_clock(error: &AttemptError) -> bool {
    matches!(error, AttemptError::ClockRegression)
        || matches!(error, AttemptError::Capture(error) if matches!(error.as_ref(),
            route_capture::Error::Route(RouteError::ClockRegression)
            | route_capture::Error::Capture(CaptureError::NonMonotonicClock | CaptureError::ClockOverflow)))
}

fn stream_timed_out(error: &StreamError) -> bool {
    matches!(
        error,
        StreamError::Io(io::ErrorKind::TimedOut)
            | StreamError::Handshake(HandshakeError::Io(io::ErrorKind::TimedOut))
    )
}

fn failure_classification(
    error: &AttemptError,
    stage: Option<AttemptStage>,
) -> (FailureCategory, ObservedOutcome) {
    use FailureCategory as Category;
    use ObservedOutcome as Observed;
    if invalid_clock(error) {
        return (Category::ClockRegression, Observed::Uncertain);
    }
    match error {
        AttemptError::InvalidInput => (Category::InvalidInput, Observed::Failed),
        AttemptError::AlreadyRun => (Category::AlreadyRun, Observed::Failed),
        AttemptError::ClockRegression => (Category::ClockRegression, Observed::Uncertain),
        AttemptError::Deadline => (Category::TimedOut, Observed::TimedOut),
        AttemptError::Capture(error) => match error.as_ref() {
            route_capture::Error::Route(RouteError::ExpiredRoute) => {
                (Category::TimedOut, Observed::TimedOut)
            }
            route_capture::Error::Route(_) => (Category::Route, Observed::Failed),
            _ => (Category::Capture, Observed::Failed),
        },
        AttemptError::Store(StoreError::Uncertain | StoreError::Poisoned) => {
            (Category::Store, Observed::Uncertain)
        }
        AttemptError::Store(_) => (Category::Store, Observed::Failed),
        AttemptError::Admission(_) => (Category::Admission, Observed::Failed),
        AttemptError::AuthenticationMismatch => (Category::Authentication, Observed::Failed),
        AttemptError::Connector(ConnectorError::Io(io::ErrorKind::TimedOut)) => {
            (Category::TimedOut, Observed::TimedOut)
        }
        AttemptError::Connector(ConnectorError::Uncertain) => {
            (Category::Uncertain, Observed::Uncertain)
        }
        AttemptError::Connector(ConnectorError::Cancelled) => {
            (Category::Cancelled, Observed::Cancelled)
        }
        AttemptError::Connector(ConnectorError::Authentication) => {
            (Category::Authentication, Observed::Failed)
        }
        AttemptError::Connector(ConnectorError::Io(_)) => (Category::Connector, Observed::Failed),
        AttemptError::Stream(error) if stream_timed_out(error) => {
            (Category::TimedOut, Observed::TimedOut)
        }
        AttemptError::Stream(error)
            if stage == Some(AttemptStage::Application)
                && matches!(error.as_ref(), StreamError::Io(_)) =>
        {
            (Category::Uncertain, Observed::Uncertain)
        }
        AttemptError::Stream(_) => (Category::Stream, Observed::Failed),
        AttemptError::ProbeOutcome(Outcome::Uncertain) => {
            (Category::Uncertain, Observed::Uncertain)
        }
        AttemptError::ProbeOutcome(_) => (Category::ProbeOutcome, Observed::Failed),
    }
}

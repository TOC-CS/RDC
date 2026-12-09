#![cfg(unix)]

//! Independent outbound acceptance tests. Stores, offers, and frames are real;
//! identity authentication, channel binding, discovery, clocks, and byte streams
//! are isolated synthetic inputs. These tests create no socket or TLS endpoint.
use fast_connect_gate::Scenario;
use rdc_connect_core::benchmark_evidence::{export, BenchmarkPlan, PlannedAttempt, Provenance};
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::DurableCore;
use rdc_connect_core::offer_handshake::{HandshakeError, Role};
use rdc_connect_core::offer_wire::encode_offer;
use rdc_connect_core::outbound_attempt::{
    AttemptError, AttemptSpec, AuthenticatedStream, ConnectorError, OutboundAttempt,
};
use rdc_connect_core::pairing::{
    self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, Capability as PairingCapability, CapabilitySet,
    ClockEpoch, Generation, InstallAuthority, InvitationKind, InvitationTerms, LeafPin,
    LocalOwnerApproval, LocalOwnerDecision, MonotonicTime, Nonce, OfferInvitation, TargetId,
};
use rdc_connect_core::route_capture::{
    AttemptContext, ConnectionCapture, Error as CaptureRouteError,
};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, NegotiatedSession, SessionError, SessionOffer, REQUEST_LEN,
    RESPONSE_LEN,
};
use rdc_connect_core::session_stream::{DeadlineIo, SessionStream, StreamError};
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Outcome, PeerId, PROTOCOL};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CaptureError, CohortKey, EndpointObservation, ObservedOutcome,
    RunMode, SecurityFlags,
};
use rdc_fc1_discovery::{
    AttemptStage, ConfiguredPeer, ConfiguredPeerFallback, DnsSdMdnsProvider, ProviderError,
    ProviderOutput, ProviderRequest, RouteError, RouteHandle,
};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::{self, DirBuilder},
    io::{self, Cursor, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

const A: PeerId = [11; 32];
const B: PeerId = [22; 32];
const PIN_A: LeafPin = LeafPin([31; 32]);
const PIN_B: LeafPin = LeafPin([32; 32]);
const CLOCK: ClockEpoch = ClockEpoch([81; 32]);
const RUN: u128 = 77;
const FORWARD: Direction = Direction::InitiatorToResponder;
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Temp(PathBuf, u64, u64);

impl Temp {
    fn new() -> Self {
        let base = std::env::temp_dir().canonicalize().unwrap();
        for _ in 0..256 {
            let path = base.join(format!(
                "rdc-outbound-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let metadata = fs::symlink_metadata(&path).unwrap();
                    return Self(path, metadata.dev(), metadata.ino());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("private fixture directory: {error}"),
            }
        }
        panic!("fixture directory exhaustion");
    }

    fn snapshot(&self) -> Vec<u8> {
        fs::read(self.0.join("state")).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.0) {
            if metadata.is_dir()
                && metadata.dev() == self.1
                && metadata.ino() == self.2
                && self.0.canonicalize().ok().as_ref() == Some(&self.0)
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
}

fn pin(peer: PeerId) -> LeafPin {
    match peer {
        A => PIN_A,
        B => PIN_B,
        _ => panic!("unknown synthetic peer"),
    }
}

fn one_capability(capability: PairingCapability) -> CapabilitySet {
    let mut capabilities = CapabilitySet::empty();
    capabilities.insert(capability);
    capabilities
}

fn local_commit(
    store: &mut DurableCore,
    local: PeerId,
    peer: PeerId,
    capabilities: CapabilitySet,
    generation: Generation,
) -> InstallAuthority {
    let terms = InvitationTerms {
        nonce: Nonce([91; 32]),
        local_leaf_pin: pin(local),
        remote_peer: pairing::PeerId(peer),
        remote_leaf_pin: pin(peer),
        target: TargetId(local),
        generation,
        capabilities,
        expires_at: MonotonicTime(1_000),
        clock_epoch: CLOCK,
    };
    let invitation_id = terms.invitation_id(pairing::PeerId(local));
    let claims = terms.transcript_claims(pairing::PeerId(local));
    let digest = claims.digest();
    let at = generation.0 * 10;
    for action in [
        PairingAction::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms,
            now: MonotonicTime(at),
        }),
        PairingAction::BindTranscript {
            invitation_id,
            transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
            now: MonotonicTime(at + 1),
        },
        PairingAction::RecordLocalOwnerDecision {
            invitation_id,
            decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
                invitation_id,
                digest,
                capabilities,
            )),
        },
        PairingAction::RecordRemoteApproval {
            invitation_id,
            approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
                invitation_id,
                digest,
                capabilities,
            ),
        },
    ] {
        store.pairing_handle(peer, action).unwrap().unwrap();
    }
    match store
        .pairing_handle(
            peer,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(at + 2),
            },
        )
        .unwrap()
        .unwrap()
        .local_change
    {
        Some(AuthorityAction::Install(install)) => *install,
        other => panic!("expected exact local install: {other:?}"),
    }
}

fn fixture_store(
    temp: &Temp,
    local: PeerId,
    peer: PeerId,
    capability: PairingCapability,
    acknowledged: bool,
) -> DurableCore {
    fixture_store_at_generation(temp, local, peer, capability, acknowledged, Generation(1))
}

fn fixture_store_at_generation(
    temp: &Temp,
    local: PeerId,
    peer: PeerId,
    capability: PairingCapability,
    acknowledged: bool,
    generation: Generation,
) -> DurableCore {
    let mut store = DurableCore::create(&temp.0, local, 128).unwrap();
    store
        .configure_pairing(peer, pin(local), CLOCK)
        .unwrap()
        .unwrap();
    let install = local_commit(
        &mut store,
        local,
        peer,
        one_capability(capability),
        generation,
    );
    if acknowledged {
        store
            .pairing_handle(
                peer,
                PairingAction::RecordRemoteCommit {
                    ticket: install.ticket,
                    acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                        install.ticket,
                        install.record.digest(),
                    ),
                },
            )
            .unwrap()
            .unwrap();
    }
    store
}

fn synthetic_bytes(original: u128, domain: u8) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"independent-outbound-synthetic-v1");
    hash.update(original.to_be_bytes());
    hash.update([domain]);
    hash.finalize().into()
}

fn offer(peer: PeerId, nonce: [u8; 32]) -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce,
        profile: DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: peer,
            target: peer,
            mode: ConnectionMode::NativePeer,
            os_family: "fixture".into(),
            os_version: "1".into(),
            architecture: "portable".into(),
            device_family: "synthetic".into(),
            adapter_id: None,
            capabilities: vec![
                CapabilityProfile {
                    id: "rdc.fixture.read".into(),
                    version: 1,
                    support: Support::Qualified,
                },
                CapabilityProfile {
                    id: "rdc.fixture.write".into(),
                    version: 1,
                    support: Support::Qualified,
                },
            ],
        },
    }
}

#[derive(Default)]
struct Trace {
    read_bytes: usize,
    written: Vec<u8>,
    flushes: usize,
    deadline_checks: usize,
    drops: usize,
}

struct ReadClock {
    after_bytes: usize,
    clock: Rc<Cell<Instant>>,
    next: Instant,
}

struct MemoryIo {
    input: Cursor<Vec<u8>>,
    trace: Rc<RefCell<Trace>>,
    read_clock: Option<ReadClock>,
}

impl MemoryIo {
    fn new(input: Vec<u8>, trace: &Rc<RefCell<Trace>>) -> Self {
        Self {
            input: Cursor::new(input),
            trace: Rc::clone(trace),
            read_clock: None,
        }
    }
}

impl Read for MemoryIo {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(bytes)?;
        self.trace.borrow_mut().read_bytes += count;
        let position = self.input.position();
        if let Some(hook) = self
            .read_clock
            .take_if(|hook| position >= hook.after_bytes as u64)
        {
            hook.clock.set(hook.next);
        }
        Ok(count)
    }
}

impl Write for MemoryIo {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.trace.borrow_mut().written.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.trace.borrow_mut().flushes += 1;
        Ok(())
    }
}

impl DeadlineIo for MemoryIo {
    fn check_deadline(&mut self) -> io::Result<()> {
        self.trace.borrow_mut().deadline_checks += 1;
        // The injected clock can cross a deadline during buffered completion.
        // The controller must perform its own final freshness check as well.
        Ok(())
    }
}

impl Drop for MemoryIo {
    fn drop(&mut self) {
        self.trace.borrow_mut().drops += 1;
    }
}

struct Script {
    original: u128,
    channel: ChannelContext,
    local_offer: SessionOffer,
    remote_offer: SessionOffer,
    codec: NegotiatedSession,
    request: [u8; REQUEST_LEN],
    client_hello: Vec<u8>,
    server_hello: Vec<u8>,
}

fn hello(offer: &SessionOffer, tag: &[u8; 4], session: &[u8; 32]) -> Vec<u8> {
    let encoded = encode_offer(offer, offer.profile.transport_peer, offer.profile.target).unwrap();
    let mut result = Vec::new();
    result.extend_from_slice(&u16::try_from(encoded.len()).unwrap().to_be_bytes());
    result.extend_from_slice(&encoded);
    result.extend_from_slice(tag);
    result.extend_from_slice(session);
    result
}

impl Script {
    fn new(original: u128) -> Self {
        let channel = ChannelContext {
            initiator: A,
            responder: B,
            initiator_target: A,
            responder_target: B,
            binding: synthetic_bytes(original, 1),
        };
        let local_offer = offer(A, synthetic_bytes(original, 2));
        let remote_offer = offer(B, synthetic_bytes(original, 3));
        let codec = NegotiatedSession::negotiate(channel, &local_offer, &remote_offer).unwrap();
        let request = codec
            .encode_request(FORWARD, &encode(A, B, original.to_be_bytes(), Kind::Read))
            .unwrap();
        let client_hello = hello(&local_offer, b"SCI1", &codec.id());
        let server_hello = hello(&remote_offer, b"SCR1", &codec.id());
        Self {
            original,
            channel,
            local_offer,
            remote_offer,
            codec,
            request,
            client_hello,
            server_hello,
        }
    }

    fn client_bytes(&self) -> Vec<u8> {
        let mut result = self.client_hello.clone();
        result.extend_from_slice(&self.request);
        result
    }

    fn input(&self, response: &[u8]) -> Vec<u8> {
        let mut result = self.server_hello.clone();
        result.extend_from_slice(response);
        result
    }

    fn response(&self, outcome: Outcome) -> [u8; RESPONSE_LEN] {
        self.codec
            .encode_response(FORWARD, &self.request, outcome)
            .unwrap()
    }

    fn paired_response(
        &self,
        store: &mut DurableCore,
        generation: Generation,
        expected: Outcome,
    ) -> Vec<u8> {
        let trace = Rc::new(RefCell::new(Trace::default()));
        let mut responder = SessionStream::establish(
            MemoryIo::new(self.client_bytes(), &trace),
            Role::Responder,
            self.channel,
            &self.remote_offer,
        )
        .unwrap();
        // Exercise the actual mandatory resource gate with isolated test telemetry.
        use rdc_connect_core::runtime_admission::*;
        let total = Resources {
            work_units: 4,
            buffered_bytes: 4096,
            expensive_ops: 4,
        };
        let host = HostAdmission::shared(AdmissionConfig {
            max_entries: 16,
            max_targets: 4,
            max_sessions: 4,
            per_target_capacity: total,
            host_capacity: total,
            hub_capacity: total,
            telemetry_policy: TelemetryPolicy::Required,
            replay_retention: Duration::from_secs(30),
            max_operation_lifetime: Duration::from_secs(30),
            busy_retry_after: Duration::from_millis(10),
            max_retry_after: Duration::from_millis(80),
        })
        .unwrap();
        let now = Instant::now();
        host.update_telemetry(
            TelemetrySample::calibrated(
                1,
                now + Duration::from_secs(30),
                total,
                total,
                MeasuredCpu::from_per_mille(100),
                None,
            ),
            now,
        )
        .unwrap();
        responder
            .bind_inbound_admission(
                host.clone(),
                [42; 32],
                [43; 32],
                1,
                WorkDemand {
                    local: Resources {
                        work_units: 1,
                        buffered_bytes: 512,
                        expensive_ops: 1,
                    },
                    hub: Resources::default(),
                    class: WorkClass {
                        id: 1,
                        mode: WorkMode::Expensive,
                    },
                },
                now + Duration::from_secs(20),
            )
            .unwrap();
        responder
            .serve_one_paired(store, generation, PIN_A)
            .unwrap();
        responder.close();
        assert_eq!(host.snapshot().unwrap().active, 0);
        let output = trace.borrow().written.clone();
        assert_eq!(
            &output[..self.server_hello.len()],
            self.server_hello.as_slice()
        );
        assert_eq!(output.len(), self.server_hello.len() + RESPONSE_LEN);
        assert_eq!(
            self.codec
                .decode_response(FORWARD, &self.request, &output[self.server_hello.len()..])
                .unwrap(),
            expected,
        );
        output
    }
}

struct Inert;

impl DnsSdMdnsProvider for Inert {
    fn poll(
        &mut self,
        _: &ProviderRequest,
        _: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unavailable)
    }
}

fn context() -> AttemptContext {
    AttemptContext {
        peer_id: A,
        target_id: B,
        authority_generation: 1,
    }
}

fn capture(base: Instant, endpoint: &str, ttl: u32) -> (ConnectionCapture<Inert>, RouteHandle) {
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new(endpoint, 4444, None, ttl)]).unwrap();
    let cohort = CohortKey {
        run_id: RUN,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "independent-outbound".into(),
        architecture: Architecture::Arm64,
        environment_sha256: "ab".repeat(32),
        mode: RunMode::Synthetic,
    };
    let mut capture = ConnectionCapture::new(Inert, fallback, cohort, 8).unwrap();
    capture.refresh_with_clock(|| base).unwrap();
    let route = capture.best_route(base).unwrap();
    (capture, route)
}

fn setup(script: &Script, base: Instant, ttl: u32) -> (ConnectionCapture<Inert>, AttemptSpec) {
    let (capture, route) = capture(base, "10.0.0.2", ttl);
    let spec = AttemptSpec {
        original_id: script.original,
        route,
        local_peer: A,
        remote_peer: B,
        local_generation: Generation(1),
        local_pin: PIN_A,
        remote_pin: PIN_B,
        local_offer: script.local_offer.clone(),
        deadline: base + Duration::from_secs(30),
    };
    (capture, spec)
}

#[derive(Debug, PartialEq, Eq)]
struct RecordView {
    context: AttemptContext,
    original: u128,
    route_generation: u64,
    attempt_id: u64,
    start_offset_us: u64,
    elapsed_us: Option<u64>,
    stages: Vec<(AttemptStage, Option<u64>)>,
    observation: Option<EndpointObservation>,
}

fn records(attempt: &OutboundAttempt<Inert>) -> Vec<RecordView> {
    attempt
        .raw_records()
        .into_iter()
        .map(|record| RecordView {
            context: record.context,
            original: record.raw.original_id,
            route_generation: record.raw.route_generation,
            attempt_id: record.raw.attempt_id,
            start_offset_us: record.raw.start_offset_us,
            elapsed_us: record.raw.elapsed_us,
            stages: record.raw.stage_intervals_us,
            observation: record.raw.observation,
        })
        .collect()
}

fn assert_not_ready(attempt: &OutboundAttempt<Inert>) {
    assert!(attempt.raw_records().iter().all(|record| {
        record
            .raw
            .observation
            .as_ref()
            .is_none_or(|observation| observation.outcome != ObservedOutcome::ReadyReported)
    }));
    assert!(
        attempt.report().is_err(),
        "one attempt cannot qualify a benchmark cohort"
    );
}

fn assert_terminal_outcome(
    attempt: &OutboundAttempt<Inert>,
    original: u128,
    expected: ObservedOutcome,
) {
    let raw = attempt.raw_records();
    let record = raw
        .iter()
        .find(|record| record.raw.original_id == original)
        .unwrap();
    assert_eq!(record.raw.observation.as_ref().unwrap().outcome, expected);
    assert_eq!(
        attempt.terminal_evidence().unwrap().observation(),
        Some(expected)
    );
}

fn assert_consumed(attempt: &mut OutboundAttempt<Inert>, store: &DurableCore, at: Instant) {
    let raw_before = records(attempt);
    let evidence_before = attempt
        .terminal_evidence()
        .map(|evidence| evidence.canonical_bytes());
    let calls = Cell::new(0);
    let clock_calls = Cell::new(0);
    let second = attempt.run_with_clock::<MemoryIo, _, _>(
        store,
        |_, _, _, _| {
            calls.set(calls.get() + 1);
            Err(ConnectorError::Uncertain)
        },
        || {
            clock_calls.set(clock_calls.get() + 1);
            at
        },
    );
    assert!(matches!(
        second.err().unwrap().cause(),
        AttemptError::AlreadyRun
    ));
    assert_eq!(calls.get(), 0, "a consumed original cannot redispatch");
    assert_eq!(
        clock_calls.get(),
        0,
        "a consumed original cannot re-enter caller clocks"
    );
    assert_eq!(records(attempt), raw_before);
    assert_eq!(
        attempt
            .terminal_evidence()
            .map(|evidence| evidence.canonical_bytes()),
        evidence_before
    );
}

#[test]
fn readiness_requires_the_actual_remote_read_despite_local_write_only_authority() {
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = fixture_store(&local_dir, A, B, PairingCapability::WriteFixture, true);
    let mut remote = fixture_store_at_generation(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        true,
        Generation(2),
    );
    let local_before = local_dir.snapshot();
    let script = Script::new(1001);
    // B enforces its own generation 2. The attempt context names A's generation 1;
    // the session wire contains no remotely attested generation field.
    let input = script.paired_response(&mut remote, Generation(2), Outcome::Value(0));
    let base = Instant::now();
    let (capture, spec) = setup(&script, base, 5);
    let generation = spec.route.generation();
    let route = spec.route.clone();
    let authority_digest = local
        .pairing_state(B)
        .unwrap()
        .unwrap()
        .active_record()
        .unwrap()
        .digest();
    let mut attempt = OutboundAttempt::new(capture, spec);
    let trace = Rc::new(RefCell::new(Trace::default()));
    let calls = Cell::new(0);
    let ready = attempt
        .run_with_clock(
            &local,
            |permit, token, spec, deadline| {
                calls.set(calls.get() + 1);
                assert_eq!(token.run_id(), RUN);
                assert_eq!(token.original_id(), script.original);
                assert_eq!(token.context(), context());
                assert_eq!(spec.local_generation, Generation(1));
                assert_eq!(deadline, permit.valid_until().min(spec.deadline));
                assert_eq!(deadline, base + Duration::from_secs(5));
                Ok(AuthenticatedStream::from_trusted_adapter(
                    MemoryIo::new(input, &trace),
                    token,
                    permit,
                    script.channel,
                    PIN_A,
                    PIN_B,
                ))
            },
            || base,
        )
        .unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(trace.borrow().written, script.client_bytes());
    let evidence = ready.evidence();
    assert_eq!(evidence.run_id(), RUN);
    assert_eq!(evidence.original_id(), script.original);
    assert_eq!(evidence.context(), context());
    assert_eq!(evidence.local_generation(), Generation(1));
    assert_eq!(evidence.authority_digest(), Some(authority_digest));
    assert_eq!(evidence.route_generation(), generation);
    assert_eq!(evidence.address(), route.address());
    assert_eq!(evidence.port(), route.port());
    assert_eq!(evidence.source(), route.source());
    assert_eq!(evidence.interface(), route.interface());
    assert_eq!(evidence.session_id(), Some(script.codec.id()));
    assert_eq!(evidence.probe_id(), Some(script.original.to_be_bytes()));
    let request_hash: [u8; 32] =
        Sha256::digest(encode(A, B, script.original.to_be_bytes(), Kind::Read)).into();
    assert_eq!(evidence.request_sha256(), Some(request_hash));
    assert_eq!(evidence.decoded_outcome(), Some(Outcome::Value(0)));
    assert_eq!(evidence.stage(), Some(AttemptStage::Application));
    assert_eq!(evidence.observation(), Some(ObservedOutcome::ReadyReported));
    assert!(evidence.failure_category().is_none());
    assert!(!evidence.independently_verified());
    let hash: String = Sha256::digest(evidence.canonical_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(evidence.sha256_hex(), hash);
    assert_eq!(
        attempt.terminal_evidence().unwrap().canonical_bytes(),
        evidence.canonical_bytes()
    );
    let raw = attempt.raw_records();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].context, context());
    assert_eq!(raw[0].raw.original_id, script.original);
    assert_eq!(raw[0].raw.route_generation, generation);
    assert_eq!(raw[0].raw.elapsed_us, evidence.elapsed_us());
    let observed = raw[0].raw.observation.as_ref().unwrap();
    assert_eq!(observed.original_id, script.original);
    assert_eq!(observed.route_generation, generation);
    assert_eq!(observed.outcome, ObservedOutcome::ReadyReported);
    assert_eq!(observed.evidence_sha256, hash);
    assert_eq!(observed.flags, SecurityFlags::default());
    assert!(attempt.report().is_err());
    let mut stream = ready.into_stream();
    assert_eq!(stream.session_id().unwrap(), script.codec.id());
    assert!(!stream.is_closed());
    stream.close();
    assert!(stream.is_closed());
    assert_eq!(trace.borrow().drops, 1);
    assert_eq!(local.value().unwrap(), 0);
    assert_eq!(remote.value().unwrap(), 0);
    assert_eq!(local_dir.snapshot(), local_before);
    assert_consumed(&mut attempt, &local, base);
    assert_eq!(trace.borrow().written, script.client_bytes());
}

#[test]
fn local_read_grant_and_negotiation_do_not_override_remote_denial() {
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = fixture_store(&local_dir, A, B, PairingCapability::ReadFixture, true);
    let mut remote = fixture_store(&remote_dir, B, A, PairingCapability::WriteFixture, true);
    let before = local_dir.snapshot();
    let script = Script::new(1002);
    let input = script.paired_response(&mut remote, Generation(1), Outcome::Denied);
    let base = Instant::now();
    let (capture, spec) = setup(&script, base, 60);
    let mut attempt = OutboundAttempt::new(capture, spec);
    let trace = Rc::new(RefCell::new(Trace::default()));
    let result = attempt.run_with_clock(
        &local,
        |permit, token, _, _| {
            Ok(AuthenticatedStream::from_trusted_adapter(
                MemoryIo::new(input, &trace),
                token,
                permit,
                script.channel,
                PIN_A,
                PIN_B,
            ))
        },
        || base,
    );
    let failure = result.expect_err("remote denied the actual read");
    assert!(matches!(
        failure.cause(),
        AttemptError::ProbeOutcome(Outcome::Denied)
    ));
    assert_not_ready(&attempt);
    assert_eq!(trace.borrow().written, script.client_bytes());
    assert_eq!(trace.borrow().drops, 1);
    assert_eq!(local_dir.snapshot(), before);
    assert_eq!(remote.value().unwrap(), 0);
    assert_consumed(&mut attempt, &local, base);
}

#[derive(Clone, Copy, Debug)]
enum ResponseCase {
    Outcome(Outcome),
    WrongOperation,
    WrongSession,
    WrongRequest,
    Reflected,
    Truncated,
}

#[test]
fn nonvalue_lost_and_wrongly_correlated_responses_cannot_report_ready() {
    let temp = Temp::new();
    let store = fixture_store(&temp, A, B, PairingCapability::ReadFixture, true);
    let before = temp.snapshot();
    let cases = [
        ResponseCase::Outcome(Outcome::Denied),
        ResponseCase::Outcome(Outcome::Conflict),
        ResponseCase::Outcome(Outcome::Uncertain),
        ResponseCase::Outcome(Outcome::Unknown),
        ResponseCase::Outcome(Outcome::Full),
        ResponseCase::Outcome(Outcome::Unsupported),
        ResponseCase::Outcome(Outcome::Closed),
        ResponseCase::WrongOperation,
        ResponseCase::WrongSession,
        ResponseCase::WrongRequest,
        ResponseCase::Reflected,
        ResponseCase::Truncated,
    ];
    for (index, case) in cases.into_iter().enumerate() {
        let script = Script::new(1100 + index as u128);
        let mut response = script.response(Outcome::Value(9)).to_vec();
        match case {
            ResponseCase::Outcome(outcome) => response = script.response(outcome).to_vec(),
            ResponseCase::WrongOperation | ResponseCase::WrongRequest => {
                let (id, kind) = match case {
                    ResponseCase::WrongOperation => {
                        ((script.original + 1).to_be_bytes(), Kind::Read)
                    }
                    _ => (script.original.to_be_bytes(), Kind::Write(99)),
                };
                let other_request = script
                    .codec
                    .encode_request(FORWARD, &encode(A, B, id, kind))
                    .unwrap();
                response = script
                    .codec
                    .encode_response(FORWARD, &other_request, Outcome::Value(9))
                    .unwrap()
                    .to_vec();
            }
            ResponseCase::WrongSession => {
                let mut other_channel = script.channel;
                other_channel.binding = synthetic_bytes(script.original, 44);
                let other = NegotiatedSession::negotiate(
                    other_channel,
                    &script.local_offer,
                    &script.remote_offer,
                )
                .unwrap();
                let request = other
                    .encode_request(
                        FORWARD,
                        &encode(A, B, script.original.to_be_bytes(), Kind::Read),
                    )
                    .unwrap();
                response = other
                    .encode_response(FORWARD, &request, Outcome::Value(9))
                    .unwrap()
                    .to_vec();
            }
            ResponseCase::Reflected => {
                response[8..40].copy_from_slice(&A);
                response[40..72].copy_from_slice(&B);
                let checksum = Sha256::digest(&response[..160]);
                response[160..].copy_from_slice(&checksum);
            }
            ResponseCase::Truncated => {
                response.truncate(RESPONSE_LEN - 1);
            }
        }
        let base = Instant::now();
        let (capture, spec) = setup(&script, base, 60);
        let mut attempt = OutboundAttempt::new(capture, spec);
        let trace = Rc::new(RefCell::new(Trace::default()));
        let calls = Cell::new(0);
        let result = attempt.run_with_clock(
            &store,
            |permit, token, _, _| {
                calls.set(calls.get() + 1);
                Ok(AuthenticatedStream::from_trusted_adapter(
                    MemoryIo::new(script.input(&response), &trace),
                    token,
                    permit,
                    script.channel,
                    PIN_A,
                    PIN_B,
                ))
            },
            || base,
        );
        let failure = result
            .err()
            .unwrap_or_else(|| panic!("case {case:?} reported Ready"));
        match case {
            ResponseCase::Outcome(expected) => {
                assert!(
                    matches!(failure.cause(), AttemptError::ProbeOutcome(actual) if *actual == expected)
                );
                if expected == Outcome::Uncertain {
                    assert_terminal_outcome(&attempt, script.original, ObservedOutcome::Uncertain);
                }
            }
            _ => {
                let expected = match case {
                    ResponseCase::WrongOperation => StreamError::Session(SessionError::Operation),
                    ResponseCase::WrongSession => StreamError::Session(SessionError::Session),
                    ResponseCase::WrongRequest => StreamError::Session(SessionError::Digest),
                    ResponseCase::Reflected => StreamError::Session(SessionError::Direction),
                    ResponseCase::Truncated => StreamError::Io(io::ErrorKind::UnexpectedEof),
                    ResponseCase::Outcome(_) => unreachable!(),
                };
                match failure.cause() {
                    AttemptError::Stream(error) => assert_eq!(error.as_ref(), &expected),
                    other => panic!("case {case:?}: wrong failure {other:?}"),
                }
            }
        }
        assert_not_ready(&attempt);
        assert_eq!(calls.get(), 1);
        assert_eq!(
            trace.borrow().written,
            script.client_bytes(),
            "case {case:?}"
        );
        assert_eq!(trace.borrow().drops, 1);
        assert_consumed(&mut attempt, &store, base);
    }
    assert_eq!(store.value().unwrap(), 0);
    assert_eq!(temp.snapshot(), before);
}

#[derive(Clone, Copy, Debug)]
enum AuthorityCase {
    Stale,
    LocalPin,
    RemotePin,
    Revoked,
    ExternalFloor,
    LocalOnly,
    Unpaired,
}

#[test]
fn authority_failures_stop_before_connector_and_preserve_persisted_state() {
    for (index, case) in [
        AuthorityCase::Stale,
        AuthorityCase::LocalPin,
        AuthorityCase::RemotePin,
        AuthorityCase::Revoked,
        AuthorityCase::ExternalFloor,
        AuthorityCase::LocalOnly,
        AuthorityCase::Unpaired,
    ]
    .into_iter()
    .enumerate()
    {
        let temp = Temp::new();
        let mut store = if matches!(case, AuthorityCase::Unpaired) {
            DurableCore::create(&temp.0, A, 128).unwrap()
        } else {
            fixture_store(
                &temp,
                A,
                B,
                PairingCapability::ReadFixture,
                !matches!(case, AuthorityCase::LocalOnly),
            )
        };
        let script = Script::new(1200 + index as u128);
        let base = Instant::now();
        let (capture, mut spec) = setup(&script, base, 60);
        match case {
            AuthorityCase::Stale => spec.local_generation = Generation(2),
            AuthorityCase::LocalPin => spec.local_pin = LeafPin([90; 32]),
            AuthorityCase::RemotePin => spec.remote_pin = LeafPin([90; 32]),
            AuthorityCase::Revoked => {
                store
                    .pairing_handle(
                        B,
                        PairingAction::Revoke {
                            generation: Generation(1),
                        },
                    )
                    .unwrap()
                    .unwrap();
            }
            AuthorityCase::ExternalFloor => {
                assert!(store
                    .resume_pairing(CLOCK, &BTreeMap::from([(B, Generation(2))]))
                    .unwrap()
                    .is_err());
                // Active metadata survives a rejected floor; the global admission gate must still close.
                assert!(store
                    .pairing_state(B)
                    .unwrap()
                    .unwrap()
                    .active_record()
                    .is_some());
            }
            AuthorityCase::LocalOnly => {
                let state = store.pairing_state(B).unwrap().unwrap();
                assert!(state.local_committed_record().is_some());
                assert!(state.active_record().is_none());
            }
            AuthorityCase::Unpaired => assert!(store.pairing_state(B).unwrap().is_none()),
        }
        let before = temp.snapshot();
        let mut attempt = OutboundAttempt::new(capture, spec);
        let calls = Cell::new(0);
        let result = attempt.run_with_clock::<MemoryIo, _, _>(
            &store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || base,
        );
        let failure = result
            .err()
            .unwrap_or_else(|| panic!("case {case:?} reported Ready"));
        assert!(
            matches!(failure.cause(), AttemptError::Admission(Outcome::Denied)),
            "case {case:?}: {:?}",
            failure.cause()
        );
        assert_eq!(calls.get(), 0, "case {case:?}");
        assert_not_ready(&attempt);
        assert_eq!(temp.snapshot(), before);
        assert_consumed(&mut attempt, &store, base);
    }
}

#[derive(Clone, Copy, Debug)]
enum BindingCase {
    LocalPin,
    RemotePin,
    Peer,
    Target,
    ZeroBinding,
    DifferentBinding,
    ForeignOwner,
    SameOwnerOtherOriginal,
    OtherPermit,
}

#[test]
fn authenticated_result_cannot_substitute_identity_owner_original_or_route() {
    let temp = Temp::new();
    let store = fixture_store(&temp, A, B, PairingCapability::ReadFixture, true);
    let before = temp.snapshot();
    for (index, case) in [
        BindingCase::LocalPin,
        BindingCase::RemotePin,
        BindingCase::Peer,
        BindingCase::Target,
        BindingCase::ZeroBinding,
        BindingCase::DifferentBinding,
        BindingCase::ForeignOwner,
        BindingCase::SameOwnerOtherOriginal,
        BindingCase::OtherPermit,
    ]
    .into_iter()
    .enumerate()
    {
        let script = Script::new(1300 + index as u128);
        let base = Instant::now();
        let (mut owned, spec) = setup(&script, base, 60);
        let (mut foreign, foreign_route) = capture(base, "10.0.0.2", 60);
        let foreign_token = foreign
            .begin(script.original, context(), foreign_route, base)
            .unwrap();
        let other_token = match case {
            BindingCase::ForeignOwner => Some(foreign_token),
            BindingCase::SameOwnerOtherOriginal => Some(
                owned
                    .begin(script.original + 9000, context(), spec.route.clone(), base)
                    .unwrap(),
            ),
            _ => None,
        };
        let (mut other_capture, other_route) = capture(base, "10.0.0.3", 60);
        let other = other_capture
            .begin(script.original, context(), other_route, base)
            .unwrap();
        let other_permit = other_capture
            .with_route(&other, base, |permit, _| permit.clone())
            .unwrap();
        let mut channel = script.channel;
        let mut local_pin = PIN_A;
        let mut remote_pin = PIN_B;
        match case {
            BindingCase::LocalPin => local_pin = LeafPin([90; 32]),
            BindingCase::RemotePin => remote_pin = LeafPin([90; 32]),
            BindingCase::Peer => channel.responder = [90; 32],
            BindingCase::Target => channel.responder_target = A,
            BindingCase::ZeroBinding => channel.binding = [0; 32],
            BindingCase::DifferentBinding => channel.binding = synthetic_bytes(script.original, 55),
            _ => {}
        }
        let mut attempt = OutboundAttempt::new(owned, spec);
        let trace = Rc::new(RefCell::new(Trace::default()));
        let calls = Cell::new(0);
        let result = attempt.run_with_clock(
            &store,
            |permit, token, _, _| {
                calls.set(calls.get() + 1);
                if matches!(case, BindingCase::ForeignOwner) {
                    let substituted = other_token.as_ref().unwrap();
                    assert_eq!(substituted.original_id(), token.original_id());
                    assert_eq!(substituted.run_id(), token.run_id());
                    assert_eq!(substituted.context(), token.context());
                    assert_eq!(substituted.route_generation(), token.route_generation());
                }
                Ok(AuthenticatedStream::from_trusted_adapter(
                    MemoryIo::new(script.input(&script.response(Outcome::Value(1))), &trace),
                    other_token.as_ref().unwrap_or(token),
                    if matches!(case, BindingCase::OtherPermit) {
                        &other_permit
                    } else {
                        permit
                    },
                    channel,
                    local_pin,
                    remote_pin,
                ))
            },
            || base,
        );
        let failure = result
            .err()
            .unwrap_or_else(|| panic!("case {case:?} reported Ready"));
        match case {
            BindingCase::ForeignOwner => {
                assert!(
                    matches!(failure.cause(), AttemptError::Capture(error) if matches!(error.as_ref(), CaptureRouteError::ForeignAttempt))
                );
            }
            BindingCase::DifferentBinding => {
                assert!(
                    matches!(failure.cause(), AttemptError::Stream(error) if matches!(error.as_ref(), StreamError::Handshake(HandshakeError::Confirmation)))
                );
            }
            _ => assert!(
                matches!(failure.cause(), AttemptError::AuthenticationMismatch),
                "case {case:?}: {:?}",
                failure.cause()
            ),
        }
        assert_eq!(calls.get(), 1);
        assert_not_ready(&attempt);
        assert_eq!(trace.borrow().drops, 1);
        if matches!(case, BindingCase::DifferentBinding) {
            assert!(trace.borrow().written.len() <= script.client_hello.len());
        } else {
            assert_eq!(trace.borrow().read_bytes, 0, "case {case:?}");
            assert!(trace.borrow().written.is_empty(), "case {case:?}");
        }
        if matches!(case, BindingCase::SameOwnerOtherOriginal) {
            let raw = attempt.raw_records();
            assert_eq!(raw.len(), 2);
            assert!(raw
                .iter()
                .find(|entry| entry.raw.original_id == script.original + 9000)
                .unwrap()
                .raw
                .observation
                .is_none());
        }
        assert_consumed(&mut attempt, &store, base);
    }
    assert_eq!(temp.snapshot(), before);
}

#[derive(Clone, Copy, Debug)]
enum TimeCase {
    BeforeDeadline,
    BeforeRouteExpiry,
    StaleRoute,
    ConnectorLate,
    HandshakeDeadline,
    HandshakeRouteExpiry,
    ProbeDeadline,
    ProbeRouteExpiry,
    RegressAfterProbe,
}

#[test]
fn route_and_deadline_checks_surround_the_probe_and_clock_regression_stays_pending() {
    let temp = Temp::new();
    let store = fixture_store(&temp, A, B, PairingCapability::ReadFixture, true);
    let before = temp.snapshot();
    for (index, case) in [
        TimeCase::BeforeDeadline,
        TimeCase::BeforeRouteExpiry,
        TimeCase::StaleRoute,
        TimeCase::ConnectorLate,
        TimeCase::HandshakeDeadline,
        TimeCase::HandshakeRouteExpiry,
        TimeCase::ProbeDeadline,
        TimeCase::ProbeRouteExpiry,
        TimeCase::RegressAfterProbe,
    ]
    .into_iter()
    .enumerate()
    {
        let script = Script::new(1400 + index as u128);
        let base = Instant::now();
        let ttl = if matches!(
            case,
            TimeCase::BeforeRouteExpiry
                | TimeCase::HandshakeRouteExpiry
                | TimeCase::ProbeRouteExpiry
        ) {
            5
        } else {
            60
        };
        let (mut capture, mut spec) = setup(&script, base, ttl);
        let clock = Rc::new(Cell::new(base));
        match case {
            TimeCase::BeforeDeadline => spec.deadline = base,
            TimeCase::BeforeRouteExpiry => clock.set(base + Duration::from_secs(5)),
            TimeCase::StaleRoute => {
                capture.refresh_with_clock(|| base).unwrap();
            }
            _ => {}
        }
        let trace = Rc::new(RefCell::new(Trace::default()));
        let mut stream = MemoryIo::new(script.input(&script.response(Outcome::Value(7))), &trace);
        let hook = match case {
            TimeCase::HandshakeDeadline => {
                Some((script.server_hello.len(), base + Duration::from_secs(30)))
            }
            TimeCase::HandshakeRouteExpiry => {
                Some((script.server_hello.len(), base + Duration::from_secs(5)))
            }
            TimeCase::ProbeDeadline => Some((
                script.server_hello.len() + RESPONSE_LEN,
                base + Duration::from_secs(30),
            )),
            TimeCase::ProbeRouteExpiry => Some((
                script.server_hello.len() + RESPONSE_LEN,
                base + Duration::from_secs(5),
            )),
            TimeCase::RegressAfterProbe => Some((
                script.server_hello.len() + RESPONSE_LEN,
                base.checked_sub(Duration::from_millis(1)).unwrap(),
            )),
            _ => None,
        };
        if let Some((after_bytes, next)) = hook {
            stream.read_clock = Some(ReadClock {
                after_bytes,
                clock: Rc::clone(&clock),
                next,
            });
        }
        let mut attempt = OutboundAttempt::new(capture, spec);
        let calls = Cell::new(0);
        let result = attempt.run_with_clock(
            &store,
            |permit, token, _, _| {
                calls.set(calls.get() + 1);
                if matches!(case, TimeCase::ConnectorLate) {
                    clock.set(base + Duration::from_secs(30));
                }
                Ok(AuthenticatedStream::from_trusted_adapter(
                    stream,
                    token,
                    permit,
                    script.channel,
                    PIN_A,
                    PIN_B,
                ))
            },
            || clock.get(),
        );
        let failure = result
            .err()
            .unwrap_or_else(|| panic!("case {case:?} reported Ready"));
        match case {
            TimeCase::StaleRoute => {
                assert!(
                    matches!(failure.cause(), AttemptError::Capture(error) if matches!(error.as_ref(), CaptureRouteError::Route(RouteError::StaleRouteGeneration)))
                );
            }
            TimeCase::BeforeRouteExpiry
            | TimeCase::HandshakeRouteExpiry
            | TimeCase::ProbeRouteExpiry => {
                assert!(
                    matches!(failure.cause(), AttemptError::Capture(error) if matches!(error.as_ref(), CaptureRouteError::Route(RouteError::ExpiredRoute)))
                );
                if !matches!(case, TimeCase::BeforeRouteExpiry) {
                    assert_terminal_outcome(&attempt, script.original, ObservedOutcome::TimedOut);
                }
            }
            TimeCase::RegressAfterProbe => {
                assert!(matches!(failure.cause(), AttemptError::ClockRegression));
                assert_eq!(failure.evidence().observation(), None);
            }
            _ => {
                assert!(
                    matches!(failure.cause(), AttemptError::Deadline),
                    "case {case:?}: {:?}",
                    failure.cause()
                );
                if !matches!(case, TimeCase::BeforeDeadline) {
                    assert_terminal_outcome(&attempt, script.original, ObservedOutcome::TimedOut);
                }
            }
        }
        assert_not_ready(&attempt);
        assert_eq!(trace.borrow().drops, 1);
        match case {
            TimeCase::BeforeDeadline | TimeCase::BeforeRouteExpiry | TimeCase::StaleRoute => {
                assert_eq!(calls.get(), 0);
                assert!(trace.borrow().written.is_empty());
            }
            TimeCase::ConnectorLate => {
                assert_eq!(calls.get(), 1);
                assert!(trace.borrow().written.is_empty());
            }
            TimeCase::HandshakeDeadline | TimeCase::HandshakeRouteExpiry => {
                assert_eq!(calls.get(), 1);
                assert_eq!(trace.borrow().written, script.client_hello);
            }
            TimeCase::ProbeDeadline | TimeCase::ProbeRouteExpiry | TimeCase::RegressAfterProbe => {
                assert_eq!(calls.get(), 1);
                assert_eq!(trace.borrow().written, script.client_bytes());
            }
        }
        if matches!(case, TimeCase::RegressAfterProbe) {
            let raw = attempt.raw_records();
            assert_eq!(raw.len(), 1);
            assert!(raw[0].raw.observation.is_none());
            assert!(raw[0].raw.elapsed_us.is_none());
        }
        assert_consumed(&mut attempt, &store, clock.get());
    }
    assert_eq!(temp.snapshot(), before);
}

#[test]
fn connector_errors_and_panics_consume_the_original_without_redispatch() {
    let temp = Temp::new();
    let store = fixture_store(&temp, A, B, PairingCapability::ReadFixture, true);
    let before = temp.snapshot();
    for (index, error) in [
        ConnectorError::Io(io::ErrorKind::ConnectionRefused),
        ConnectorError::Authentication,
        ConnectorError::Cancelled,
        ConnectorError::Uncertain,
        ConnectorError::Io(io::ErrorKind::TimedOut),
    ]
    .into_iter()
    .enumerate()
    {
        let script = Script::new(1500 + index as u128);
        let base = Instant::now();
        let (capture, spec) = setup(&script, base, 60);
        let mut attempt = OutboundAttempt::new(capture, spec);
        let calls = Cell::new(0);
        let result = attempt.run_with_clock::<MemoryIo, _, _>(
            &store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(error)
            },
            || base,
        );
        let failure = result.err().unwrap();
        assert!(matches!(
            (index, failure.cause()),
            (
                0,
                AttemptError::Connector(ConnectorError::Io(io::ErrorKind::ConnectionRefused))
            ) | (1, AttemptError::Connector(ConnectorError::Authentication))
                | (2, AttemptError::Connector(ConnectorError::Cancelled))
                | (3, AttemptError::Connector(ConnectorError::Uncertain))
                | (
                    4,
                    AttemptError::Connector(ConnectorError::Io(io::ErrorKind::TimedOut))
                )
        ));
        if index == 3 {
            assert_terminal_outcome(&attempt, script.original, ObservedOutcome::Uncertain);
        }
        if index == 4 {
            assert_terminal_outcome(&attempt, script.original, ObservedOutcome::TimedOut);
        }
        assert_eq!(calls.get(), 1);
        assert_not_ready(&attempt);
        assert_consumed(&mut attempt, &store, base);
    }
    let script = Script::new(1599);
    let base = Instant::now();
    let (capture, spec) = setup(&script, base, 60);
    let mut attempt = OutboundAttempt::new(capture, spec);
    let calls = Cell::new(0);
    assert!(catch_unwind(AssertUnwindSafe(|| {
        attempt.run_with_clock::<MemoryIo, _, _>(
            &store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                panic!("synthetic connector panic");
            },
            || base,
        )
    }))
    .is_err());
    assert_eq!(calls.get(), 1);
    let raw = attempt.raw_records();
    assert_eq!(raw.len(), 1);
    assert!(raw[0].raw.observation.is_none());
    assert!(raw[0].raw.elapsed_us.is_none());
    assert_not_ready(&attempt);
    assert_consumed(&mut attempt, &store, base);
    assert_eq!(temp.snapshot(), before);
}

#[test]
fn route_revalidation_checks_owner_first_without_resetting_one_shot_dispatch() {
    let base = Instant::now();
    let (mut owned, route) = capture(base, "10.0.0.2", 60);
    let token = owned.begin(1601, context(), route, base).unwrap();
    let (mut foreign, foreign_route) = capture(base, "10.0.0.2", 60);
    let other = foreign.begin(1601, context(), foreign_route, base).unwrap();
    assert!(matches!(
        owned.revalidate_route(&other, base + Duration::from_secs(600)),
        Err(CaptureRouteError::ForeignAttempt)
    ));
    // The rejected foreign timestamp cannot poison the owning cache's clock.
    let now = base + Duration::from_millis(1);
    owned.revalidate_route(&token, now).unwrap();
    let calls = Cell::new(0);
    owned
        .with_route(&token, now, |_, _| calls.set(calls.get() + 1))
        .unwrap();
    owned.revalidate_route(&token, now).unwrap();
    assert!(matches!(
        owned.with_route(&token, now, |_, _| calls.set(calls.get() + 1)),
        Err(CaptureRouteError::AlreadyDispatched)
    ));
    assert_eq!(calls.get(), 1);
    owned
        .finish(
            &token,
            now,
            EndpointObservation {
                original_id: token.original_id(),
                route_generation: token.route_generation(),
                outcome: ObservedOutcome::Failed,
                evidence_sha256: String::new(),
                flags: SecurityFlags::default(),
            },
        )
        .unwrap();
    assert!(matches!(
        owned.revalidate_route(&token, base + Duration::from_secs(600)),
        Err(CaptureRouteError::FinishedAttempt)
    ));
    let next_route = owned.best_route(now).unwrap();
    let next = owned.begin(1602, context(), next_route, now).unwrap();
    owned.refresh_with_clock(|| now).unwrap();
    assert!(matches!(
        owned.revalidate_route(&next, now),
        Err(CaptureRouteError::Route(RouteError::StaleRouteGeneration))
    ));
    assert!(owned.raw_records()[1].raw.observation.is_none());
}

#[test]
fn readonly_pairing_check_preserves_protocol_precedence_and_all_session_capacity() {
    let temp = Temp::new();
    let mut store = fixture_store(&temp, A, B, PairingCapability::WriteFixture, true);
    let before = temp.snapshot();
    let expected = store
        .pairing_state(B)
        .unwrap()
        .unwrap()
        .active_record()
        .unwrap()
        .clone();
    for _ in 0..256 {
        assert_eq!(
            store
                .check_paired_peer(B, Generation(1), PIN_B, PROTOCOL)
                .unwrap(),
            Ok(expected.clone())
        );
    }
    assert_eq!(
        store
            .check_paired_peer(B, Generation(1), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Unsupported)
    );
    assert_eq!(
        store
            .open_paired(B, Generation(1), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Unsupported)
    );
    assert_eq!(
        store
            .check_paired_peer(B, Generation(2), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Denied)
    );
    assert_eq!(
        store
            .open_paired(B, Generation(2), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Denied)
    );
    assert_eq!(
        store
            .check_paired_peer(B, Generation(1), LeafPin([99; 32]), PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Denied)
    );
    assert_eq!(
        store
            .check_paired_peer([99; 32], Generation(1), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Denied)
    );
    let mut sessions = Vec::new();
    for _ in 0..64 {
        sessions.push(
            store
                .open_paired(B, Generation(1), PIN_B, PROTOCOL)
                .unwrap()
                .unwrap(),
        );
    }
    assert_eq!(
        store
            .open_paired(B, Generation(1), PIN_B, PROTOCOL)
            .unwrap(),
        Err(Outcome::Full)
    );
    assert_eq!(
        store
            .check_paired_peer(B, Generation(1), PIN_B, PROTOCOL)
            .unwrap(),
        Ok(expected)
    );
    assert_eq!(
        store
            .check_paired_peer(B, Generation(1), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Unsupported)
    );
    for session in sessions {
        assert!(store.close(session).unwrap());
    }
    assert_eq!(temp.snapshot(), before);
    assert!(store
        .resume_pairing(CLOCK, &BTreeMap::from([(B, Generation(2))]))
        .unwrap()
        .is_err());
    assert!(store
        .pairing_state(B)
        .unwrap()
        .unwrap()
        .active_record()
        .is_some());
    assert_eq!(
        store
            .check_paired_peer(B, Generation(1), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Denied)
    );
    assert_eq!(
        store
            .open_paired(B, Generation(1), PIN_B, PROTOCOL + 1)
            .unwrap(),
        Err(Outcome::Denied)
    );
}

#[test]
fn capture_handoff_preserves_pending_owner_and_exports_successive_planned_originals() {
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = fixture_store(&local_dir, A, B, PairingCapability::WriteFixture, true);
    let mut remote = fixture_store_at_generation(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        true,
        Generation(2),
    );
    let local_before = local_dir.snapshot();
    let first_script = Script::new(1901);
    let second_script = Script::new(1902);
    let base = Instant::now();
    let (owned, first_spec) = setup(&first_script, base, 60);
    let plan = BenchmarkPlan::new(
        owned.cohort().clone(),
        [first_script.original, second_script.original, 1903]
            .into_iter()
            .map(|original_id| PlannedAttempt {
                original_id,
                context: context(),
            })
            .collect(),
        Provenance {
            source_sha256: "ab".repeat(32),
            artifact_sha256: "cd".repeat(32),
            admission_sha256: "ef".repeat(32),
        },
    )
    .unwrap();
    let saved_token = RefCell::new(None);
    let first_calls = Cell::new(0);
    let mut first = OutboundAttempt::new(owned, first_spec.clone());
    assert!(catch_unwind(AssertUnwindSafe(|| {
        first.run_with_clock::<MemoryIo, _, _>(
            &local,
            |_, token, _, _| {
                first_calls.set(first_calls.get() + 1);
                *saved_token.borrow_mut() = Some(token.clone());
                panic!("synthetic pending original before capture handoff");
            },
            || base,
        )
    }))
    .is_err());
    assert_eq!(first_calls.get(), 1);
    let token = saved_token.into_inner().unwrap();
    let pending_evidence = first.terminal_evidence().unwrap().clone();
    assert_eq!(pending_evidence.observation(), None);
    let pending_rows = records(&first);
    assert_eq!(pending_rows.len(), 1);
    assert!(pending_rows[0].observation.is_none());
    assert!(pending_rows[0].elapsed_us.is_none());
    let pending_export = export(&plan, first.capture()).unwrap();
    assert_eq!(
        (
            pending_export.planned,
            pending_export.observed,
            pending_export.missing,
            pending_export.pending,
            pending_export.terminal
        ),
        (3, 1, 2, 1, 0),
    );

    let mut owned = first.into_capture();
    assert_eq!(export(&plan, &owned).unwrap(), pending_export);
    // This retained opaque token is still owned here, and its dispatch remains
    // consumed. Reconstructing a capture would produce ForeignAttempt instead.
    owned.revalidate_route(&token, base).unwrap();
    let replay_calls = Cell::new(0);
    assert!(matches!(
        owned.with_route(&token, base, |_, _| {
            replay_calls.set(replay_calls.get() + 1);
        }),
        Err(CaptureRouteError::AlreadyDispatched)
    ));
    assert_eq!(replay_calls.get(), 0);

    let mut duplicate = OutboundAttempt::new(owned, first_spec.clone());
    let duplicate_calls = Cell::new(0);
    let duplicate_failure = duplicate
        .run_with_clock::<MemoryIo, _, _>(
            &local,
            |_, _, _, _| {
                duplicate_calls.set(duplicate_calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || base,
        )
        .unwrap_err();
    assert!(
        matches!(duplicate_failure.cause(), AttemptError::Capture(error)
        if matches!(error.as_ref(), CaptureRouteError::Capture(CaptureError::DuplicateOriginalId)))
    );
    assert_eq!(duplicate_calls.get(), 0);
    assert_eq!(records(&duplicate), pending_rows);

    let mut owned = duplicate.into_capture();
    let next_at = base + Duration::from_millis(1);
    let mut second_spec = first_spec;
    second_spec.original_id = second_script.original;
    second_spec.local_offer = second_script.local_offer.clone();
    second_spec.route = owned.best_route(next_at).unwrap();
    let input = second_script.paired_response(&mut remote, Generation(2), Outcome::Value(0));
    let mut second = OutboundAttempt::new(owned, second_spec);
    let trace = Rc::new(RefCell::new(Trace::default()));
    let second_calls = Cell::new(0);
    let mut ready = second
        .run_with_clock(
            &local,
            |permit, token, _, _| {
                second_calls.set(second_calls.get() + 1);
                assert_eq!(token.run_id(), RUN);
                assert_eq!(token.original_id(), second_script.original);
                assert_eq!(token.context(), context());
                Ok(AuthenticatedStream::from_trusted_adapter(
                    MemoryIo::new(input, &trace),
                    token,
                    permit,
                    second_script.channel,
                    PIN_A,
                    PIN_B,
                ))
            },
            || next_at,
        )
        .unwrap();
    assert_eq!(second_calls.get(), 1);
    assert_eq!(trace.borrow().written, second_script.client_bytes());
    assert_eq!(
        ready.evidence().observation(),
        Some(ObservedOutcome::ReadyReported)
    );
    let after = records(&second);
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], pending_rows[0]);
    assert_ne!(after[1].attempt_id, after[0].attempt_id);
    assert_eq!(after[1].original, second_script.original);
    assert_eq!(
        second.terminal_evidence().unwrap().canonical_bytes(),
        ready.evidence().canonical_bytes(),
    );
    let completed_export = export(&plan, second.capture()).unwrap();
    assert_eq!(
        (
            completed_export.planned,
            completed_export.observed,
            completed_export.missing,
            completed_export.pending,
            completed_export.terminal
        ),
        (3, 2, 1, 1, 1),
    );
    assert_eq!(completed_export.provisional_oracle_passed, None);
    let owned = second.into_capture();
    assert_eq!(export(&plan, &owned).unwrap(), completed_export);
    assert_eq!(pending_evidence.observation(), None);
    ready.close();
    assert!(ready.is_closed());
    assert_eq!(trace.borrow().drops, 1);
    assert_eq!(local_dir.snapshot(), local_before);
    assert_eq!(remote.value().unwrap(), 0);
}

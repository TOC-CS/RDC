#![cfg(unix)]

//! Independent measured-selection to paired-outbound composition tests.
//! Authentication and clocks are synthetic trusted inputs; offers, session
//! frames, paired serving, and isolated durable authority use the real Core.
use fast_connect_gate::Scenario;
use rdc_connect_core::benchmark_evidence::{BenchmarkPlan, PlannedAttempt, Provenance};
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::DurableCore;
use rdc_connect_core::measured_route::{
    select_with_clock, SelectedRequest, SelectionPolicy, SelectionRequest,
};
use rdc_connect_core::offer_handshake::Role;
use rdc_connect_core::offer_wire::encode_offer;
use rdc_connect_core::outbound_attempt::{AttemptError, AuthenticatedStream, ConnectorError};
use rdc_connect_core::pairing::{
    self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, Capability as PairingCapability, CapabilitySet,
    ClockEpoch, Generation, InstallAuthority, InvitationKind, InvitationTerms, LeafPin,
    LocalOwnerApproval, LocalOwnerDecision, MonotonicTime, Nonce, OfferInvitation, TargetId,
};
use rdc_connect_core::request_controller::{ControllerError, OutboundSettings, RequestController};
use rdc_connect_core::request_timing::{PreRouteObservation, RequestLedger, TimingError};
use rdc_connect_core::route_capture::{AttemptContext, ConnectionCapture};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, NegotiatedSession, SessionOffer, REQUEST_LEN, RESPONSE_LEN,
};
use rdc_connect_core::session_stream::{DeadlineIo, SessionStream};
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Outcome, PeerId, PROTOCOL};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CohortKey, ObservedOutcome, RunMode, SecurityFlags,
};
use rdc_fc1_discovery::{
    ConfiguredPeer, ConfiguredPeerFallback, DnsSdMdnsProvider, ProviderError, ProviderOutput,
    ProviderRequest,
};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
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
                "rdc-measured-outbound-{}-{}",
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

struct Provider {
    clock: Rc<Cell<Instant>>,
    polls: Rc<Cell<usize>>,
    delay: Duration,
}

impl DnsSdMdnsProvider for Provider {
    fn synthetic_safe(&self) -> bool {
        true
    }
    fn poll(
        &mut self,
        _: &ProviderRequest,
        _: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        self.polls.set(self.polls.get() + 1);
        self.clock.set(self.clock.get() + self.delay);
        Err(ProviderError::Unavailable)
    }
}

fn cohort() -> CohortKey {
    CohortKey {
        run_id: RUN,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "independent-measured-outbound".into(),
        architecture: Architecture::Arm64,
        environment_sha256: "ab".repeat(32),
        mode: RunMode::Synthetic,
    }
}

fn context() -> AttemptContext {
    AttemptContext {
        peer_id: A,
        target_id: B,
        authority_generation: 1,
    }
}

fn ledger(epoch: Instant, ids: &[u128]) -> RequestLedger {
    ledger_with_source(epoch, ids, "11".repeat(32))
}

fn ledger_with_source(epoch: Instant, ids: &[u128], source_sha256: String) -> RequestLedger {
    RequestLedger::new(
        BenchmarkPlan::new(
            cohort(),
            ids.iter()
                .map(|&original_id| PlannedAttempt {
                    original_id,
                    context: context(),
                })
                .collect(),
            Provenance {
                source_sha256,
                artifact_sha256: "22".repeat(32),
                admission_sha256: "33".repeat(32),
            },
        )
        .unwrap(),
        epoch,
    )
}

fn capture(
    key: CohortKey,
    clock: &Rc<Cell<Instant>>,
    polls: &Rc<Cell<usize>>,
    delay: Duration,
) -> ConnectionCapture<Provider> {
    ConnectionCapture::new(
        Provider {
            clock: Rc::clone(clock),
            polls: Rc::clone(polls),
            delay,
        },
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("192.0.2.2", 4444, None, 60)])
            .unwrap(),
        key,
        4,
    )
    .unwrap()
}

fn selected(
    ledger: &mut RequestLedger,
    original: u128,
    started_at: Instant,
    clock: &Rc<Cell<Instant>>,
    polls: &Rc<Cell<usize>>,
    discovery_delay: Duration,
) -> SelectedRequest<Provider> {
    select_with_clock(
        ledger,
        capture(cohort(), clock, polls, discovery_delay),
        SelectionRequest {
            original_id: original,
            context: context(),
            started_at,
            deadline: started_at + Duration::from_secs(30),
            policy: SelectionPolicy::Refresh,
        },
        || clock.get(),
    )
    .unwrap()
}

fn settings(script: &Script) -> OutboundSettings {
    OutboundSettings {
        local_pin: PIN_A,
        remote_pin: PIN_B,
        local_offer: script.local_offer.clone(),
    }
}

fn timed_io(
    input: Vec<u8>,
    trace: &Rc<RefCell<Trace>>,
    clock: &Rc<Cell<Instant>>,
    completed_at: Instant,
) -> MemoryIo {
    let after_bytes = input.len();
    let mut io = MemoryIo::new(input, trace);
    io.read_clock = Some(ReadClock {
        after_bytes,
        clock: Rc::clone(clock),
        next: completed_at,
    });
    io
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn assert_pending(ledger: &RequestLedger, original: u128) {
    let records = ledger.raw_records();
    let record = records
        .iter()
        .find(|record| record.original_id == original)
        .unwrap();
    assert!(record.started_offset_us.is_some());
    assert!(record.elapsed_us.is_none());
    assert!(record.pre_route.is_none());
    assert!(record.bound.is_none());
}

fn assert_consumed(
    controller: &mut RequestController<Provider>,
    ledger: &mut RequestLedger,
    store: &DurableCore,
    at: Instant,
) {
    let exported = ledger.export().unwrap();
    let evidence = controller
        .attempt_evidence()
        .map(|evidence| evidence.canonical_bytes());
    let pre_route = controller
        .pre_route_evidence()
        .map(|evidence| evidence.canonical_bytes());
    let row_count = controller.capture().raw_records().len();
    let calls = Cell::new(0);
    let clocks = Cell::new(0);
    let failure = controller
        .run_with_clock::<MemoryIo, _, _>(
            ledger,
            store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || {
                clocks.set(clocks.get() + 1);
                at
            },
        )
        .expect_err("consumed selected request must not dispatch twice");
    assert!(matches!(failure.cause(), ControllerError::AlreadyRun));
    assert_eq!((calls.get(), clocks.get()), (0, 0));
    assert_eq!(ledger.export().unwrap(), exported);
    assert_eq!(controller.capture().raw_records().len(), row_count);
    assert_eq!(
        controller
            .attempt_evidence()
            .map(|evidence| evidence.canonical_bytes()),
        evidence
    );
    assert_eq!(
        controller
            .pre_route_evidence()
            .map(|evidence| evidence.canonical_bytes()),
        pre_route
    );
}

/// A durable read during an invalid handoff would permanently poison this store.
/// Restore the exact bytes before asking whether the held store remains usable.
struct StoreReadCanary {
    path: PathBuf,
    original: Vec<u8>,
}

impl StoreReadCanary {
    fn new(temp: &Temp) -> Self {
        let path = temp.0.join("state");
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"invalid isolated snapshot during forbidden read").unwrap();
        Self { path, original }
    }
}

impl Drop for StoreReadCanary {
    fn drop(&mut self) {
        fs::write(&self.path, &self.original).unwrap();
    }
}

#[test]
fn two_real_remote_reads_bind_full_queue_discovery_and_probe_intervals() {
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
    let before = local_dir.snapshot();
    let base = Instant::now();
    let mut requests = ledger(base, &[2101, 2102, 2103]);
    let plan = requests.plan_evidence();
    let clock = Rc::new(Cell::new(base));
    let polls = Rc::new(Cell::new(0));

    for (original, offset_ms) in [(2101_u128, 0_u64), (2102, 20)] {
        let script = Script::new(original);
        let input = script.paired_response(&mut remote, Generation(2), Outcome::Value(0));
        let start = base + Duration::from_millis(offset_ms);
        clock.set(start + Duration::from_millis(2));
        let selection = selected(
            &mut requests,
            original,
            start,
            &clock,
            &polls,
            Duration::from_millis(5),
        );
        assert_eq!(selection.selected_at, start + Duration::from_millis(7));
        assert!(selection.capture.raw_records().is_empty());
        let route_generation = selection.route.generation();
        let mut controller =
            RequestController::new(&requests, selection, settings(&script)).unwrap();
        assert_eq!(controller.plan_evidence(), &plan);
        let trace = Rc::new(RefCell::new(Trace::default()));
        let calls = Cell::new(0);
        let mut ready = controller
            .run_with_clock(
                &mut requests,
                &local,
                |permit, token, spec, deadline| {
                    calls.set(calls.get() + 1);
                    assert_eq!(token.original_id(), original);
                    assert_eq!(token.context(), context());
                    assert_eq!(spec.local_generation, Generation(1));
                    assert_eq!(deadline, permit.valid_until().min(spec.deadline));
                    Ok(AuthenticatedStream::from_trusted_adapter(
                        timed_io(input, &trace, &clock, start + Duration::from_millis(10)),
                        token,
                        permit,
                        script.channel,
                        PIN_A,
                        PIN_B,
                    ))
                },
                || clock.get(),
            )
            .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(trace.borrow().written, script.client_bytes());
        let evidence = ready.evidence();
        assert_eq!(evidence.original_id(), original);
        assert_eq!(evidence.context(), context());
        assert_eq!(evidence.probe_id(), Some(original.to_be_bytes()));
        assert_eq!(evidence.session_id(), Some(script.codec.id()));
        assert_eq!(evidence.decoded_outcome(), Some(Outcome::Value(0)));
        assert_eq!(evidence.observation(), Some(ObservedOutcome::ReadyReported));
        assert_eq!(evidence.elapsed_us(), Some(3_000));
        assert!(!evidence.independently_verified());
        assert_eq!(evidence.sha256_hex(), digest(&evidence.canonical_bytes()));
        assert_eq!(
            controller.attempt_evidence().unwrap().canonical_bytes(),
            evidence.canonical_bytes(),
        );
        assert!(controller.pre_route_evidence().is_none());
        let owned = controller.capture().raw_records();
        assert_eq!(owned.len(), 1);
        let records = requests.raw_records();
        let record = records
            .iter()
            .find(|record| record.original_id == original)
            .unwrap();
        assert_eq!(record.context, context());
        assert_eq!(record.started_offset_us, Some(offset_ms * 1_000));
        assert_eq!(record.elapsed_us, Some(10_000));
        assert!(record.pre_route.is_none());
        let bound = record.bound.as_ref().unwrap();
        assert_eq!(bound.original_id, original);
        assert_eq!(bound.route_generation, route_generation);
        assert_eq!(bound.attempt_id, owned[0].raw.attempt_id);
        assert_ne!(bound.attempt_id, 0);
        assert_eq!(
            bound.start_offset_us, 0,
            "each S2 selection has a fresh capture origin"
        );
        assert_eq!(bound.elapsed_us, Some(3_000));
        assert_eq!(bound.stage_intervals_us, owned[0].raw.stage_intervals_us);
        assert_eq!(bound.observation, owned[0].raw.observation);
        let observation = bound.observation.as_ref().unwrap();
        assert_eq!(observation.original_id, original);
        assert_eq!(observation.route_generation, route_generation);
        assert_eq!(observation.outcome, ObservedOutcome::ReadyReported);
        assert_eq!(observation.evidence_sha256, evidence.sha256_hex());
        assert_eq!(observation.flags, SecurityFlags::default());
        ready.close();
        assert!(ready.is_closed());
        assert_eq!(trace.borrow().drops, 1);
        assert_consumed(&mut controller, &mut requests, &local, clock.get());
    }
    assert_eq!(polls.get(), 2);
    let exported = requests.export().unwrap();
    assert_eq!(
        (exported.planned, exported.observed, exported.missing),
        (3, 2, 1)
    );
    assert_eq!((exported.pending, exported.terminal), (0, 2));
    assert_eq!(exported.provisional_oracle_passed, None);
    assert_eq!(exported.plan_sha256, plan.sha256);
    assert_eq!(exported.sha256, digest(&exported.bytes));
    let text = String::from_utf8(exported.bytes).unwrap();
    assert!(text.starts_with("RDCFCR1\nindependently_verified=false\nacceptance=none\n"));
    assert_eq!(requests.plan_evidence(), plan);
    assert_eq!(local.value().unwrap(), 0);
    assert_eq!(remote.value().unwrap(), 0);
    assert_eq!(local_dir.snapshot(), before);
}

#[derive(Clone, Copy, Debug)]
enum SelectionTamper {
    ForeignToken,
    OtherToken,
    UnknownOriginal,
    Context,
    ExactStart,
    TerminalToken,
    Cohort,
    OccupiedCapture,
    ReversedTime,
    ExpiredSelection,
    ZeroPin,
    WrongProfileTarget,
}

#[test]
fn constructor_rejects_mixed_tokens_exact_start_context_capture_and_settings() {
    let base = Instant::now();
    let start = base + Duration::from_nanos(1);
    let cases = [
        SelectionTamper::ForeignToken,
        SelectionTamper::OtherToken,
        SelectionTamper::UnknownOriginal,
        SelectionTamper::Context,
        SelectionTamper::ExactStart,
        SelectionTamper::TerminalToken,
        SelectionTamper::Cohort,
        SelectionTamper::OccupiedCapture,
        SelectionTamper::ReversedTime,
        SelectionTamper::ExpiredSelection,
        SelectionTamper::ZeroPin,
        SelectionTamper::WrongProfileTarget,
    ];
    for case in cases {
        let mut requests = ledger(base, &[2201, 2202]);
        let mut other_ledger = ledger(base, &[2201, 2202]);
        let clock = Rc::new(Cell::new(base + Duration::from_millis(5)));
        let polls = Rc::new(Cell::new(0));
        let mut selection = selected(&mut requests, 2201, start, &clock, &polls, Duration::ZERO);
        let mut config = settings(&Script::new(2201));
        match case {
            SelectionTamper::ForeignToken => {
                selection.token = other_ledger.begin(2201, context(), start).unwrap();
            }
            SelectionTamper::OtherToken => {
                selection.token = requests.begin(2202, context(), start).unwrap();
            }
            SelectionTamper::UnknownOriginal => selection.request.original_id = 999_999,
            SelectionTamper::Context => selection.request.context.authority_generation += 1,
            SelectionTamper::ExactStart => {
                // Both public offsets round up to one microsecond. Only the
                // stored exact Instant distinguishes this substituted start.
                selection.request.started_at += Duration::from_nanos(1);
            }
            SelectionTamper::TerminalToken => {
                requests
                    .finish_pre_route(
                        &selection.token,
                        clock.get(),
                        PreRouteObservation {
                            outcome: ObservedOutcome::Failed,
                            evidence_sha256: "44".repeat(32),
                            flags: SecurityFlags::default(),
                        },
                    )
                    .unwrap();
            }
            SelectionTamper::Cohort => {
                let mut wrong = cohort();
                wrong.run_id += 1;
                selection.capture = capture(wrong, &clock, &polls, Duration::ZERO);
            }
            SelectionTamper::OccupiedCapture => {
                selection
                    .capture
                    .begin(
                        999,
                        context(),
                        selection.route.clone(),
                        selection.selected_at,
                    )
                    .unwrap();
            }
            SelectionTamper::ReversedTime => selection.selected_at = base,
            SelectionTamper::ExpiredSelection => selection.selected_at = selection.request.deadline,
            SelectionTamper::ZeroPin => config.local_pin = LeafPin([0; 32]),
            SelectionTamper::WrongProfileTarget => config.local_offer.profile.target = B,
        }
        let before = requests.export().unwrap();
        let other_before = other_ledger.export().unwrap();
        let error = match RequestController::new(&requests, selection, config) {
            Ok(_) => panic!("accepted invalid selected request: {case:?}"),
            Err(error) => error,
        };
        match case {
            SelectionTamper::ForeignToken => {
                assert!(
                    matches!(error, ControllerError::Timing(ref e) if matches!(e.as_ref(), TimingError::ForeignToken))
                );
            }
            SelectionTamper::OtherToken
            | SelectionTamper::UnknownOriginal
            | SelectionTamper::Context
            | SelectionTamper::ExactStart => {
                assert!(
                    matches!(error, ControllerError::Timing(ref e) if matches!(e.as_ref(), TimingError::IdentityMismatch))
                );
            }
            SelectionTamper::TerminalToken => {
                assert!(
                    matches!(error, ControllerError::Timing(ref e) if matches!(e.as_ref(), TimingError::AlreadyTerminal))
                );
            }
            SelectionTamper::Cohort => assert!(matches!(error, ControllerError::CohortMismatch)),
            SelectionTamper::OccupiedCapture => {
                assert!(matches!(error, ControllerError::CaptureNotEmpty))
            }
            SelectionTamper::ReversedTime | SelectionTamper::ExpiredSelection => {
                assert!(matches!(error, ControllerError::InvalidSelection));
            }
            SelectionTamper::ZeroPin | SelectionTamper::WrongProfileTarget => {
                assert!(matches!(error, ControllerError::InvalidSettings));
            }
        }
        assert_eq!(requests.export().unwrap(), before);
        assert_eq!(other_ledger.export().unwrap(), other_before);
        assert_eq!(polls.get(), 1, "constructor must not poll the provider");
    }
}

#[test]
fn same_public_ledger_bytes_do_not_replace_private_token_ownership() {
    let temp = Temp::new();
    let store = fixture_store(&temp, A, B, PairingCapability::WriteFixture, true);
    let base = Instant::now();
    let mut requests = ledger(base, &[2251, 2252]);
    let mut foreign = ledger(base, &[2251, 2252]);
    let clock = Rc::new(Cell::new(base + Duration::from_millis(5)));
    let polls = Rc::new(Cell::new(0));
    let selection = selected(&mut requests, 2251, base, &clock, &polls, Duration::ZERO);
    foreign.begin(2251, context(), base).unwrap();
    assert_eq!(requests.export().unwrap(), foreign.export().unwrap());
    let mut controller =
        RequestController::new(&requests, selection, settings(&Script::new(2251))).unwrap();
    let before = requests.export().unwrap();
    let foreign_before = foreign.export().unwrap();
    let calls = Cell::new(0);
    let clocks = Cell::new(0);
    let canary = StoreReadCanary::new(&temp);
    let failure = controller
        .run_with_clock::<MemoryIo, _, _>(
            &mut foreign,
            &store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || {
                clocks.set(clocks.get() + 1);
                clock.get()
            },
        )
        .expect_err("foreign ledger must fail before callbacks and store reads");
    drop(canary);
    assert!(
        matches!(failure.cause(), ControllerError::Timing(e) if matches!(e.as_ref(), TimingError::ForeignToken))
    );
    assert!(!failure.terminal_recorded());
    assert_eq!((calls.get(), clocks.get()), (0, 0));
    assert_eq!(requests.export().unwrap(), before);
    assert_eq!(foreign.export().unwrap(), foreign_before);
    assert!(controller.capture().raw_records().is_empty());
    assert_eq!(
        store.value().unwrap(),
        0,
        "rejected handoff must not poison the durable store"
    );

    // Rejection must neither claim the foreign slot nor consume the genuine one.
    let failure = controller
        .run_with_clock::<MemoryIo, _, _>(
            &mut requests,
            &store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || clock.get(),
        )
        .expect_err("observed connector uncertainty is a terminal failure, never Ready");
    assert!(
        matches!(failure.cause(), ControllerError::Outbound(e) if matches!(e.cause(), AttemptError::Connector(ConnectorError::Uncertain)))
    );
    assert!(failure.terminal_recorded());
    assert_eq!(calls.get(), 1);
    assert_eq!(foreign.export().unwrap(), foreign_before);
}

#[test]
fn panic_claim_survives_cloned_token_reconstruction_and_distinct_request_progress() {
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = fixture_store(&local_dir, A, B, PairingCapability::WriteFixture, true);
    let mut remote = fixture_store(&remote_dir, B, A, PairingCapability::ReadFixture, true);
    let before = local_dir.snapshot();
    for panic_at_first_clock in [true, false] {
        let base = Instant::now();
        let mut requests = ledger(base, &[2301, 2302, 2303]);
        let clock = Rc::new(Cell::new(base + Duration::from_millis(5)));
        let polls = Rc::new(Cell::new(0));
        let selection = selected(&mut requests, 2301, base, &clock, &polls, Duration::ZERO);
        let saved_token = selection.token.clone();
        let saved_request = selection.request;
        let mut controller =
            RequestController::new(&requests, selection, settings(&Script::new(2301))).unwrap();
        let calls = Cell::new(0);
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = controller.run_with_clock::<MemoryIo, _, _>(
                &mut requests,
                &local,
                |_, _, _, _| {
                    calls.set(calls.get() + 1);
                    panic!("isolated connector panic");
                },
                || {
                    assert!(!panic_at_first_clock, "isolated first clock panic");
                    clock.get()
                },
            );
        }));
        assert!(panic.is_err());
        assert_eq!(calls.get(), usize::from(!panic_at_first_clock));
        assert_pending(&requests, 2301);
        assert_eq!(
            controller.capture().raw_records().len(),
            usize::from(!panic_at_first_clock)
        );
        assert!(controller
            .capture()
            .raw_records()
            .iter()
            .all(|row| row.raw.observation.is_none()));
        assert!(controller
            .attempt_evidence()
            .is_none_or(|e| e.observation().is_none()));
        assert!(controller.pre_route_evidence().is_none());
        let retained = controller.attempt_evidence().map(|e| e.canonical_bytes());
        assert_consumed(&mut controller, &mut requests, &local, clock.get());

        // All public selection fields can be reconstructed. The saved token
        // still names the real pending slot; its irreversible private claim
        // must reject this fresh-capture reconstruction before any callback.
        let mut throwaway = ledger(base, &[2301, 2302, 2303]);
        let mut reconstructed =
            selected(&mut throwaway, 2301, base, &clock, &polls, Duration::ZERO);
        reconstructed.token = saved_token;
        reconstructed.request = saved_request;
        let mut replay =
            RequestController::new(&requests, reconstructed, settings(&Script::new(2301))).unwrap();
        let pending_before = requests.export().unwrap();
        let replay_calls = Cell::new(0);
        let replay_clocks = Cell::new(0);
        let canary = StoreReadCanary::new(&local_dir);
        let failure = replay
            .run_with_clock::<MemoryIo, _, _>(
                &mut requests,
                &local,
                |_, _, _, _| {
                    replay_calls.set(replay_calls.get() + 1);
                    Err(ConnectorError::Uncertain)
                },
                || {
                    replay_clocks.set(replay_clocks.get() + 1);
                    clock.get()
                },
            )
            .expect_err("claimed original must not replay through a reconstructed selection");
        drop(canary);
        assert!(
            matches!(failure.cause(), ControllerError::Timing(e) if matches!(e.as_ref(), TimingError::DuplicateAttempt))
        );
        assert!(!failure.terminal_recorded());
        assert_eq!((replay_calls.get(), replay_clocks.get()), (0, 0));
        assert!(replay.capture().raw_records().is_empty());
        assert_eq!(requests.export().unwrap(), pending_before);
        assert_eq!(local.value().unwrap(), 0);

        let script = Script::new(2302);
        let input = script.paired_response(&mut remote, Generation(1), Outcome::Value(0));
        let start = base + Duration::from_millis(20);
        clock.set(start + Duration::from_millis(2));
        let selection = selected(
            &mut requests,
            2302,
            start,
            &clock,
            &polls,
            Duration::from_millis(5),
        );
        let mut next = RequestController::new(&requests, selection, settings(&script)).unwrap();
        let trace = Rc::new(RefCell::new(Trace::default()));
        let mut ready = next
            .run_with_clock(
                &mut requests,
                &local,
                |permit, token, _, _| {
                    Ok(AuthenticatedStream::from_trusted_adapter(
                        timed_io(input, &trace, &clock, start + Duration::from_millis(10)),
                        token,
                        permit,
                        script.channel,
                        PIN_A,
                        PIN_B,
                    ))
                },
                || clock.get(),
            )
            .unwrap();
        ready.close();
        assert_eq!(trace.borrow().drops, 1);
        assert_eq!(trace.borrow().written, script.client_bytes());
        assert_pending(&requests, 2301);
        assert_eq!(
            controller.attempt_evidence().map(|e| e.canonical_bytes()),
            retained
        );
        let exported = requests.export().unwrap();
        assert_eq!(
            (
                exported.planned,
                exported.observed,
                exported.pending,
                exported.terminal,
                exported.missing
            ),
            (3, 2, 1, 1, 1)
        );
        assert_eq!(exported.provisional_oracle_passed, None);
    }
    assert_eq!(local_dir.snapshot(), before);
    assert_eq!(remote.value().unwrap(), 0);
}

#[test]
fn pre_route_admission_failure_has_exact_evidence_and_remote_denial_stays_bound() {
    let base = Instant::now();
    let local_dir = Temp::new();
    let local = DurableCore::create(&local_dir.0, A, 128).unwrap();
    let before = local_dir.snapshot();
    let mut requests = ledger(base, &[2401, 2402, 2403]);
    let clock = Rc::new(Cell::new(base + Duration::from_millis(5)));
    let polls = Rc::new(Cell::new(0));
    let selection = selected(&mut requests, 2401, base, &clock, &polls, Duration::ZERO);
    let mut controller =
        RequestController::new(&requests, selection, settings(&Script::new(2401))).unwrap();
    let calls = Cell::new(0);
    let failure = controller
        .run_with_clock::<MemoryIo, _, _>(
            &mut requests,
            &local,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || clock.get(),
        )
        .expect_err("discovery cannot create local authority");
    assert!(
        matches!(failure.cause(), ControllerError::Outbound(e) if matches!(e.cause(), AttemptError::Admission(Outcome::Denied)))
    );
    assert!(failure.terminal_recorded());
    assert!(failure.finalization_error().is_none());
    assert_eq!(calls.get(), 0);
    assert!(controller.capture().raw_records().is_empty());
    let evidence = controller.pre_route_evidence().unwrap();
    assert_eq!(evidence.original_id(), 2401);
    assert_eq!(evidence.context(), context());
    assert_eq!(evidence.outcome(), ObservedOutcome::Failed);
    assert_eq!(evidence.sha256_hex(), digest(&evidence.canonical_bytes()));
    assert_eq!(
        failure.pre_route_evidence().unwrap().canonical_bytes(),
        evidence.canonical_bytes()
    );
    let records = requests.raw_records();
    assert_eq!(records[0].elapsed_us, Some(5_000));
    assert!(records[0].bound.is_none());
    let observed = records[0].pre_route.as_ref().unwrap();
    assert_eq!(observed.outcome, evidence.outcome());
    assert_eq!(observed.evidence_sha256, evidence.sha256_hex());
    assert_eq!(observed.flags, SecurityFlags::default());
    assert_eq!(local_dir.snapshot(), before);

    // Only the immutable plan provenance differs. Identical admission failure
    // must still produce a different full-request evidence commitment.
    let mut changed_plan = ledger_with_source(base, &[2401, 2402, 2403], "55".repeat(32));
    let selection = selected(
        &mut changed_plan,
        2401,
        base,
        &clock,
        &polls,
        Duration::ZERO,
    );
    let mut changed =
        RequestController::new(&changed_plan, selection, settings(&Script::new(2401))).unwrap();
    let failure = changed
        .run_with_clock::<MemoryIo, _, _>(
            &mut changed_plan,
            &local,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || clock.get(),
        )
        .expect_err("changed provenance cannot grant authority");
    assert!(failure.terminal_recorded());
    assert_eq!(calls.get(), 0);
    assert_ne!(
        changed.plan_evidence().sha256,
        controller.plan_evidence().sha256
    );
    assert_eq!(
        changed.attempt_evidence().unwrap().canonical_bytes(),
        controller.attempt_evidence().unwrap().canonical_bytes(),
    );
    assert_ne!(
        changed.pre_route_evidence().unwrap().canonical_bytes(),
        evidence.canonical_bytes()
    );
    assert_ne!(
        changed.pre_route_evidence().unwrap().sha256_hex(),
        evidence.sha256_hex()
    );

    let paired_dir = Temp::new();
    let remote_dir = Temp::new();
    let paired = fixture_store(&paired_dir, A, B, PairingCapability::ReadFixture, true);
    let mut remote = fixture_store(&remote_dir, B, A, PairingCapability::WriteFixture, true);
    let paired_before = paired_dir.snapshot();
    let script = Script::new(2402);
    let input = script.paired_response(&mut remote, Generation(1), Outcome::Denied);
    let start = base + Duration::from_millis(20);
    clock.set(start + Duration::from_millis(5));
    let selection = selected(&mut requests, 2402, start, &clock, &polls, Duration::ZERO);
    let mut denied = RequestController::new(&requests, selection, settings(&script)).unwrap();
    let trace = Rc::new(RefCell::new(Trace::default()));
    let failure = denied
        .run_with_clock(
            &mut requests,
            &paired,
            |permit, token, _, _| {
                Ok(AuthenticatedStream::from_trusted_adapter(
                    timed_io(input, &trace, &clock, start + Duration::from_millis(10)),
                    token,
                    permit,
                    script.channel,
                    PIN_A,
                    PIN_B,
                ))
            },
            || clock.get(),
        )
        .expect_err("local Read permission cannot override remote denial");
    assert!(
        matches!(failure.cause(), ControllerError::Outbound(e) if matches!(e.cause(), AttemptError::ProbeOutcome(Outcome::Denied)))
    );
    assert!(failure.terminal_recorded());
    assert!(failure.finalization_error().is_none());
    assert!(failure.pre_route_evidence().is_none());
    assert!(denied.pre_route_evidence().is_none());
    let evidence = denied.attempt_evidence().unwrap();
    assert_eq!(evidence.decoded_outcome(), Some(Outcome::Denied));
    assert_eq!(evidence.observation(), Some(ObservedOutcome::Failed));
    assert_eq!(
        failure.attempt_evidence().unwrap().canonical_bytes(),
        evidence.canonical_bytes()
    );
    let records = requests.raw_records();
    assert_eq!(records[1].elapsed_us, Some(10_000));
    assert!(records[1].pre_route.is_none());
    let raw = records[1].bound.as_ref().unwrap();
    assert_eq!(raw.original_id, script.original);
    assert_eq!(raw.elapsed_us, Some(5_000));
    assert_eq!(
        raw.observation.as_ref().unwrap().evidence_sha256,
        evidence.sha256_hex()
    );
    assert_eq!(
        raw.observation.as_ref().unwrap().outcome,
        ObservedOutcome::Failed
    );
    assert_eq!(trace.borrow().written, script.client_bytes());
    assert_eq!(trace.borrow().drops, 1);
    assert_eq!(paired_dir.snapshot(), paired_before);
    assert_eq!(remote.value().unwrap(), 0);

    let start = base + Duration::from_millis(40);
    clock.set(start + Duration::from_millis(5));
    let selection = selected(&mut requests, 2403, start, &clock, &polls, Duration::ZERO);
    clock.set(selection.request.deadline);
    let mut expired =
        RequestController::new(&requests, selection, settings(&Script::new(2403))).unwrap();
    let canary = StoreReadCanary::new(&local_dir);
    let failure = expired
        .run_with_clock::<MemoryIo, _, _>(
            &mut requests,
            &local,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || clock.get(),
        )
        .expect_err("observed deadline before inner work must settle only a timed out request");
    drop(canary);
    assert!(matches!(failure.cause(), ControllerError::Deadline));
    assert!(failure.terminal_recorded());
    assert!(failure.finalization_error().is_none());
    assert_eq!(calls.get(), 0);
    assert!(expired.capture().raw_records().is_empty());
    let evidence = expired.pre_route_evidence().unwrap();
    assert_eq!(evidence.original_id(), 2403);
    assert_eq!(evidence.context(), context());
    assert_eq!(evidence.outcome(), ObservedOutcome::TimedOut);
    assert_eq!(evidence.sha256_hex(), digest(&evidence.canonical_bytes()));
    let records = requests.raw_records();
    assert_eq!(records[2].elapsed_us, Some(30_000_000));
    assert!(records[2].bound.is_none());
    assert_eq!(
        records[2].pre_route.as_ref().unwrap().evidence_sha256,
        evidence.sha256_hex()
    );
    assert_eq!(
        local.value().unwrap(),
        0,
        "expired request cannot enter durable admission"
    );
    let exported = requests.export().unwrap();
    assert_eq!(
        (exported.pending, exported.terminal, exported.missing),
        (0, 3, 0)
    );
    assert_eq!(exported.provisional_oracle_passed, None);
}

#[derive(Clone, Copy, Debug)]
enum ClockFault {
    InnerRegression,
    OuterRegression,
    OuterDeadline,
}

#[test]
fn inner_and_outer_clock_faults_keep_full_request_pending_and_close_streams() {
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = fixture_store(&local_dir, A, B, PairingCapability::WriteFixture, true);
    let mut remote = fixture_store(&remote_dir, B, A, PairingCapability::ReadFixture, true);
    let before = local_dir.snapshot();
    for fault in [
        ClockFault::InnerRegression,
        ClockFault::OuterRegression,
        ClockFault::OuterDeadline,
    ] {
        let base = Instant::now();
        let mut requests = ledger(base, &[2501, 2502]);
        let clock = Rc::new(Cell::new(base + Duration::from_millis(5)));
        let polls = Rc::new(Cell::new(0));
        let mut selection = selected(&mut requests, 2501, base, &clock, &polls, Duration::ZERO);
        selection.request.deadline = base + Duration::from_millis(12);
        let script = Script::new(2501);
        let input = script.paired_response(&mut remote, Generation(1), Outcome::Value(0));
        let input_length = input.len();
        let mut controller =
            RequestController::new(&requests, selection, settings(&script)).unwrap();
        let trace = Rc::new(RefCell::new(Trace::default()));
        let after_response_samples = Cell::new(0);
        let response_at = base
            + Duration::from_millis(match fault {
                ClockFault::InnerRegression => 4,
                ClockFault::OuterRegression | ClockFault::OuterDeadline => 10,
            });
        let failure = controller
            .run_with_clock(
                &mut requests,
                &local,
                |permit, token, _, _| {
                    Ok(AuthenticatedStream::from_trusted_adapter(
                        timed_io(input, &trace, &clock, response_at),
                        token,
                        permit,
                        script.channel,
                        PIN_A,
                        PIN_B,
                    ))
                },
                || {
                    if trace.borrow().read_bytes >= input_length {
                        after_response_samples.set(after_response_samples.get() + 1);
                        // Exactly two qualified inner samples follow the real
                        // response. Fault only the next outer completion sample.
                        if after_response_samples.get() > 2 {
                            return base
                                + Duration::from_millis(match fault {
                                    ClockFault::InnerRegression => 4,
                                    ClockFault::OuterRegression => 9,
                                    ClockFault::OuterDeadline => 12,
                                });
                        }
                    }
                    clock.get()
                },
            )
            .expect_err("late or regressing full-request finalization must not return Ready");
        match fault {
            ClockFault::InnerRegression => assert!(matches!(
                failure.cause(), ControllerError::Outbound(e)
                    if matches!(e.cause(), AttemptError::ClockRegression)
            )),
            ClockFault::OuterRegression => {
                assert!(matches!(failure.cause(), ControllerError::ClockRegression))
            }
            ClockFault::OuterDeadline => {
                assert!(matches!(failure.cause(), ControllerError::Deadline))
            }
        }
        assert!(!failure.terminal_recorded());
        assert!(failure.pre_route_evidence().is_none());
        assert!(controller.pre_route_evidence().is_none());
        assert_pending(&requests, 2501);
        assert_eq!(trace.borrow().drops, 1);
        assert_eq!(trace.borrow().written, script.client_bytes());
        let raw = controller.capture().raw_records();
        assert_eq!(raw.len(), 1);
        let evidence = controller.attempt_evidence().unwrap();
        assert_eq!(evidence.decoded_outcome(), Some(Outcome::Value(0)));
        assert_eq!(
            failure.attempt_evidence().unwrap().canonical_bytes(),
            evidence.canonical_bytes()
        );
        match fault {
            ClockFault::InnerRegression => {
                assert!(raw[0].raw.elapsed_us.is_none());
                assert!(raw[0].raw.observation.is_none());
                assert!(evidence.observation().is_none());
            }
            ClockFault::OuterRegression | ClockFault::OuterDeadline => {
                assert!(
                    after_response_samples.get() >= 3,
                    "completion must use a fresh actual clock sample"
                );
                assert_eq!(raw[0].raw.elapsed_us, Some(5_000));
                let observation = raw[0].raw.observation.as_ref().unwrap();
                assert_eq!(observation.outcome, ObservedOutcome::ReadyReported);
                assert_eq!(observation.evidence_sha256, evidence.sha256_hex());
                assert_eq!(evidence.observation(), Some(ObservedOutcome::ReadyReported));
                // The inner observation remains truthful. It cannot be used
                // as a replacement for unresolved full-request completion.
            }
        }
        let exported = requests.export().unwrap();
        assert_eq!(
            (exported.pending, exported.terminal, exported.missing),
            (1, 0, 1)
        );
        assert_eq!(exported.provisional_oracle_passed, None);
        assert_consumed(&mut controller, &mut requests, &local, clock.get());
    }
    assert_eq!(local_dir.snapshot(), before);
    assert_eq!(remote.value().unwrap(), 0);
}

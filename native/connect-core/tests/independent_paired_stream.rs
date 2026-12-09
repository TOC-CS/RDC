#![cfg(unix)]

//! Independent paired-serving contract. Authentication, fresh channel binding,
//! owner consent, and remote durability are synthetic trusted inputs here.
//! The in-memory stream exercises the real handshake and frame codecs without
//! network I/O. Durable authority and operation receipts use the existing store.
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::wire::exchange::DurableExchangeError;
use rdc_connect_core::durable::DurableCore;
use rdc_connect_core::offer_handshake::Role;
use rdc_connect_core::offer_wire::encode_offer;
use rdc_connect_core::pairing::{
    self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, Capability as PairingCapability, CapabilitySet,
    ClockEpoch, Generation, InstallAuthority, InvitationKind, InvitationTerms, LeafPin,
    LocalOwnerApproval, LocalOwnerDecision, MonotonicTime, Nonce, OfferInvitation, TargetId,
};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, NegotiatedSession, SessionOffer, REQUEST_LEN, RESPONSE_LEN,
};
use rdc_connect_core::session_stream::{DeadlineIo, SessionStream, StreamError};
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Capability, Outcome, PeerId, PROTOCOL};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::{self, DirBuilder},
    io::{self, Cursor, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

const A: PeerId = [11; 32];
const B: PeerId = [22; 32];
const PIN_A: LeafPin = LeafPin([31; 32]);
const PIN_B: LeafPin = LeafPin([32; 32]);
const CLOCK: ClockEpoch = ClockEpoch([81; 32]);
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Temp(PathBuf, u64, u64);

impl Temp {
    fn new() -> Self {
        let base = std::env::temp_dir().canonicalize().unwrap();
        for _ in 0..256 {
            let path = base.join(format!(
                "rdc-paired-stream-{}-{}",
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

fn fixture_capabilities(write: bool) -> CapabilitySet {
    let mut capabilities = CapabilitySet::empty();
    capabilities.insert(PairingCapability::ReadFixture);
    if write {
        capabilities.insert(PairingCapability::WriteFixture);
    }
    capabilities
}

fn local_commit(
    store: &mut DurableCore,
    local: PeerId,
    peer: PeerId,
    generation: Generation,
    nonce: u8,
    write: bool,
) -> InstallAuthority {
    let terms = InvitationTerms {
        nonce: Nonce([nonce; 32]),
        local_leaf_pin: pin(local),
        remote_peer: pairing::PeerId(peer),
        remote_leaf_pin: pin(peer),
        target: TargetId(local),
        generation,
        capabilities: fixture_capabilities(write),
        expires_at: MonotonicTime(1_000),
        clock_epoch: CLOCK,
    };
    let invitation_id = terms.invitation_id(pairing::PeerId(local));
    let claims = terms.transcript_claims(pairing::PeerId(local));
    let digest = claims.digest();
    let capabilities = terms.capabilities;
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
    let progress = store
        .pairing_handle(
            peer,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(at + 2),
            },
        )
        .unwrap()
        .unwrap();
    match progress.local_change {
        Some(AuthorityAction::Install(install)) => *install,
        other => panic!("expected exact local install: {other:?}"),
    }
}

fn acknowledge(store: &mut DurableCore, peer: PeerId, install: &InstallAuthority) {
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

fn paired_store(temp: &Temp, local: PeerId, peer: PeerId, write: bool) -> DurableCore {
    let mut store = DurableCore::create(&temp.0, local, 128).unwrap();
    store
        .configure_pairing(peer, pin(local), CLOCK)
        .unwrap()
        .unwrap();
    let install = local_commit(&mut store, local, peer, Generation(1), 91, write);
    acknowledge(&mut store, peer, &install);
    store
}

fn offer(peer: PeerId, nonce: u8) -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [nonce; 32],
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Meter {
    read_calls: usize,
    read_bytes: usize,
    write_calls: usize,
    write_bytes: usize,
    flushes: usize,
    deadline_checks: usize,
}

#[derive(Default)]
struct Trace {
    meter: Meter,
    written: Vec<u8>,
    fail_writes: bool,
    expire_on_check: Option<usize>,
    drops: usize,
    unlocked_io_store: Option<Rc<std::sync::Mutex<DurableCore>>>,
}

struct MemoryIo {
    input: Cursor<Vec<u8>>,
    trace: Rc<RefCell<Trace>>,
}

impl Read for MemoryIo {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if let Some(store) = &self.trace.borrow().unlocked_io_store {
            assert!(store.try_lock().is_ok(), "store locked during network read");
        }
        let count = self.input.read(bytes)?;
        let mut trace = self.trace.borrow_mut();
        trace.meter.read_calls += 1;
        trace.meter.read_bytes += count;
        Ok(count)
    }
}

impl Write for MemoryIo {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut trace = self.trace.borrow_mut();
        if let Some(store) = &trace.unlocked_io_store {
            assert!(
                store.try_lock().is_ok(),
                "store locked during network write"
            );
        }
        trace.meter.write_calls += 1;
        if trace.fail_writes {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        trace.written.extend_from_slice(bytes);
        trace.meter.write_bytes += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(store) = &self.trace.borrow().unlocked_io_store {
            assert!(
                store.try_lock().is_ok(),
                "store locked during network flush"
            );
        }
        self.trace.borrow_mut().meter.flushes += 1;
        Ok(())
    }
}

impl DeadlineIo for MemoryIo {
    fn check_deadline(&mut self) -> io::Result<()> {
        let mut trace = self.trace.borrow_mut();
        trace.meter.deadline_checks += 1;
        if trace
            .expire_on_check
            .is_some_and(|at| trace.meter.deadline_checks >= at)
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

impl Drop for MemoryIo {
    fn drop(&mut self) {
        self.trace.borrow_mut().drops += 1;
    }
}

struct Endpoint {
    stream: SessionStream<MemoryIo>,
    codec: NegotiatedSession,
    incoming: Direction,
    requests: Vec<[u8; REQUEST_LEN]>,
    trace: Rc<RefCell<Trace>>,
    response_offset: usize,
}

impl Endpoint {
    fn new(role: Role, salt: u8, operations: Vec<(u8, Kind)>) -> Self {
        let channel = ChannelContext {
            initiator: A,
            responder: B,
            initiator_target: A,
            responder_target: B,
            binding: [salt; 32],
        };
        let initiator = offer(A, salt + 40);
        let responder = offer(B, salt + 80);
        let codec = NegotiatedSession::negotiate(channel, &initiator, &responder).unwrap();
        let (local, remote, peer, target, incoming, confirmation) = match role {
            Role::Initiator => (
                &initiator,
                &responder,
                B,
                A,
                Direction::ResponderToInitiator,
                b"SCR1",
            ),
            Role::Responder => (
                &responder,
                &initiator,
                A,
                B,
                Direction::InitiatorToResponder,
                b"SCI1",
            ),
        };
        let remote_wire = encode_offer(remote, peer, peer).unwrap();
        let mut input = Vec::new();
        input.extend_from_slice(&(remote_wire.len() as u16).to_be_bytes());
        input.extend_from_slice(&remote_wire);
        input.extend_from_slice(confirmation);
        input.extend_from_slice(&codec.id());
        let mut requests = Vec::new();
        for (id, kind) in operations {
            let request = codec
                .encode_request(incoming, &encode(peer, target, [id; 16], kind))
                .unwrap();
            input.extend_from_slice(&request);
            requests.push(request);
        }
        let trace = Rc::new(RefCell::new(Trace::default()));
        let stream = SessionStream::establish(
            MemoryIo {
                input: Cursor::new(input),
                trace: Rc::clone(&trace),
            },
            role,
            channel,
            local,
        )
        .unwrap();
        assert_eq!(stream.session_id().unwrap(), codec.id());
        let response_offset = trace.borrow().written.len();
        Self {
            stream,
            codec,
            incoming,
            requests,
            trace,
            response_offset,
        }
    }

    fn response(&self, index: usize) -> Outcome {
        let start = self.response_offset + index * RESPONSE_LEN;
        self.codec
            .decode_response(
                self.incoming,
                &self.requests[index],
                &self.trace.borrow().written[start..start + RESPONSE_LEN],
            )
            .unwrap()
    }

    fn meter(&self) -> Meter {
        self.trace.borrow().meter.clone()
    }

    fn assert_closed(&mut self, store: &mut DurableCore) {
        assert!(self.stream.is_closed());
        assert_eq!(self.stream.session_id(), Err(StreamError::Closed));
        assert_eq!(self.trace.borrow().drops, 1);
        let before = self.meter();
        assert_eq!(self.stream.serve_one(store), Err(StreamError::Closed));
        assert_eq!(
            self.stream
                .serve_one_paired(store, Generation(99), LeafPin([99; 32])),
            Err(StreamError::Closed)
        );
        assert_eq!(self.meter(), before);
        assert_eq!(self.trace.borrow().drops, 1);
    }
}

fn admission_denied() -> StreamError {
    StreamError::Durable(DurableExchangeError::Admission(Outcome::Denied))
}

fn assert_authority_mismatch(result: Result<(), StreamError>) {
    assert_eq!(result, Err(StreamError::AuthorityMismatch));
}

#[test]
fn paired_serving_in_both_directions_preserves_receipts_and_closes_each_local_handle() {
    for (role, local, peer) in [(Role::Initiator, A, B), (Role::Responder, B, A)] {
        let temp = Temp::new();
        let mut store = paired_store(&temp, local, peer, true);
        let mut operations = vec![(1, Kind::Write(41)), (2, Kind::Read), (1, Kind::Recover)];
        // Core permits only 64 concurrent sessions. The 65th serve must still
        // work because every request closes its own paired durable handle.
        for original in 3..65 {
            operations.push((original, Kind::Read));
        }
        let mut endpoint = Endpoint::new(role, 1, operations);
        // Retain all distinct operation receipts for this 65-request test.
        // Other fixtures retain their original bounded 16-entry capacity.
        let host = recovery_wire_host_with_entries(65);
        resource_bind(&mut endpoint, host.clone());
        for index in 0..65 {
            endpoint
                .stream
                .serve_one_paired(&mut store, Generation(1), pin(peer))
                .unwrap();
            assert_eq!(endpoint.response(index), Outcome::Value(41));
            assert_eq!(host.snapshot().unwrap().active, 0);
        }
        assert_eq!(store.value().unwrap(), 41);
        assert!(!endpoint.stream.is_closed());
        endpoint.stream.close();
        endpoint.assert_closed(&mut store);
    }
}

#[test]
fn wrong_pin_generation_and_local_only_pairing_do_not_admit_an_operation() {
    for case in ["wrong pin", "wrong generation", "local only"] {
        let temp = Temp::new();
        let mut store = if case == "local only" {
            let mut store = DurableCore::create(&temp.0, B, 128).unwrap();
            store.configure_pairing(A, PIN_B, CLOCK).unwrap().unwrap();
            local_commit(&mut store, B, A, Generation(1), 91, true);
            store
        } else {
            paired_store(&temp, B, A, true)
        };
        let mut endpoint = Endpoint::new(Role::Responder, 2, vec![(1, Kind::Write(99))]);
        resource_bind(&mut endpoint, resource_host(true));
        let generation = if case == "wrong generation" {
            Generation(2)
        } else {
            Generation(1)
        };
        let remote_pin = if case == "wrong pin" { PIN_B } else { PIN_A };
        let before = temp.snapshot();
        assert_eq!(
            endpoint
                .stream
                .serve_one_paired(&mut store, generation, remote_pin),
            Err(admission_denied()),
            "{case}"
        );
        assert_eq!(store.value().unwrap(), 0);
        assert_eq!(temp.snapshot(), before);
        assert_eq!(
            endpoint.trace.borrow().written.len(),
            endpoint.response_offset
        );
        endpoint.assert_closed(&mut store);
    }
}

#[test]
fn bound_paired_stream_rejects_generation_pin_and_legacy_switches_before_io() {
    for case in ["generation", "pin", "legacy"] {
        let temp = Temp::new();
        let mut store = paired_store(&temp, B, A, true);
        let mut endpoint = Endpoint::new(
            Role::Responder,
            3,
            vec![(1, Kind::Read), (2, Kind::Write(99))],
        );
        resource_bind(&mut endpoint, resource_host(true));
        endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .unwrap();
        assert_eq!(endpoint.response(0), Outcome::Value(0));
        let io_before = endpoint.meter();
        let state_before = temp.snapshot();
        let result = match case {
            "generation" => endpoint
                .stream
                .serve_one_paired(&mut store, Generation(2), PIN_A),
            "pin" => endpoint
                .stream
                .serve_one_paired(&mut store, Generation(1), PIN_B),
            "legacy" => endpoint.stream.serve_one(&mut store),
            _ => unreachable!(),
        };
        assert_authority_mismatch(result);
        assert_eq!(endpoint.meter(), io_before, "{case} performed I/O");
        assert_eq!(temp.snapshot(), state_before);
        assert_eq!(store.value().unwrap(), 0);
        endpoint.assert_closed(&mut store);
    }
}

#[test]
fn legacy_serving_remains_usable_but_cannot_upgrade_the_same_stream() {
    let temp = Temp::new();
    let mut store = DurableCore::create(&temp.0, B, 128).unwrap();
    assert!(store.enroll(A).unwrap());
    assert!(store.grant(A, Capability::ReadFixture).unwrap());
    assert!(store.grant(A, Capability::WriteFixture).unwrap());
    let mut endpoint = Endpoint::new(
        Role::Responder,
        4,
        vec![(1, Kind::Read), (2, Kind::Write(7)), (3, Kind::Write(99))],
    );
    endpoint.stream.serve_one(&mut store).unwrap();
    endpoint.stream.serve_one(&mut store).unwrap();
    assert_eq!(endpoint.response(0), Outcome::Value(0));
    assert_eq!(endpoint.response(1), Outcome::Value(7));
    let io_before = endpoint.meter();
    let state_before = temp.snapshot();
    assert_authority_mismatch(
        endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
    );
    assert_eq!(endpoint.meter(), io_before);
    assert_eq!(temp.snapshot(), state_before);
    assert_eq!(store.value().unwrap(), 7);
    endpoint.assert_closed(&mut store);
}

#[test]
fn paired_serve_does_not_turn_negotiated_capabilities_into_owner_grants() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, false);
    let mut endpoint = Endpoint::new(
        Role::Responder,
        5,
        vec![(1, Kind::Write(99)), (2, Kind::Read)],
    );
    resource_bind(&mut endpoint, resource_host(true));
    endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(endpoint.response(0), Outcome::Denied);
    assert_eq!(endpoint.response(1), Outcome::Value(0));
    assert_eq!(store.value().unwrap(), 0);
    assert!(!store.grant(A, Capability::WriteFixture).unwrap());

    let mut legacy = Endpoint::new(Role::Responder, 6, vec![(3, Kind::Read)]);
    assert_eq!(legacy.stream.serve_one(&mut store), Err(admission_denied()));
    legacy.assert_closed(&mut store);
}

#[test]
fn revocation_and_regrant_do_not_replace_the_streams_frozen_generation() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut old = Endpoint::new(
        Role::Responder,
        7,
        vec![(1, Kind::Read), (2, Kind::Write(99))],
    );
    let host = resource_host(true);
    resource_bind(&mut old, host.clone());
    old.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    store
        .pairing_handle(
            A,
            PairingAction::Revoke {
                generation: Generation(1),
            },
        )
        .unwrap()
        .unwrap();
    let install = local_commit(&mut store, B, A, Generation(2), 92, true);
    acknowledge(&mut store, A, &install);
    let before = temp.snapshot();
    assert_eq!(
        old.stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(admission_denied())
    );
    assert_eq!(temp.snapshot(), before);
    assert_eq!(store.value().unwrap(), 0);
    old.assert_closed(&mut store);

    let mut fresh = Endpoint::new(Role::Responder, 8, vec![(3, Kind::Write(17))]);
    resource_bind(&mut fresh, host.clone());
    assert_ne!(fresh.stream.session_id().unwrap(), old.codec.id());
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(2), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(0), Outcome::Value(17));
    assert_eq!(store.value().unwrap(), 17);
}

#[test]
fn reopened_store_requires_explicit_resume_before_a_fresh_paired_stream() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut old = Endpoint::new(
        Role::Responder,
        9,
        vec![(1, Kind::Read), (2, Kind::Write(99))],
    );
    let host = resource_host(true);
    resource_bind(&mut old, host.clone());
    old.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    drop(store);
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    let before = temp.snapshot();
    assert_eq!(
        old.stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(admission_denied())
    );
    assert_eq!(temp.snapshot(), before);
    old.assert_closed(&mut store);
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    old.assert_closed(&mut store);
    let mut fresh = Endpoint::new(Role::Responder, 10, vec![(3, Kind::Read)]);
    resource_bind(&mut fresh, host.clone());
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(0), Outcome::Value(0));
}

#[test]
fn paired_response_failure_preserves_the_original_commit_for_explicit_recovery() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut failed = Endpoint::new(Role::Responder, 11, vec![(1, Kind::Write(41))]);
    let host = recovery_wire_host();
    resource_bind(&mut failed, host.clone());
    failed.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        failed
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    assert_eq!(store.value().unwrap(), 41);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    failed.assert_closed(&mut store);
    drop(store);
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let mut fresh = Endpoint::new(
        Role::Responder,
        12,
        vec![(1, Kind::Recover), (2, Kind::Write(17)), (1, Kind::Recover)],
    );
    resource_bind(&mut fresh, host.clone());
    fresh
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    let before_recovery = temp.snapshot();
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(0), Outcome::Value(41));
    assert_eq!(store.value().unwrap(), 41);
    assert_eq!(temp.snapshot(), before_recovery);
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    assert_eq!(host.snapshot().unwrap().active, 0);
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(1), Outcome::Value(17));
    let before_repeat = temp.snapshot();
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(2), Outcome::Value(41));
    assert_eq!(store.value().unwrap(), 17);
    assert_eq!(temp.snapshot(), before_repeat);
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn paired_predispatch_deadline_failure_closes_without_a_fixture_effect() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 13, vec![(1, Kind::Write(99))]);
    resource_bind(&mut endpoint, resource_host(true));
    // The shared serve path checks before/after reading, after decoding, and
    // once after durable admission but before dispatch. Fail at that last check.
    let fail_at = endpoint.meter().deadline_checks + 4;
    endpoint.trace.borrow_mut().expire_on_check = Some(fail_at);
    let before = temp.snapshot();
    assert_eq!(
        endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::TimedOut))
    );
    assert_eq!(store.value().unwrap(), 0);
    assert_eq!(temp.snapshot(), before);
    assert_eq!(
        endpoint.trace.borrow().written.len(),
        endpoint.response_offset
    );
    endpoint.assert_closed(&mut store);
}

#[test]
fn shared_paired_store_is_unlocked_during_transport_and_preserves_receipts() {
    let temp = Temp::new();
    let store = Rc::new(std::sync::Mutex::new(paired_store(&temp, B, A, true)));
    let mut endpoint = Endpoint::new(
        Role::Responder,
        14,
        vec![(1, Kind::Write(83)), (1, Kind::Recover)],
    );
    resource_bind(&mut endpoint, recovery_wire_host());
    endpoint.trace.borrow_mut().unlocked_io_store = Some(Rc::clone(&store));
    endpoint
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(endpoint.response(0), Outcome::Value(83));
    endpoint
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(endpoint.response(1), Outcome::Value(83));
    assert_eq!(store.lock().unwrap().value().unwrap(), 83);
}

#[test]
fn shared_paired_store_contention_fails_closed_without_dispatch() {
    let temp = Temp::new();
    let store = std::sync::Mutex::new(paired_store(&temp, B, A, true));
    let mut endpoint = Endpoint::new(Role::Responder, 15, vec![(1, Kind::Write(99))]);
    resource_bind(&mut endpoint, resource_host(true));
    let guard = store.lock().unwrap();
    let before = temp.snapshot();
    assert_eq!(
        endpoint
            .stream
            .serve_one_paired_shared(&store, Generation(1), PIN_A),
        Err(StreamError::Durable(DurableExchangeError::Store(
            rdc_connect_core::durable::StoreError::Busy
        )))
    );
    assert!(endpoint.stream.is_closed());
    assert_eq!(guard.value().unwrap(), 0);
    assert_eq!(temp.snapshot(), before);
    assert_eq!(
        endpoint.trace.borrow().written.len(),
        endpoint.response_offset
    );
}

#[test]
fn shared_paired_poisoned_store_refuses_without_effect_or_response() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::Mutex;
    let temp = Temp::new();
    let store = Mutex::new(paired_store(&temp, B, A, true));
    let before = temp.snapshot();
    assert!(catch_unwind(AssertUnwindSafe(|| {
        let _guard = store.lock().unwrap();
        panic!("disposable fixture poison");
    }))
    .is_err());
    assert!(store.is_poisoned());
    let mut endpoint = Endpoint::new(Role::Responder, 16, vec![(1, Kind::Write(99))]);
    resource_bind(&mut endpoint, resource_host(true));
    assert_eq!(
        endpoint
            .stream
            .serve_one_paired_shared(&store, Generation(1), PIN_A),
        Err(StreamError::Durable(DurableExchangeError::Store(
            rdc_connect_core::durable::StoreError::Poisoned
        )))
    );
    assert!(endpoint.stream.is_closed());
    assert_eq!(temp.snapshot(), before);
    assert_eq!(
        endpoint.trace.borrow().written.len(),
        endpoint.response_offset
    );
    assert!(store.is_poisoned());
    let guard = match store.lock() {
        Err(poisoned) => poisoned.into_inner(),
        Ok(_) => panic!("unexpected poison clearance"),
    };
    assert_eq!(guard.value().unwrap(), 0);
}

#[test]
fn shared_paired_lost_response_recovers_original_after_reopen_without_reapplying() {
    let temp = Temp::new();
    let store = Rc::new(std::sync::Mutex::new(paired_store(&temp, B, A, true)));
    let mut lost = Endpoint::new(Role::Responder, 17, vec![(1, Kind::Write(41))]);
    let host = recovery_wire_host();
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().unlocked_io_store = Some(Rc::clone(&store));
    lost.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        lost.stream
            .serve_one_paired_shared(&store, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    assert!(lost.stream.is_closed());
    assert_eq!(store.lock().unwrap().value().unwrap(), 41);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    assert_eq!(lost.trace.borrow().written.len(), lost.response_offset);
    drop(lost);
    drop(store);
    let mut reopened = DurableCore::open(&temp.0, B).unwrap();
    reopened
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let store = Rc::new(std::sync::Mutex::new(reopened));
    let mut fresh = Endpoint::new(
        Role::Responder,
        18,
        vec![(1, Kind::Recover), (2, Kind::Write(17)), (1, Kind::Recover)],
    );
    resource_bind(&mut fresh, host.clone());
    fresh
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    fresh.trace.borrow_mut().unlocked_io_store = Some(Rc::clone(&store));
    let before_recovery = temp.snapshot();
    fresh
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(0), Outcome::Value(41));
    assert_eq!(store.lock().unwrap().value().unwrap(), 41);
    assert_eq!(temp.snapshot(), before_recovery);
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    assert_eq!(host.snapshot().unwrap().active, 0);
    fresh
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(1), Outcome::Value(17));
    let before_repeat = temp.snapshot();
    fresh
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(2), Outcome::Value(41));
    assert_eq!(store.lock().unwrap().value().unwrap(), 17);
    assert_eq!(temp.snapshot(), before_repeat);
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn shared_paired_revoked_generation_retires_without_new_dispatch() {
    let temp = Temp::new();
    let store = Rc::new(std::sync::Mutex::new(paired_store(&temp, B, A, true)));
    let mut endpoint = Endpoint::new(
        Role::Responder,
        19,
        vec![(1, Kind::Read), (2, Kind::Write(99))],
    );
    resource_bind(&mut endpoint, resource_host(true));
    endpoint.trace.borrow_mut().unlocked_io_store = Some(Rc::clone(&store));
    endpoint
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(endpoint.response(0), Outcome::Value(0));
    store
        .lock()
        .unwrap()
        .pairing_handle(
            A,
            PairingAction::Revoke {
                generation: Generation(1),
            },
        )
        .unwrap()
        .unwrap();
    let before = temp.snapshot();
    let before_len = endpoint.trace.borrow().written.len();
    assert_eq!(
        endpoint
            .stream
            .serve_one_paired_shared(&store, Generation(1), PIN_A),
        Err(admission_denied())
    );
    assert!(endpoint.stream.is_closed());
    assert_eq!(store.lock().unwrap().value().unwrap(), 0);
    assert_eq!(temp.snapshot(), before);
    assert_eq!(endpoint.trace.borrow().written.len(), before_len);
}

#[test]
fn resource_unbound_paired_write_must_not_change_durable_value() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 12, vec![(7, Kind::Write(91))]);
    let before = store.value().unwrap();
    let meter = endpoint.meter();
    let result = endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A);
    assert_eq!(
        store.value().unwrap(),
        before,
        "unbound paired ingress executed a durable write"
    );
    assert_eq!(endpoint.meter().read_bytes, meter.read_bytes);
    assert_eq!(endpoint.meter().write_bytes, meter.write_bytes);
    assert!(result.is_err());
}

fn resource_host(
    valid: bool,
) -> std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission> {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let r = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let cfg = AdmissionConfig {
        max_entries: 16,
        max_targets: 4,
        max_sessions: 4,
        per_target_capacity: r,
        host_capacity: r,
        hub_capacity: r,
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30),
        max_operation_lifetime: Duration::from_secs(30),
        busy_retry_after: Duration::from_millis(10),
        max_retry_after: Duration::from_millis(80),
    };
    let h = HostAdmission::shared(cfg).unwrap();
    let now = Instant::now();
    if valid {
        h.update_telemetry(
            TelemetrySample::calibrated(
                1,
                now + Duration::from_secs(30),
                r,
                r,
                MeasuredCpu::from_per_mille(100),
                None,
            ),
            now,
        )
        .unwrap();
    }
    h
}
fn resource_bind(
    endpoint: &mut Endpoint,
    h: std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission>,
) {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    endpoint
        .stream
        .bind_inbound_admission(
            h,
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
            Instant::now() + Duration::from_secs(20),
        )
        .unwrap();
}
#[test]
fn resource_admitted_paired_write_commits_once_and_releases() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 13, vec![(7, Kind::Write(91))]);
    let h = resource_host(true);
    resource_bind(&mut endpoint, h.clone());
    endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(endpoint.response(0), Outcome::Value(91));
    assert_eq!(h.snapshot().unwrap().active, 0);
}
#[test]
fn resource_missing_telemetry_never_dispatches_durable_write() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 14, vec![(7, Kind::Write(91))]);
    let h = resource_host(false);
    resource_bind(&mut endpoint, h.clone());
    let before = endpoint.meter();
    assert!(endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(store.value().unwrap(), 0);
    assert_eq!(endpoint.meter().write_bytes, before.write_bytes);
    assert_eq!(h.snapshot().unwrap().active, 0);
    assert!(endpoint.stream.is_closed());
}
#[test]
fn resource_lost_response_retains_inbound_ownership() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 15, vec![(7, Kind::Write(91))]);
    let h = resource_host(true);
    resource_bind(&mut endpoint, h.clone());
    endpoint.trace.borrow_mut().fail_writes = true;
    assert!(endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(h.snapshot().unwrap().uncertain, 1);
}
#[test]
fn resource_shared_inbound_is_also_guarded() {
    let temp = Temp::new();
    let store = std::sync::Mutex::new(paired_store(&temp, B, A, true));
    let mut endpoint = Endpoint::new(Role::Responder, 16, vec![(7, Kind::Write(91))]);
    let h = resource_host(false);
    resource_bind(&mut endpoint, h.clone());
    assert!(endpoint
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(store.lock().unwrap().value().unwrap(), 0);
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn resource_lost_response_receipt_lookup_does_not_release_or_replay() {
    use rdc_connect_core::runtime_admission::*;
    use sha2::{Digest, Sha256};
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 17, vec![(7, Kind::Write(91))]);
    let h = resource_host(true);
    let session = endpoint.stream.session_id().unwrap();
    resource_bind(&mut endpoint, h.clone());
    endpoint.trace.borrow_mut().fail_writes = true;
    assert!(endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    let target =
        AuthenticatedTarget::from_authenticated_parts([42; 32], B, session, [43; 32], 1).unwrap();
    let original = OriginalOperation::from_authenticated_parts(
        [7; 16],
        Sha256::digest(encode(A, B, [7; 16], Kind::Write(91))).into(),
    )
    .unwrap();
    let wrong = OriginalOperation::from_authenticated_parts(
        [7; 16],
        Sha256::digest(encode(A, B, [7; 16], Kind::Write(92))).into(),
    )
    .unwrap();
    assert!(matches!(
        h.uncertain_receipt(&target, &wrong),
        Err(AdmissionError::BindingMismatch)
    ));
    let receipt = h.uncertain_receipt(&target, &original).unwrap();
    assert_eq!(h.uncertain_receipt(&target, &original).unwrap(), receipt);
    assert_eq!(h.snapshot().unwrap().uncertain, 1);
    assert_eq!(store.value().unwrap(), 91);
    let mut recover = Endpoint::new(Role::Responder, 18, vec![(7, Kind::Recover)]);
    resource_bind(&mut recover, h.clone());
    assert_eq!(
        recover
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::RecoveryAdmissionRequired)
    );
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(h.snapshot().unwrap().uncertain, 1);
}

fn resource_hold_other(
    h: &std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission>,
    device: u8,
    forwarded: u64,
) -> rdc_connect_core::runtime_admission::AdmissionGrant {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let b = WorkBinding::new(
        AuthenticatedTarget::from_authenticated_parts(
            [device; 32],
            [99; 32],
            [81; 32],
            [82; 32],
            1,
        )
        .unwrap(),
        OriginalOperation::from_authenticated_parts(8u128.to_be_bytes(), [84; 32]).unwrap(),
        now + Duration::from_secs(20),
    );
    match h
        .try_admit(
            b,
            WorkDemand {
                local: Resources {
                    work_units: 1,
                    buffered_bytes: 512,
                    expensive_ops: 1,
                },
                hub: Resources {
                    work_units: forwarded,
                    buffered_bytes: 0,
                    expensive_ops: 0,
                },
                class: WorkClass {
                    id: 2,
                    mode: WorkMode::Expensive,
                },
            },
            now,
        )
        .unwrap()
    {
        Admission::Admitted(g) => g,
        _ => panic!("expected separate reservation"),
    }
}
#[test]
fn resource_independent_inbound_same_device_busy_prevents_durable_effect() {
    use rdc_connect_core::runtime_admission::*;
    use std::time::Instant;
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 17, vec![(7, Kind::Write(91))]);
    let h = resource_host(true);
    let held = resource_hold_other(&h, 42, 0);
    resource_bind(&mut endpoint, h.clone());
    let before = endpoint.meter();
    assert!(matches!(
        endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::ResourceAdmission(AdmissionError::Busy(Busy {
            reason: BusyReason::TargetExpensiveBusy,
            ..
        })))
    ));
    assert_eq!(store.value().unwrap(), 0);
    assert_eq!(endpoint.meter().write_bytes, before.write_bytes);
    assert_eq!(h.snapshot().unwrap().active, 1);
    held.settle(Settlement::NotStarted, Instant::now()).unwrap();
}
#[test]
fn resource_independent_inbound_forwarded_capacity_blocks_durable_effect() {
    use rdc_connect_core::runtime_admission::*;
    use std::time::Instant;
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 18, vec![(7, Kind::Write(91))]);
    let h = resource_host(true);
    let held = resource_hold_other(&h, 44, 3);
    resource_bind(&mut endpoint, h.clone());
    let before = endpoint.meter();
    assert!(matches!(
        endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::ResourceAdmission(AdmissionError::Busy(Busy {
            reason: BusyReason::HostCapacity,
            ..
        })))
    ));
    assert_eq!(store.value().unwrap(), 0);
    assert_eq!(endpoint.meter().write_bytes, before.write_bytes);
    assert_eq!(h.snapshot().unwrap().active, 1);
    held.settle(Settlement::NotStarted, Instant::now()).unwrap();
}
#[test]
fn resource_independent_inbound_distinct_device_can_commit_with_headroom() {
    use rdc_connect_core::runtime_admission::*;
    use std::time::Instant;
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut endpoint = Endpoint::new(Role::Responder, 19, vec![(7, Kind::Write(91))]);
    let h = resource_host(true);
    let held = resource_hold_other(&h, 44, 0);
    resource_bind(&mut endpoint, h.clone());
    endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(endpoint.response(0), Outcome::Value(91));
    assert_eq!(h.snapshot().unwrap().active, 1);
    held.settle(Settlement::NotStarted, Instant::now()).unwrap();
    assert_eq!(h.snapshot().unwrap().active, 0);
}

fn recovery_wire_host() -> std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission> {
    recovery_wire_host_with_entries(16)
}

fn recovery_wire_host_with_entries(
    max_entries: usize,
) -> std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission> {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let total = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let cfg = AdmissionConfig {
        max_entries,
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
    };
    let h = HostAdmission::shared_with_recovery_reserve(
        cfg,
        Resources {
            work_units: 1,
            buffered_bytes: 1024,
            expensive_ops: 0,
        },
    )
    .unwrap();
    let now = Instant::now();
    h.update_telemetry(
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
    h
}

#[test]
fn resource_wire_recovery_reads_original_without_reapplying_or_settling() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let h = recovery_wire_host();
    let mut old = Endpoint::new(Role::Responder, 31, vec![(7, Kind::Write(91))]);
    resource_bind(&mut old, h.clone());
    old.trace.borrow_mut().fail_writes = true;
    assert!(old
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(h.snapshot().unwrap().uncertain, 1);
    let before = temp.snapshot();
    let mut q = Endpoint::new(
        Role::Responder,
        32,
        vec![(7, Kind::Recover), (7, Kind::Recover)],
    );
    resource_bind(&mut q, h.clone());
    for index in 0..2 {
        q.stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .unwrap();
        assert_eq!(q.response(index), Outcome::Value(91));
        assert_eq!(store.value().unwrap(), 91);
        assert_eq!(temp.snapshot(), before);
        assert_eq!(h.snapshot().unwrap().uncertain, 1);
    }
}

#[test]
fn resource_wire_recovery_does_not_disclose_unknown_original_as_committed() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let h = recovery_wire_host();
    let before = temp.snapshot();
    let mut q = Endpoint::new(Role::Responder, 33, vec![(8, Kind::Recover)]);
    resource_bind(&mut q, h.clone());
    q.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Unknown);
    assert_eq!(temp.snapshot(), before);
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn resource_wire_recovery_rejects_missing_telemetry_without_response() {
    use rdc_connect_core::runtime_admission::*;
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let h = recovery_wire_host();
    h.update_telemetry(TelemetrySample::unknown(2), std::time::Instant::now())
        .unwrap();
    let before = temp.snapshot();
    let mut q = Endpoint::new(Role::Responder, 34, vec![(8, Kind::Recover)]);
    resource_bind(&mut q, h);
    let meter = q.meter();
    assert_eq!(
        q.stream.serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::ResourceAdmission(
            AdmissionError::TelemetryRequired
        ))
    );
    assert_eq!(q.meter().write_bytes, meter.write_bytes);
    assert_eq!(temp.snapshot(), before);
}

#[test]
fn resource_wire_recovery_shared_preserves_authority_and_store() {
    let temp = Temp::new();
    let store = std::sync::Mutex::new(paired_store(&temp, B, A, true));
    let h = recovery_wire_host();
    let mut old = Endpoint::new(Role::Responder, 35, vec![(7, Kind::Write(91))]);
    resource_bind(&mut old, h.clone());
    old.stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    let before = temp.snapshot();
    let mut q = Endpoint::new(Role::Responder, 36, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, h.clone());
    q.stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Value(91));
    assert_eq!(temp.snapshot(), before);
    let mut denied = Endpoint::new(Role::Responder, 37, vec![(7, Kind::Recover)]);
    resource_bind(&mut denied, h);
    let meter = denied.meter();
    assert_eq!(
        denied
            .stream
            .serve_one_paired_shared(&store, Generation(2), PIN_A),
        Err(admission_denied())
    );
    assert_eq!(denied.meter().write_bytes, meter.write_bytes);
    assert_eq!(temp.snapshot(), before);
}

#[test]
fn resource_recovery_first_after_lost_response_and_reopen() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let mut failed = Endpoint::new(Role::Responder, 11, vec![(1, Kind::Write(41))]);
    let host = recovery_wire_host();
    resource_bind(&mut failed, host.clone());
    failed.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        failed
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    assert_eq!(store.value().unwrap(), 41);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    failed.assert_closed(&mut store);
    drop(store);
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let mut fresh = Endpoint::new(
        Role::Responder,
        12,
        vec![(1, Kind::Recover), (2, Kind::Write(17)), (1, Kind::Recover)],
    );
    resource_bind(&mut fresh, host.clone());
    fresh
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    let before_recovery = temp.snapshot();
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(0), Outcome::Value(41));
    assert_eq!(store.value().unwrap(), 41);
    assert_eq!(temp.snapshot(), before_recovery);
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    assert_eq!(host.snapshot().unwrap().active, 0);
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(1), Outcome::Value(17));
    let before_repeat = temp.snapshot();
    fresh
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(2), Outcome::Value(41));
    assert_eq!(store.value().unwrap(), 17);
    assert_eq!(temp.snapshot(), before_repeat);
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn resource_shared_recovery_first_after_lost_response_and_reopen() {
    let temp = Temp::new();
    let store = Rc::new(std::sync::Mutex::new(paired_store(&temp, B, A, true)));
    let mut lost = Endpoint::new(Role::Responder, 17, vec![(1, Kind::Write(41))]);
    let host = recovery_wire_host();
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().unlocked_io_store = Some(Rc::clone(&store));
    lost.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        lost.stream
            .serve_one_paired_shared(&store, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    assert!(lost.stream.is_closed());
    assert_eq!(store.lock().unwrap().value().unwrap(), 41);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    assert_eq!(lost.trace.borrow().written.len(), lost.response_offset);
    drop(lost);
    drop(store);
    let mut reopened = DurableCore::open(&temp.0, B).unwrap();
    reopened
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let store = Rc::new(std::sync::Mutex::new(reopened));
    let mut fresh = Endpoint::new(
        Role::Responder,
        18,
        vec![(1, Kind::Recover), (2, Kind::Write(17)), (1, Kind::Recover)],
    );
    resource_bind(&mut fresh, host.clone());
    fresh
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    fresh.trace.borrow_mut().unlocked_io_store = Some(Rc::clone(&store));
    let before_recovery = temp.snapshot();
    fresh
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(0), Outcome::Value(41));
    assert_eq!(store.lock().unwrap().value().unwrap(), 41);
    assert_eq!(temp.snapshot(), before_recovery);
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    assert_eq!(host.snapshot().unwrap().active, 0);
    fresh
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(1), Outcome::Value(17));
    let before_repeat = temp.snapshot();
    fresh
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(fresh.response(2), Outcome::Value(41));
    assert_eq!(store.lock().unwrap().value().unwrap(), 17);
    assert_eq!(temp.snapshot(), before_repeat);
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn resource_recovery_settlement_rejects_a_different_store_with_the_same_receipt() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let host = recovery_wire_host();
    let mut lost = Endpoint::new(Role::Responder, 71, vec![(7, Kind::Write(91))]);
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().fail_writes = true;
    assert!(lost
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    let foreign = Temp::new();
    let mut other = paired_store(&foreign, B, A, true);
    let mut copy = Endpoint::new(Role::Responder, 72, vec![(7, Kind::Write(91))]);
    resource_bind(&mut copy, recovery_wire_host());
    copy.stream
        .serve_one_paired(&mut other, Generation(1), PIN_A)
        .unwrap();
    let mut q = Endpoint::new(Role::Responder, 73, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, host.clone());
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    q.stream
        .serve_one_paired(&mut other, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Value(91));
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    let mut actual = Endpoint::new(Role::Responder, 74, vec![(7, Kind::Recover)]);
    resource_bind(&mut actual, host.clone());
    actual
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    actual
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(actual.response(0), Outcome::Value(91));
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
}

#[test]
fn resource_recovery_settlement_lost_response_keeps_original_claim() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let host = recovery_wire_host();
    let mut lost = Endpoint::new(Role::Responder, 75, vec![(7, Kind::Write(91))]);
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().fail_writes = true;
    assert!(lost
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    let before = temp.snapshot();
    let mut q = Endpoint::new(Role::Responder, 76, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, host.clone());
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    q.trace.borrow_mut().fail_writes = true;
    assert!(q
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    assert_eq!(temp.snapshot(), before);
    let mut actual = Endpoint::new(Role::Responder, 77, vec![(7, Kind::Recover)]);
    resource_bind(&mut actual, host.clone());
    actual
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    actual
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
}

fn resource_independent_bind_device(
    endpoint: &mut Endpoint,
    h: std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission>,
    device: u8,
) {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    endpoint
        .stream
        .bind_inbound_admission(
            h,
            [device; 32],
            [device + 1; 32],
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
            Instant::now() + Duration::from_secs(20),
        )
        .unwrap();
}
#[test]
fn resource_independent_settlement_preserves_other_device_uncertainty() {
    let temp = Temp::new();
    let other = Temp::new();
    let mut a = paired_store(&temp, A, B, true);
    let mut b = paired_store(&other, B, A, true);
    let h = recovery_wire_host();
    let mut first = Endpoint::new(Role::Initiator, 81, vec![(7, Kind::Write(91))]);
    resource_independent_bind_device(&mut first, h.clone(), 42);
    first.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        first.stream.serve_one_paired(&mut a, Generation(1), PIN_B),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    let mut second = Endpoint::new(Role::Responder, 82, vec![(8, Kind::Write(17))]);
    resource_independent_bind_device(&mut second, h.clone(), 44);
    second.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        second.stream.serve_one_paired(&mut b, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    assert_eq!(h.snapshot().unwrap().uncertain, 2);
    assert_eq!(a.value().unwrap(), 91);
    assert_eq!(b.value().unwrap(), 17);
    let before_a = temp.snapshot();
    let before_b = other.snapshot();
    let mut q = Endpoint::new(
        Role::Initiator,
        83,
        vec![(7, Kind::Recover), (7, Kind::Recover)],
    );
    resource_independent_bind_device(&mut q, h.clone(), 42);
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    for i in 0..2 {
        q.stream
            .serve_one_paired(&mut a, Generation(1), PIN_B)
            .unwrap();
        assert_eq!(q.response(i), Outcome::Value(91));
        assert_eq!(h.snapshot().unwrap().uncertain, 1);
        assert_eq!(h.snapshot().unwrap().active, 1);
        assert_eq!(temp.snapshot(), before_a);
        assert_eq!(other.snapshot(), before_b);
    }
    let mut q2 = Endpoint::new(Role::Responder, 84, vec![(8, Kind::Recover)]);
    resource_independent_bind_device(&mut q2, h.clone(), 44);
    q2.stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    q2.stream
        .serve_one_paired(&mut b, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q2.response(0), Outcome::Value(17));
    assert_eq!(h.snapshot().unwrap().active, 0);
    assert_eq!(h.snapshot().unwrap().uncertain, 0);
    assert_eq!(temp.snapshot(), before_a);
    assert_eq!(other.snapshot(), before_b);
}

#[test]
fn resource_restart_does_not_admit_new_expensive_effect_before_recovery() {
    let temp = Temp::new();
    {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        let host = recovery_wire_host();
        let mut lost = Endpoint::new(Role::Responder, 81, vec![(7, Kind::Write(91))]);
        resource_bind(&mut lost, host.clone());
        lost.trace.borrow_mut().fail_writes = true;
        assert_eq!(
            lost.stream
                .serve_one_paired(&mut store, Generation(1), PIN_A),
            Err(StreamError::Io(io::ErrorKind::BrokenPipe))
        );
        assert_eq!(store.value().unwrap(), 91);
        assert_eq!(host.snapshot().unwrap().uncertain, 1);
    }
    // Destroy both the original stream and the entire in-memory host ledger.
    // Reopen the durable store with a completely new host admission instance.
    // This is a deterministic in-process restart simulation, not a process-kill test.
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let host = restart_inventory_host(vec![[81; 32]]);
    host.restore_startup_inventory(&[&store], std::time::Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    let before = temp.snapshot();
    let mut next = Endpoint::new(Role::Responder, 82, vec![(8, Kind::Write(17))]);
    resource_bind(&mut next, host.clone());
    next.stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    let result = next
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A);
    assert_eq!(
        store.value().unwrap(),
        91,
        "new expensive effect bypassed the lost durable reservation after restart"
    );
    assert!(result.is_err());
    assert_eq!(next.meter().write_bytes, next.response_offset);
    assert_eq!(temp.snapshot(), before);
}

fn storage_intent(n: u8) -> rdc_connect_core::resource_intent::ResourceIntent {
    use rdc_connect_core::resource_intent::*;
    use rdc_connect_core::runtime_admission::*;
    ResourceIntent {
        store_scope: [81; 32],
        physical_device: [42; 32],
        peer: A,
        target: B,
        authority_generation: 1,
        route_id: [43; 32],
        session_id: [44; 32],
        route_generation: 1,
        original_id: [n; 16],
        payload_digest: [45; 32],
        demand: WorkDemand {
            local: Resources {
                work_units: 1,
                buffered_bytes: 512,
                expensive_ops: 1,
            },
            hub: Resources::default(),
            class: WorkClass {
                id: 0xBEEF,
                mode: WorkMode::Expensive,
            },
        },
        state: IntentState::Prepared,
        response_digest: [0; 32],
    }
}

#[test]
fn resource_storage_intent_inventory_survives_reopen_and_is_explicit() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let legacy = temp.snapshot();
    assert!(store.resource_intent_inventory().unwrap().is_none());
    store.initialize_resource_intents([81; 32]).unwrap();
    let empty = temp.snapshot();
    assert_ne!(legacy, empty);
    let (scope, table) = store.resource_intent_inventory().unwrap().unwrap();
    assert_eq!(scope, [81; 32]);
    assert!(table.records().is_empty());
    store.append_resource_intent(storage_intent(7)).unwrap();
    let committed = temp.snapshot();
    assert_ne!(committed, empty);
    assert_eq!(store.value().unwrap(), 0);
    drop(store);
    let mut reopened = DurableCore::open(&temp.0, B).unwrap();
    reopened
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let (scope, table) = reopened.resource_intent_inventory().unwrap().unwrap();
    assert_eq!(scope, [81; 32]);
    assert_eq!(table.records(), &[storage_intent(7)]);
    assert_eq!(reopened.value().unwrap(), 0);
    assert_eq!(temp.snapshot(), committed);
}

#[test]
fn resource_storage_rejects_duplicate_foreign_and_unprovisioned_intents_atomically() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let before = temp.snapshot();
    assert!(store.append_resource_intent(storage_intent(7)).is_err());
    assert_eq!(temp.snapshot(), before);
    assert!(store.initialize_resource_intents([0; 32]).is_err());
    store.initialize_resource_intents([81; 32]).unwrap();
    store.append_resource_intent(storage_intent(7)).unwrap();
    let before = temp.snapshot();
    assert!(store.initialize_resource_intents([81; 32]).is_err());
    assert!(store.append_resource_intent(storage_intent(7)).is_err());
    let mut foreign = storage_intent(8);
    foreign.store_scope = [82; 32];
    assert!(store.append_resource_intent(foreign).is_err());
    let mut foreign = storage_intent(8);
    foreign.target = A;
    assert!(store.append_resource_intent(foreign).is_err());
    let mut stale = storage_intent(8);
    stale.authority_generation = 2;
    assert!(store.append_resource_intent(stale).is_err());
    assert_eq!(temp.snapshot(), before);
    assert_eq!(
        store
            .resource_intent_inventory()
            .unwrap()
            .unwrap()
            .1
            .records(),
        &[storage_intent(7)]
    );
}

#[test]
fn resource_storage_snapshot_refuses_corruption_and_legacy_reprovisioning() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    store.append_resource_intent(storage_intent(7)).unwrap();
    let bytes = temp.snapshot();
    assert_eq!(
        rdc_connect_core::snapshot::encode(&rdc_connect_core::snapshot::decode(&bytes, B).unwrap())
            .unwrap(),
        bytes
    );
    let mut bad = bytes.clone();
    bad[50] ^= 1;
    assert!(rdc_connect_core::snapshot::decode(&bad, B).is_err());
    assert!(rdc_connect_core::snapshot::decode(&bytes[..bytes.len() - 1], B).is_err());
    assert!(rdc_connect_core::snapshot::decode(&bytes, A).is_err());
    let mut bad = bytes.clone();
    bad.push(0);
    assert!(rdc_connect_core::snapshot::decode(&bad, B).is_err());
    let other = Temp::new();
    let mut legacy = paired_store(&other, B, A, true);
    let mut request = Endpoint::new(Role::Responder, 90, vec![(7, Kind::Write(91))]);
    resource_bind(&mut request, recovery_wire_host());
    request
        .stream
        .serve_one_paired(&mut legacy, Generation(1), PIN_A)
        .unwrap();
    let before = other.snapshot();
    assert!(legacy.initialize_resource_intents([81; 32]).is_err());
    assert_eq!(other.snapshot(), before);
    assert!(legacy.resource_intent_inventory().unwrap().is_none());
}

#[test]
fn resource_effect_persisted_intent_blocks_new_execution_after_fresh_host() {
    use rdc_connect_core::resource_intent::IntentState;
    use sha2::{Digest, Sha256};
    let temp = Temp::new();
    {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        let host = recovery_wire_host();
        let mut lost = Endpoint::new(Role::Responder, 91, vec![(7, Kind::Write(91))]);
        resource_bind(&mut lost, host.clone());
        let session_id = lost.stream.session_id().unwrap();
        lost.trace.borrow_mut().fail_writes = true;
        assert_eq!(
            lost.stream
                .serve_one_paired(&mut store, Generation(1), PIN_A),
            Err(StreamError::Io(io::ErrorKind::BrokenPipe))
        );
        assert_eq!(store.value().unwrap(), 91);
        assert_eq!(host.snapshot().unwrap().uncertain, 1);
        let (scope, table) = store.resource_intent_inventory().unwrap().unwrap();
        assert_eq!(scope, [81; 32]);
        assert_eq!(
            table.records().len(),
            1,
            "committed effect lacks durable resource intent"
        );
        let entry = &table.records()[0];
        assert_eq!(entry.original_id, [7; 16]);
        assert_eq!(entry.peer, A);
        assert_eq!(entry.target, B);
        assert_eq!(entry.session_id, session_id);
        assert_eq!(entry.authority_generation, 1);
        assert_eq!(entry.state, IntentState::Prepared);
        assert_eq!(
            entry.payload_digest,
            <[u8; 32]>::from(Sha256::digest(encode(A, B, [7; 16], Kind::Write(91))))
        );
    }
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let host = recovery_wire_host();
    let before = temp.snapshot();
    let mut next = Endpoint::new(Role::Responder, 92, vec![(8, Kind::Write(17))]);
    resource_bind(&mut next, host.clone());
    assert!(next
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(temp.snapshot(), before);
    assert_eq!(next.meter().write_bytes, next.response_offset);
    let mut recover = Endpoint::new(Role::Responder, 93, vec![(7, Kind::Recover)]);
    resource_bind(&mut recover, host);
    recover
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(recover.response(0), Outcome::Value(91));
    assert_eq!(temp.snapshot(), before);
}

#[test]
fn resource_effect_provisioned_store_rejects_unaccounted_wire_execution() {
    use rdc_connect_core::durable::wire::DurableWireSession;
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let before = temp.snapshot();
    let wire = DurableWireSession::open_paired(&mut store, A, B, PROTOCOL, Generation(1), PIN_A)
        .unwrap()
        .unwrap();
    assert!(wire
        .handle(&mut store, &encode(A, B, [7; 16], Kind::Write(91)))
        .is_err());
    assert!(wire.close(&mut store).unwrap());
    assert_eq!(store.value().unwrap(), 0);
    assert_eq!(temp.snapshot(), before);
}

#[test]
fn resource_cleanup_successful_execute_releases_persistent_intent() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let host = recovery_wire_host();
    let mut endpoint = Endpoint::new(
        Role::Responder,
        94,
        vec![(7, Kind::Write(91)), (8, Kind::Write(17))],
    );
    resource_bind(&mut endpoint, host.clone());
    for (i, v) in [91, 17].into_iter().enumerate() {
        endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .unwrap();
        assert_eq!(endpoint.response(i), Outcome::Value(v));
        assert_eq!(store.value().unwrap(), v);
        assert!(store
            .resource_intent_inventory()
            .unwrap()
            .unwrap()
            .1
            .records()
            .is_empty());
        assert_eq!(host.snapshot().unwrap().active, 0);
    }
    drop(store);
    let reopened = DurableCore::open(&temp.0, B).unwrap();
    assert!(reopened
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    assert_eq!(reopened.value().unwrap(), 17);
}

#[test]
fn resource_cleanup_shared_success_keeps_store_unlocked_during_io() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let store = Rc::new(std::sync::Mutex::new(store));
    let host = recovery_wire_host();
    let mut endpoint = Endpoint::new(Role::Responder, 95, vec![(7, Kind::Write(91))]);
    resource_bind(&mut endpoint, host.clone());
    endpoint.trace.borrow_mut().unlocked_io_store = Some(store.clone());
    endpoint
        .stream
        .serve_one_paired_shared(&store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(endpoint.response(0), Outcome::Value(91));
    let guard = store.lock().unwrap();
    assert!(guard
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn resource_cleanup_recovery_requires_successful_response_and_live_owner() {
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let host = recovery_wire_host();
    let mut lost = Endpoint::new(Role::Responder, 96, vec![(7, Kind::Write(91))]);
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().fail_writes = true;
    assert!(lost
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    let before = temp.snapshot();
    let mut failed = Endpoint::new(Role::Responder, 97, vec![(7, Kind::Recover)]);
    resource_bind(&mut failed, host.clone());
    failed
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    failed.trace.borrow_mut().fail_writes = true;
    assert!(failed
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(temp.snapshot(), before);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    let mut q = Endpoint::new(Role::Responder, 98, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, host.clone());
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    q.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Value(91));
    assert!(store
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    let mut next = Endpoint::new(Role::Responder, 99, vec![(8, Kind::Write(17))]);
    resource_bind(&mut next, host);
    next.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(store.value().unwrap(), 17);
}

fn restart_inventory_host(
    scopes: Vec<[u8; 32]>,
) -> std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission> {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let total = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let cfg = AdmissionConfig {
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
    };
    let host = HostAdmission::shared_for_resource_restore(
        cfg,
        Resources {
            work_units: 1,
            buffered_bytes: 1024,
            expensive_ops: 0,
        },
        scopes,
    )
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
    host
}

#[test]
fn resource_restore_fresh_host_reconciles_exact_persisted_original() {
    use std::time::Instant;
    let temp = Temp::new();
    {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        let mut lost = Endpoint::new(Role::Responder, 101, vec![(7, Kind::Write(91))]);
        resource_bind(&mut lost, recovery_wire_host());
        lost.trace.borrow_mut().fail_writes = true;
        assert!(lost
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .is_err());
        assert_eq!(store.value().unwrap(), 91);
    }
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let host = restart_inventory_host(vec![[81; 32]]);
    let before = temp.snapshot();
    let mut denied = Endpoint::new(Role::Responder, 102, vec![(8, Kind::Write(17))]);
    resource_bind(&mut denied, host.clone());
    assert!(denied
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(host.snapshot().unwrap().active, 0);
    assert_eq!(temp.snapshot(), before);
    host.restore_startup_inventory(&[&store], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    assert!(host
        .restore_startup_inventory(&[&store], Instant::now())
        .is_err());
    let mut q = Endpoint::new(Role::Responder, 103, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, host.clone());
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    q.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Value(91));
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    assert!(store
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    let mut next = Endpoint::new(Role::Responder, 104, vec![(8, Kind::Write(17))]);
    resource_bind(&mut next, host.clone());
    next.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(store.value().unwrap(), 17);
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn resource_restore_requires_complete_unique_provisioned_inventory() {
    use std::time::Instant;
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    store.append_resource_intent(storage_intent(7)).unwrap();
    let other = Temp::new();
    let mut second = paired_store(&other, B, A, true);
    let host = restart_inventory_host(vec![[81; 32], [82; 32]]);
    assert!(host
        .restore_startup_inventory(&[&store], Instant::now())
        .is_err());
    assert!(host
        .restore_startup_inventory(&[&store, &store], Instant::now())
        .is_err());
    assert!(host
        .restore_startup_inventory(&[&store, &second], Instant::now())
        .is_err());
    assert_eq!(host.snapshot().unwrap().active, 0);
    second.initialize_resource_intents([82; 32]).unwrap();
    host.restore_startup_inventory(&[&second, &store], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
}

#[test]
fn resource_restore_overbudget_or_duplicate_original_never_partially_opens_gate() {
    use std::time::Instant;
    let temp = Temp::new();
    let mut first = paired_store(&temp, B, A, true);
    first.initialize_resource_intents([81; 32]).unwrap();
    first.append_resource_intent(storage_intent(7)).unwrap();
    let other = Temp::new();
    let mut second = paired_store(&other, B, A, true);
    second.initialize_resource_intents([82; 32]).unwrap();
    let mut duplicate = storage_intent(7);
    duplicate.store_scope = [82; 32];
    second.append_resource_intent(duplicate).unwrap();
    let host = restart_inventory_host(vec![[81; 32], [82; 32]]);
    assert!(host
        .restore_startup_inventory(&[&first, &second], Instant::now())
        .is_err());
    assert_eq!(host.snapshot().unwrap().active, 0);
    let third_temp = Temp::new();
    let mut third = paired_store(&third_temp, B, A, true);
    third.initialize_resource_intents([83; 32]).unwrap();
    let mut huge = storage_intent(9);
    huge.store_scope = [83; 32];
    huge.demand.local.work_units = 5;
    third.append_resource_intent(huge).unwrap();
    let host = restart_inventory_host(vec![[81; 32], [83; 32]]);
    assert!(host
        .restore_startup_inventory(&[&first, &third], Instant::now())
        .is_err());
    assert_eq!(host.snapshot().unwrap().active, 0);
}

// Run only as a subprocess of the explicit disposable-store qualification.
// A deliberate process exit skips Rust destructors; no external application
// is terminated. The parent owns and cleans up the private test directory.
#[test]
#[ignore = "subprocess fixture, invoked by resource_process_restart_retains_and_reconciles_intent"]
fn resource_process_restart_child() {
    use std::time::Instant;
    let path = PathBuf::from(
        std::env::var_os("RDC_TEST_RESTART_FIXTURE").expect("private test directory"),
    );
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("rdc-paired-stream-"));
    assert_eq!(path.canonicalize().unwrap(), path);
    let mut store = DurableCore::open(&path, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let host = restart_inventory_host(vec![[81; 32]]);
    host.restore_startup_inventory(&[&store], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().active, 0);
    let mut lost = Endpoint::new(Role::Responder, 111, vec![(7, Kind::Write(91))]);
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().fail_writes = true;
    assert_eq!(
        lost.stream
            .serve_one_paired(&mut store, Generation(1), PIN_A),
        Err(StreamError::Io(io::ErrorKind::BrokenPipe))
    );
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    assert_eq!(
        store
            .resource_intent_inventory()
            .unwrap()
            .unwrap()
            .1
            .records()
            .len(),
        1
    );
    println!(
        "RDC_RESTART_CHILD_COMMITTED pid={} value=91 uncertain=1",
        std::process::id()
    );
    io::stdout().flush().unwrap();
    std::process::exit(73);
}

#[test]
fn resource_process_restart_retains_and_reconciles_intent() {
    use std::time::Instant;
    let temp = Temp::new();
    {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        assert_eq!(store.value().unwrap(), 0);
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "resource_process_restart_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("RDC_TEST_RESTART_FIXTURE", &temp.0)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        output.status.code(),
        Some(73),
        "child stdout: {stdout}; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt = stdout
        .lines()
        .find_map(|line| {
            line.find("RDC_RESTART_CHILD_COMMITTED ")
                .map(|offset| &line[offset..])
        })
        .unwrap_or_else(|| panic!("missing child receipt: {stdout}"));
    let pid = receipt
        .split_whitespace()
        .find_map(|s| s.strip_prefix("pid="))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    assert_ne!(pid, std::process::id());
    assert!(receipt.ends_with("value=91 uncertain=1"));
    println!("{receipt}; exited=73 parent_pid={}", std::process::id());
    let before = temp.snapshot();
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    let host = restart_inventory_host(vec![[81; 32]]);
    let mut denied = Endpoint::new(Role::Responder, 112, vec![(8, Kind::Write(17))]);
    resource_bind(&mut denied, host.clone());
    assert!(denied
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(denied.meter().write_bytes, denied.response_offset);
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(temp.snapshot(), before);
    assert_eq!(host.snapshot().unwrap().active, 0);
    host.restore_startup_inventory(&[&store], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    let mut q = Endpoint::new(Role::Responder, 113, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, host.clone());
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    q.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Value(91));
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
    assert!(store
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    let mut next = Endpoint::new(Role::Responder, 114, vec![(8, Kind::Write(17))]);
    resource_bind(&mut next, host.clone());
    next.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(next.response(0), Outcome::Value(17));
    assert_eq!(store.value().unwrap(), 17);
    assert_eq!(host.snapshot().unwrap().active, 0);
    assert!(store
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
}

fn checkpointed_restart_host(
    checkpoints: Vec<rdc_connect_core::resource_intent::StartupCheckpoint>,
) -> Result<
    std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission>,
    rdc_connect_core::runtime_admission::ConfigError,
> {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let total = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let cfg = AdmissionConfig {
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
    };
    let host = HostAdmission::shared_for_checkpointed_resource_restore(
        cfg,
        Resources {
            work_units: 1,
            buffered_bytes: 1024,
            expensive_ops: 0,
        },
        checkpoints,
    )?;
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
    Ok(host)
}

#[test]
fn resource_checkpoint_rejects_older_valid_snapshot_before_restoring() {
    use std::time::Instant;
    let temp = Temp::new();
    let (old, latest, checkpoint) = {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        let old = temp.snapshot();
        let mut lost = Endpoint::new(Role::Responder, 121, vec![(7, Kind::Write(91))]);
        resource_bind(&mut lost, recovery_wire_host());
        lost.trace.borrow_mut().fail_writes = true;
        assert!(lost
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .is_err());
        let checkpoint = store.resource_startup_checkpoint().unwrap();
        (old, temp.snapshot(), checkpoint)
    };
    // An independently retained fixture checkpoint must outlive this valid
    // snapshot rollback. Neither snapshot is corrupted.
    fs::write(temp.0.join("state"), &old).unwrap();
    let host = checkpointed_restart_host(vec![checkpoint]).unwrap();
    {
        let mut store = DurableCore::open(&temp.0, B).unwrap();
        store
            .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
            .unwrap()
            .unwrap();
        assert!(host
            .restore_startup_inventory(&[&store], Instant::now())
            .is_err());
        assert_eq!(host.snapshot().unwrap().active, 0);
        let mut denied = Endpoint::new(Role::Responder, 122, vec![(8, Kind::Write(17))]);
        resource_bind(&mut denied, host.clone());
        assert!(denied
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .is_err());
        assert_eq!(denied.meter().write_bytes, denied.response_offset);
        assert_eq!(store.value().unwrap(), 0);
        assert_eq!(temp.snapshot(), old);
    }
    fs::write(temp.0.join("state"), &latest).unwrap();
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    store
        .resume_pairing(CLOCK, &BTreeMap::from([(A, Generation(1))]))
        .unwrap()
        .unwrap();
    host.restore_startup_inventory(&[&store], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    let mut recover = Endpoint::new(Role::Responder, 123, vec![(7, Kind::Recover)]);
    resource_bind(&mut recover, host.clone());
    recover
        .stream
        .enable_authoritative_recovery_settlement()
        .unwrap();
    recover
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(recover.response(0), Outcome::Value(91));
    assert_eq!(host.snapshot().unwrap().uncertain, 0);
}

#[test]
fn resource_checkpoint_detects_journal_rollback_even_with_empty_inventory() {
    use std::time::Instant;
    let temp = Temp::new();
    let (old, checkpoint) = {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        let old = temp.snapshot();
        let mut ok = Endpoint::new(Role::Responder, 124, vec![(7, Kind::Write(91))]);
        resource_bind(&mut ok, recovery_wire_host());
        ok.stream
            .serve_one_paired(&mut store, Generation(1), PIN_A)
            .unwrap();
        assert!(store
            .resource_intent_inventory()
            .unwrap()
            .unwrap()
            .1
            .records()
            .is_empty());
        assert_eq!(store.value().unwrap(), 91);
        (old, store.resource_startup_checkpoint().unwrap())
    };
    fs::write(temp.0.join("state"), &old).unwrap();
    let store = DurableCore::open(&temp.0, B).unwrap();
    assert!(store
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    let host = checkpointed_restart_host(vec![checkpoint]).unwrap();
    assert!(host
        .restore_startup_inventory(&[&store], Instant::now())
        .is_err());
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn resource_checkpoint_requires_all_unique_exact_store_checkpoints() {
    use std::time::Instant;
    let temp = Temp::new();
    let mut first = paired_store(&temp, B, A, true);
    first.initialize_resource_intents([81; 32]).unwrap();
    let a = first.resource_startup_checkpoint().unwrap();
    let other = Temp::new();
    let mut second = paired_store(&other, A, B, true);
    assert!(second.resource_startup_checkpoint().is_err());
    second.initialize_resource_intents([82; 32]).unwrap();
    let b = second.resource_startup_checkpoint().unwrap();
    assert!(checkpointed_restart_host(vec![]).is_err());
    assert!(checkpointed_restart_host(vec![a, a]).is_err());
    let mut invalid = b;
    invalid.snapshot_digest = [0; 32];
    assert!(checkpointed_restart_host(vec![a, invalid]).is_err());
    let host = checkpointed_restart_host(vec![a, b]).unwrap();
    assert!(host
        .restore_startup_inventory(&[&first], Instant::now())
        .is_err());
    assert!(host
        .restore_startup_inventory(&[&first, &first], Instant::now())
        .is_err());
    assert_eq!(host.snapshot().unwrap().active, 0);
    host.restore_startup_inventory(&[&second, &first], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().active, 0);
}

#[test]
fn resource_anchor_persists_version_and_rejects_rolled_back_snapshot() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    use std::time::Instant;
    let temp = Temp::new();
    let anchor_dir = Temp::new();
    let (old, latest, expected) = {
        let mut store = paired_store(&temp, B, A, true);
        store.initialize_resource_intents([81; 32]).unwrap();
        let mut anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
        assert_eq!(anchor.load().unwrap().generation, 1);
        let old = temp.snapshot();
        let update = anchor.begin_update(&store).unwrap();
        store.append_resource_intent(storage_intent(7)).unwrap();
        update.commit(&store).unwrap();
        let expected = anchor.load().unwrap();
        assert_eq!(expected.generation, 2);
        assert_eq!(
            expected.checkpoint,
            store.resource_startup_checkpoint().unwrap()
        );
        (old, temp.snapshot(), expected)
    };
    fs::write(temp.0.join("state"), &old).unwrap();
    {
        let store = DurableCore::open(&temp.0, B).unwrap();
        let mut anchor = FileResourceAnchor::open(&store, &anchor_dir.0).unwrap();
        assert_eq!(anchor.load().unwrap(), expected);
        let host = checkpointed_restart_host(vec![expected.checkpoint]).unwrap();
        assert!(host
            .restore_startup_inventory(&[&store], Instant::now())
            .is_err());
        assert!(anchor.begin_update(&store).is_err());
        assert_eq!(temp.snapshot(), old);
    }
    fs::write(temp.0.join("state"), &latest).unwrap();
    let store = DurableCore::open(&temp.0, B).unwrap();
    let mut anchor = FileResourceAnchor::open(&store, &anchor_dir.0).unwrap();
    assert_eq!(anchor.load().unwrap(), expected);
    let host = checkpointed_restart_host(vec![expected.checkpoint]).unwrap();
    host.restore_startup_inventory(&[&store], Instant::now())
        .unwrap();
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
}

#[test]
fn resource_anchor_abandoned_update_never_silently_adopts_new_snapshot() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    let temp = Temp::new();
    let anchor_dir = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let mut anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
    let old = anchor.load().unwrap();
    {
        let _update = anchor.begin_update(&store).unwrap();
        store.append_resource_intent(storage_intent(7)).unwrap();
    }
    assert!(anchor.load().is_err());
    drop(anchor);
    let mut reopened = FileResourceAnchor::open(&store, &anchor_dir.0).unwrap();
    assert_eq!(reopened.load().unwrap(), old);
    assert!(reopened.begin_update(&store).is_err());
    let fresh = Temp::new();
    assert!(FileResourceAnchor::provision_empty(&store, &fresh.0).is_err());
    assert!(FileResourceAnchor::open(&store, &fresh.0).is_err());
}

#[test]
fn resource_anchor_rejects_foreign_store_and_modified_checkpoint() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    let temp = Temp::new();
    let anchor_dir = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    assert!(FileResourceAnchor::provision_empty(&store, &temp.0).is_err());
    let mut anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
    let foreign = Temp::new();
    let mut other = paired_store(&foreign, B, A, true);
    other.initialize_resource_intents([82; 32]).unwrap();
    assert!(anchor.begin_update(&other).is_err());
    drop(anchor);
    assert!(FileResourceAnchor::open(&other, &anchor_dir.0).is_err());
    let mut anchor = FileResourceAnchor::open(&store, &anchor_dir.0).unwrap();
    let mut bytes = anchor_dir.snapshot();
    bytes[44] ^= 1;
    fs::write(anchor_dir.0.join("state"), bytes).unwrap();
    assert!(anchor.load().is_err());
    drop(anchor);
    assert!(FileResourceAnchor::open(&store, &anchor_dir.0).is_err());
}

#[test]
fn resource_anchor_lifecycle_updates_through_execute_and_recovery() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    let temp = Temp::new();
    let anchor_dir = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
    store.attach_resource_anchor(anchor).unwrap();
    let host = recovery_wire_host();
    let initial = store.attached_resource_anchor_version().unwrap();
    let mut lost = Endpoint::new(Role::Responder, 131, vec![(7, Kind::Write(91))]);
    resource_bind(&mut lost, host.clone());
    lost.trace.borrow_mut().fail_writes = true;
    assert!(lost
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    let pending = store.attached_resource_anchor_version().unwrap();
    assert!(pending.generation > initial.generation);
    assert_eq!(
        pending.checkpoint,
        store.resource_startup_checkpoint().unwrap()
    );
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(
        store
            .resource_intent_inventory()
            .unwrap()
            .unwrap()
            .1
            .records()
            .len(),
        1
    );
    let mut q = Endpoint::new(Role::Responder, 132, vec![(7, Kind::Recover)]);
    resource_bind(&mut q, host);
    q.stream.enable_authoritative_recovery_settlement().unwrap();
    q.stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(q.response(0), Outcome::Value(91));
    let settled = store.attached_resource_anchor_version().unwrap();
    assert!(settled.generation > pending.generation);
    assert_eq!(
        settled.checkpoint,
        store.resource_startup_checkpoint().unwrap()
    );
    assert!(store
        .resource_intent_inventory()
        .unwrap()
        .unwrap()
        .1
        .records()
        .is_empty());
    drop(store);
    let mut reopened = DurableCore::open(&temp.0, B).unwrap();
    let anchor = FileResourceAnchor::open(&reopened, &anchor_dir.0).unwrap();
    reopened.attach_resource_anchor(anchor).unwrap();
    assert_eq!(
        reopened.attached_resource_anchor_version().unwrap(),
        settled
    );
}

#[test]
fn resource_anchor_lifecycle_rejects_tamper_before_new_effect() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    let temp = Temp::new();
    let anchor_dir = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
    store.attach_resource_anchor(anchor).unwrap();
    let before = temp.snapshot();
    let mut bytes = anchor_dir.snapshot();
    bytes[44] ^= 1;
    fs::write(anchor_dir.0.join("state"), bytes).unwrap();
    let mut next = Endpoint::new(Role::Responder, 133, vec![(8, Kind::Write(17))]);
    resource_bind(&mut next, recovery_wire_host());
    assert!(next
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .is_err());
    assert_eq!(next.meter().write_bytes, next.response_offset);
    assert_eq!(temp.snapshot(), before);
    assert!(store.value().is_err());
}

#[test]
fn resource_anchor_lifecycle_rejects_stale_attachment_after_reopen() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    let temp = Temp::new();
    let anchor_dir = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    store.initialize_resource_intents([81; 32]).unwrap();
    let mut anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
    let old = temp.snapshot();
    let update = anchor.begin_update(&store).unwrap();
    store.append_resource_intent(storage_intent(7)).unwrap();
    update.commit(&store).unwrap();
    drop(anchor);
    drop(store);
    fs::write(temp.0.join("state"), &old).unwrap();
    let mut store = DurableCore::open(&temp.0, B).unwrap();
    let anchor = FileResourceAnchor::open(&store, &anchor_dir.0).unwrap();
    assert!(store.attach_resource_anchor(anchor).is_err());
    assert!(store.value().is_err());
    assert_eq!(temp.snapshot(), old);
}

#[test]
fn resource_expired_inbound_scope_rejects_before_any_request_io() {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    for kind in [Kind::Write(91), Kind::Recover] {
        let temp = Temp::new();
        let mut store = paired_store(&temp, B, A, true);
        let host = recovery_wire_host();
        let mut endpoint = Endpoint::new(Role::Responder, 88, vec![(7, kind)]);
        let deadline = Instant::now() + Duration::from_millis(100);
        endpoint
            .stream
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
                deadline,
            )
            .unwrap();
        let before = endpoint.meter();
        let durable_before = temp.snapshot();
        std::thread::sleep(
            deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
        );
        assert!(Instant::now() >= deadline);
        let result = endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A);
        assert_eq!(
            endpoint.meter().read_bytes,
            before.read_bytes,
            "expired inbound scope consumed request bytes"
        );
        assert_eq!(endpoint.meter().write_bytes, before.write_bytes);
        assert_eq!(
            result,
            Err(StreamError::ResourceAdmission(
                AdmissionError::DeadlineExceeded
            ))
        );
        assert_eq!(temp.snapshot(), durable_before);
        assert_eq!(host.snapshot().unwrap().active, 0);
        assert!(endpoint.stream.is_closed());
    }
}

#[test]
fn protected_startup_requires_all_exact_retained_anchors() {
    use rdc_connect_core::durable::resource_anchor::FileResourceAnchor;
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let first_dir = Temp::new();
    let second_dir = Temp::new();
    let anchor_a = Temp::new();
    let anchor_b = Temp::new();
    let missing = Temp::new();
    let mut first = paired_store(&first_dir, B, A, true);
    first.initialize_resource_intents([81; 32]).unwrap();
    let mut anchor = FileResourceAnchor::provision_empty(&first, &anchor_a.0).unwrap();
    let update = anchor.begin_update(&first).unwrap();
    first.append_resource_intent(storage_intent(7)).unwrap();
    update.commit(&first).unwrap();
    first.attach_resource_anchor(anchor).unwrap();
    let a = first.attached_resource_anchor_version().unwrap();
    let mut second = paired_store(&second_dir, A, B, true);
    second.initialize_resource_intents([82; 32]).unwrap();
    let anchor = FileResourceAnchor::provision_empty(&second, &anchor_b.0).unwrap();
    second.attach_resource_anchor(anchor).unwrap();
    let b = second.attached_resource_anchor_version().unwrap();
    drop(first);
    drop(second);
    let total = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let config = || AdmissionConfig {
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
    };
    let reserve = Resources {
        work_units: 1,
        buffered_bytes: 1024,
        expensive_ops: 0,
    };
    let input_a = ProtectedStartupStore {
        store_dir: first_dir.0.clone(),
        anchor_dir: anchor_a.0.clone(),
        expected: a,
    };
    let input_b = ProtectedStartupStore {
        store_dir: second_dir.0.clone(),
        anchor_dir: anchor_b.0.clone(),
        expected: b,
    };
    let before_a = first_dir.snapshot();
    let before_b = second_dir.snapshot();
    let mut wrong = input_b.clone();
    wrong.anchor_dir = missing.0.clone();
    assert!(HostAdmission::restore_protected_startup(
        config(),
        reserve,
        &[input_a.clone(), wrong],
        Instant::now()
    )
    .is_err());
    let mut wrong = input_b.clone();
    wrong.expected.generation += 1;
    assert!(HostAdmission::restore_protected_startup(
        config(),
        reserve,
        &[input_a.clone(), wrong],
        Instant::now()
    )
    .is_err());
    assert!(HostAdmission::restore_protected_startup(
        config(),
        reserve,
        &[input_a.clone(), input_a.clone()],
        Instant::now()
    )
    .is_err());
    assert!(
        HostAdmission::restore_protected_startup(config(), reserve, &[], Instant::now()).is_err()
    );
    assert_eq!(first_dir.snapshot(), before_a);
    assert_eq!(second_dir.snapshot(), before_b);
    let (host, stores) = HostAdmission::restore_protected_startup(
        config(),
        reserve,
        &[input_a.clone(), input_b.clone()],
        Instant::now(),
    )
    .unwrap();
    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0].attached_resource_anchor_version().unwrap(), a);
    assert_eq!(stores[1].attached_resource_anchor_version().unwrap(), b);
    assert_eq!(host.snapshot().unwrap().uncertain, 1);
    assert!(DurableCore::open(&first_dir.0, B).is_err());
    drop(stores);
    drop(host);
    assert!(HostAdmission::restore_protected_startup(
        config(),
        reserve,
        &[input_a, input_b],
        Instant::now()
    )
    .is_ok());
}

#[test]
fn calibrated_external_pressure_defers_paired_write_until_recovery() {
    use rdc_connect_core::runtime_admission::*;
    use std::time::{Duration, Instant};
    let temp = Temp::new();
    let mut store = paired_store(&temp, B, A, true);
    let h = resource_host(false);
    let load = NormalizedLoadPerCore::from_milli_per_core;
    let cpu = |n| MeasuredCpu::from_per_mille(n).unwrap();
    h.install_pressure_limits(
        HostPressureLimits::new(cpu(600), cpu(900), load(650), load(1000)).unwrap(),
    )
    .unwrap();
    let envelope = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let publish = |generation, observed: u32| {
        let now = Instant::now();
        let window = HostWindow {
            start: HostCpuCounters {
                busy_ticks: 100,
                total_ticks: 1000,
            },
            end: HostCpuCounters {
                busy_ticks: 200,
                total_ticks: 2000,
            },
            load_micros: u64::from(observed) * 4_000,
            logical_cores: 4,
            valid_until: now + Duration::from_secs(30),
            host: envelope,
            hub: envelope,
        };
        h.update_telemetry(
            TelemetrySample::from_host_window(generation, Some(window)),
            now,
        )
        .unwrap();
    };
    for (generation, observed, session) in [(1, 3083, 15), (2, 700, 16)] {
        publish(generation, observed);
        let mut endpoint = Endpoint::new(Role::Responder, session, vec![(7, Kind::Write(91))]);
        resource_bind(&mut endpoint, h.clone());
        let before = endpoint.meter();
        let result = endpoint
            .stream
            .serve_one_paired(&mut store, Generation(1), PIN_A);
        assert_eq!(
            store.value().unwrap(),
            0,
            "host pressure must defer the durable write"
        );
        assert!(matches!(
            result,
            Err(StreamError::ResourceAdmission(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            })))
        ));
        assert_eq!(endpoint.meter().write_bytes, before.write_bytes);
        assert_eq!(h.snapshot().unwrap().active, 0);
    }
    publish(3, 535);
    let mut endpoint = Endpoint::new(Role::Responder, 17, vec![(7, Kind::Write(91))]);
    resource_bind(&mut endpoint, h.clone());
    endpoint
        .stream
        .serve_one_paired(&mut store, Generation(1), PIN_A)
        .unwrap();
    assert_eq!(store.value().unwrap(), 91);
    assert_eq!(endpoint.response(0), Outcome::Value(91));
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#![cfg(unix)]
//! Owned-process death and durable pairing/wire acceptance on private fixtures.
//!
//! The child is this test executable, selected by one exact test name. Parent
//! and child use synthetic trusted attestations and the real DurableCore store.
//! No physical TLS, production identity, or external device is qualified here.
//! This file has not been compiled or executed by its author.

use rdc_connect_core::durable::wire::DurableWireSession;
use rdc_connect_core::durable::{DurableCore, StoreError};
use rdc_connect_core::pairing::{
    self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, AuthorityRecordDigest,
    Capability as PairingCapability, CapabilitySet, ClockEpoch, Generation, InstallAuthority,
    InvitationId, InvitationKind, InvitationTerms, LeafPin, LocalOwnerApproval, LocalOwnerDecision,
    MonotonicTime, Nonce, OfferInvitation, OperationTicket, TargetId,
};
use rdc_connect_core::snapshot;
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Action, Capability, Core, Outcome, Request, Start, PROTOCOL};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const LOCAL_PIN: LeafPin = LeafPin([11; 32]);
const REMOTE_PIN: LeafPin = LeafPin([12; 32]);
const CLOCK: ClockEpoch = ClockEpoch([5; 32]);
const WRITE_ID: [u8; 16] = [31; 16];
const READ_ID: [u8; 16] = [32; 16];
const PENDING_ID: [u8; 16] = [33; 16];
const FRESH_ID: [u8; 16] = [34; 16];
const CHILD_MODE: &str = "RDC_FC1_DURABLE_OWNED_CHILD";
const CHILD_DIR: &str = "RDC_FC1_DURABLE_FIXTURE_DIR";
const CHILD_DEV: &str = "RDC_FC1_DURABLE_FIXTURE_DEV";
const CHILD_INO: &str = "RDC_FC1_DURABLE_FIXTURE_INO";
const MARKER: &str = "RDC_FC1_DURABLE_BARRIER";
const PREFIX: &str = "rdc-fc1-owned-process-";
static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl Fixture {
    fn new() -> Self {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        for _ in 0..256 {
            let path = parent.join(format!(
                "{PREFIX}{}-{}",
                std::process::id(),
                NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let metadata = fs::symlink_metadata(&path).unwrap();
                    assert!(metadata.file_type().is_dir());
                    assert_eq!(metadata.mode() & 0o7777, 0o700);
                    return Self {
                        path,
                        dev: metadata.dev(),
                        ino: metadata.ino(),
                    };
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("private fixture creation failed: {error}"),
            }
        }
        panic!("no unique private fixture directory");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Never follow a replacement link or delete a different directory.
        if let Ok(metadata) = fs::symlink_metadata(&self.path) {
            if metadata.file_type().is_dir()
                && metadata.dev() == self.dev
                && metadata.ino() == self.ino
            {
                let _ = fs::remove_dir_all(&self.path);
            }
        }
    }
}

struct OwnedChild(Child);

impl Drop for OwnedChild {
    fn drop(&mut self) {
        // Termination is confined to the exact Child handle created below.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Debug)]
struct Barrier {
    identity: String,
    digest: String,
    context: String,
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut out, "{byte:02x}").unwrap();
    }
    out
}

fn floors(generation: u64) -> BTreeMap<[u8; 32], Generation> {
    BTreeMap::from([(B, Generation(generation))])
}

fn terms(generation: u64, nonce: u8) -> InvitationTerms {
    let mut capabilities = CapabilitySet::empty();
    capabilities.insert(PairingCapability::ReadFixture);
    capabilities.insert(PairingCapability::WriteFixture);
    InvitationTerms {
        nonce: Nonce([nonce; 32]),
        local_leaf_pin: LOCAL_PIN,
        remote_peer: pairing::PeerId(B),
        remote_leaf_pin: REMOTE_PIN,
        target: TargetId(A),
        generation: Generation(generation),
        capabilities,
        expires_at: MonotonicTime(1_000),
        clock_epoch: CLOCK,
    }
}

fn prepare_approved(store: &mut DurableCore, selected: InvitationTerms) -> InvitationId {
    let invitation_id = selected.invitation_id(pairing::PeerId(A));
    let claims = selected.transcript_claims(pairing::PeerId(A));
    let digest = claims.digest();
    let now = selected.generation.0 * 10;
    for action in [
        PairingAction::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms: selected,
            now: MonotonicTime(now),
        }),
        PairingAction::BindTranscript {
            invitation_id,
            transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
            now: MonotonicTime(now + 1),
        },
        PairingAction::RecordLocalOwnerDecision {
            invitation_id,
            decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
                invitation_id,
                digest,
                selected.capabilities,
            )),
        },
        PairingAction::RecordRemoteApproval {
            invitation_id,
            approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
                invitation_id,
                digest,
                selected.capabilities,
            ),
        },
    ] {
        let progress = store.pairing_handle(B, action).unwrap().unwrap();
        assert!(progress.local_change.is_none());
        assert!(progress.transition.authority_action.is_none());
    }
    invitation_id
}

fn local_commit(store: &mut DurableCore, selected: InvitationTerms) -> InstallAuthority {
    let invitation_id = prepare_approved(store, selected);
    let now = selected.generation.0 * 10;
    // The actual adapter owns CommitResult and publishes the complete store
    // before returning this local installation. The test never injects it.
    let progress = store
        .pairing_handle(
            B,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(now + 2),
            },
        )
        .unwrap()
        .unwrap();
    assert!(progress.transition.authority_action.is_none());
    match progress.local_change {
        Some(AuthorityAction::Install(install)) => *install,
        other => panic!("expected a published local installation: {other:?}"),
    }
}

fn remote_ack(install: &InstallAuthority) -> PairingAction {
    PairingAction::RecordRemoteCommit {
        ticket: install.ticket,
        acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
            install.ticket,
            install.record.digest(),
        ),
    }
}

fn acknowledge(store: &mut DurableCore, install: &InstallAuthority) {
    let progress = store
        .pairing_handle(B, remote_ack(install))
        .unwrap()
        .unwrap();
    assert!(progress.local_change.is_none());
    assert!(progress.transition.authority_action.is_none());
}

fn open_wire(store: &mut DurableCore, generation: u64) -> DurableWireSession {
    DurableWireSession::open_paired(store, B, A, PROTOCOL, Generation(generation), REMOTE_PIN)
        .unwrap()
        .unwrap()
}

fn assert_pairing_denied(store: &mut DurableCore, generation: u64) {
    assert_eq!(
        store
            .open_paired(B, Generation(generation), REMOTE_PIN, PROTOCOL)
            .unwrap(),
        Err(Outcome::Denied)
    );
    assert!(matches!(
        DurableWireSession::open_paired(store, B, A, PROTOCOL, Generation(generation), REMOTE_PIN)
            .unwrap(),
        Err(Outcome::Denied)
    ));
}

fn pending_request() -> Request {
    let frame = encode(B, A, PENDING_ID, Kind::Write(99));
    // RDC1 stores SHA-256(frame[0..96]) in the final 32 bytes. The wire
    // adapter copies that exact checksum into Request.digest. Public encode()
    // supplies the canonical bytes, including the original operation ID.
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&frame[96..]);
    Request {
        id: PENDING_ID,
        action: Action::Write(99),
        digest,
    }
}

fn checked_child_path() -> PathBuf {
    let path = PathBuf::from(std::env::var_os(CHILD_DIR).expect("owned fixture path"));
    assert!(path.is_absolute());
    assert_eq!(path.canonicalize().unwrap(), path);
    assert_eq!(
        path.parent().unwrap(),
        std::env::temp_dir().canonicalize().unwrap()
    );
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with(PREFIX));
    let metadata = fs::symlink_metadata(&path).unwrap();
    assert!(metadata.file_type().is_dir());
    assert_eq!(metadata.mode() & 0o7777, 0o700);
    assert_eq!(
        metadata.dev(),
        std::env::var(CHILD_DEV).unwrap().parse::<u64>().unwrap()
    );
    assert_eq!(
        metadata.ino(),
        std::env::var(CHILD_INO).unwrap().parse::<u64>().unwrap()
    );
    path
}

#[test]
fn owned_pairing_child_entry() {
    // Normal test discovery performs no child action.
    let Ok(mode) = std::env::var(CHILD_MODE) else {
        return;
    };
    let path = checked_child_path();
    let mut store = DurableCore::open(&path, A).unwrap();
    match mode.as_str() {
        "local-pairing" => {
            store.resume_pairing(CLOCK, &floors(0)).unwrap().unwrap();
            let selected = terms(1, 21);
            let install = local_commit(&mut store, selected);
            assert_pairing_denied(&mut store, 1);
            let state = store.pairing_state(B).unwrap().unwrap();
            assert_eq!(state.local_committed_record(), Some(&install.record));
            assert!(state.active_record().is_none());
            println!(
                "\n{MARKER} {mode} {} {} {}",
                install.ticket.0,
                hex(&install.record.digest().0),
                hex(&selected.invitation_id(pairing::PeerId(A)).0)
            );
        }
        "reservation" => {
            assert_pairing_denied(&mut store, 1);
            store.resume_pairing(CLOCK, &floors(1)).unwrap().unwrap();
            let session = store
                .open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL)
                .unwrap()
                .unwrap();
            let request = pending_request();
            assert_eq!(request.id, PENDING_ID);
            assert_eq!(request.action, Action::Write(99));
            assert!(matches!(
                store.begin(session, request).unwrap(),
                Start::Dispatch(_)
            ));
            assert_eq!(store.value().unwrap(), 41);
            println!(
                "\n{MARKER} {mode} {} {} 1",
                hex(&request.id),
                hex(&request.digest)
            );
        }
        other => panic!("unknown owned fixture phase: {other}"),
    }
    io::stdout().flush().unwrap();
    // The open stdin pipe is an event wait, and keeps the store lock alive.
    // Only the owning parent Child handle terminates this fixture process.
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    drop(store);
}

fn child_at_barrier(fixture: &Fixture, mode: &str) -> (OwnedChild, Barrier) {
    let mut child = OwnedChild(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "owned_pairing_child_entry",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_MODE, mode)
            .env(CHILD_DIR, &fixture.path)
            .env(CHILD_DEV, fixture.dev.to_string())
            .env(CHILD_INO, fixture.ino.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let prefix = format!("{MARKER} {mode} ");
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            if let Some(payload) = line.trim().strip_prefix(&prefix) {
                let fields: Vec<_> = payload.split_whitespace().collect();
                if fields.len() != 3 {
                    let _ = sender.send(Err("malformed fixture event"));
                    return;
                }
                let _ = sender.send(Ok(Barrier {
                    identity: fields[0].to_owned(),
                    digest: fields[1].to_owned(),
                    context: fields[2].to_owned(),
                }));
                return;
            }
        }
        let _ = sender.send(Err("child closed stdout before the durable event"));
    });
    // Bounded observation of an event, with no polling sleeps or child timeout.
    let event = receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("owned child did not reach its durable event")
        .expect("owned child failed before its durable event");
    reader.join().unwrap();
    (child, event)
}

fn terminate_owned(mut child: OwnedChild) {
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
}

#[test]
fn child_death_preserves_pairing_wire_receipts_and_revocation_without_replay() {
    let fixture = Fixture::new();
    let mut store = DurableCore::create(&fixture.path, A, 16).unwrap();
    store
        .configure_pairing(B, LOCAL_PIN, CLOCK)
        .unwrap()
        .unwrap();
    drop(store);

    let (child, committed) = child_at_barrier(&fixture, "local-pairing");
    assert!(matches!(
        DurableCore::open(&fixture.path, A),
        Err(StoreError::Busy)
    ));
    terminate_owned(child);

    let mut store = DurableCore::open(&fixture.path, A).unwrap();
    let original = {
        let state = store.pairing_state(B).unwrap().unwrap();
        let install: InstallAuthority = match state.pending_authority_action() {
            Some(AuthorityAction::Install(install)) => *install,
            other => panic!("exact original pairing must still be pending: {other:?}"),
        };
        assert_eq!(
            install.ticket,
            OperationTicket(committed.identity.parse().unwrap())
        );
        assert_eq!(hex(&install.record.digest().0), committed.digest);
        assert_eq!(
            committed.context,
            hex(&terms(1, 21).invitation_id(pairing::PeerId(A)).0)
        );
        assert_eq!(install.record.local_peer, pairing::PeerId(A));
        assert_eq!(install.record.remote_peer, pairing::PeerId(B));
        assert_eq!(install.record.local_leaf_pin, LOCAL_PIN);
        assert_eq!(install.record.remote_leaf_pin, REMOTE_PIN);
        assert_eq!(install.record.target, TargetId(A));
        assert_eq!(install.record.generation, Generation(1));
        assert_eq!(install.record.capabilities, terms(1, 21).capabilities);
        assert_eq!(
            install.record.transcript_digest,
            terms(1, 21).transcript_claims(pairing::PeerId(A)).digest()
        );
        assert_eq!(state.local_committed_record(), Some(&install.record));
        assert_eq!(state.high_watermark(), Generation(1));
        assert!(state.active_record().is_none());
        install
    };
    assert_pairing_denied(&mut store, 1);
    assert!(store
        .pairing_handle(B, remote_ack(&original))
        .unwrap()
        .is_err());
    store.resume_pairing(CLOCK, &floors(1)).unwrap().unwrap();
    assert_pairing_denied(&mut store, 1);
    assert!(store
        .pairing_handle(
            B,
            PairingAction::RecordRemoteCommit {
                ticket: original.ticket,
                acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                    original.ticket,
                    AuthorityRecordDigest([99; 32]),
                ),
            },
        )
        .unwrap()
        .is_err());
    assert_pairing_denied(&mut store, 1);
    acknowledge(&mut store, &original);

    for (generation, pin) in [
        (Generation(1), LeafPin([99; 32])),
        (Generation(0), REMOTE_PIN),
        (Generation(2), REMOTE_PIN),
    ] {
        assert!(matches!(
            DurableWireSession::open_paired(&mut store, B, A, PROTOCOL, generation, pin).unwrap(),
            Err(Outcome::Denied)
        ));
    }
    assert!(matches!(
        DurableWireSession::open(&mut store, B, A, PROTOCOL).unwrap(),
        Err(Outcome::Denied)
    ));
    let first_wire = open_wire(&mut store, 1);
    let write = encode(B, A, WRITE_ID, Kind::Write(41));
    assert_eq!(
        first_wire.handle(&mut store, &write),
        Ok(Outcome::Value(41))
    );
    assert_eq!(
        first_wire.handle(&mut store, &encode(B, A, READ_ID, Kind::Read)),
        Ok(Outcome::Value(41))
    );
    assert_eq!(
        first_wire.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Recover)),
        Ok(Outcome::Value(41))
    );
    assert_eq!(
        first_wire.handle(&mut store, &write),
        Ok(Outcome::Value(41))
    );
    assert_eq!(
        first_wire.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Write(999))),
        Ok(Outcome::Conflict)
    );
    assert_eq!(store.value().unwrap(), 41);
    drop(store);

    let (child, reserved) = child_at_barrier(&fixture, "reservation");
    assert_eq!(reserved.identity, hex(&PENDING_ID));
    assert_eq!(reserved.digest, hex(&pending_request().digest));
    assert_eq!(reserved.context, "1");
    assert!(matches!(
        DurableCore::open(&fixture.path, A),
        Err(StoreError::Busy)
    ));
    terminate_owned(child);

    let mut store = DurableCore::open(&fixture.path, A).unwrap();
    assert_pairing_denied(&mut store, 1);
    assert_eq!(
        first_wire.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Recover)),
        Ok(Outcome::Closed)
    );
    store.resume_pairing(CLOCK, &floors(1)).unwrap().unwrap();
    let wire = open_wire(&mut store, 1);
    let pending = encode(B, A, PENDING_ID, Kind::Write(99));
    assert_eq!(
        wire.handle(&mut store, &encode(B, A, PENDING_ID, Kind::Recover)),
        Ok(Outcome::Uncertain)
    );
    assert_eq!(wire.handle(&mut store, &pending), Ok(Outcome::Uncertain));
    assert_eq!(
        wire.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Recover)),
        Ok(Outcome::Value(41))
    );
    assert_eq!(store.value().unwrap(), 41);

    let revoked = store
        .pairing_handle(
            B,
            PairingAction::Revoke {
                generation: Generation(1),
            },
        )
        .unwrap()
        .unwrap();
    assert!(matches!(
        revoked.local_change,
        Some(AuthorityAction::Revoke(_))
    ));
    assert!(revoked.transition.authority_action.is_none());
    assert_eq!(
        wire.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Recover)),
        Ok(Outcome::Closed)
    );
    assert_pairing_denied(&mut store, 1);
    drop(store);

    let mut store = DurableCore::open(&fixture.path, A).unwrap();
    assert_pairing_denied(&mut store, 1);
    store.resume_pairing(CLOCK, &floors(1)).unwrap().unwrap();
    assert_pairing_denied(&mut store, 1);
    assert!(store
        .pairing_handle(B, remote_ack(&original))
        .unwrap()
        .is_err());
    assert!(!store.grant(B, Capability::ReadFixture).unwrap());
    assert!(!store.grant(B, Capability::WriteFixture).unwrap());
    assert_pairing_denied(&mut store, 1);
    assert!(matches!(
        DurableWireSession::open(&mut store, B, A, PROTOCOL).unwrap(),
        Err(Outcome::Denied)
    ));
    assert_eq!(
        wire.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Recover)),
        Ok(Outcome::Closed)
    );
    assert_eq!(store.value().unwrap(), 41);

    // A new explicit owner-approved enrollment can grant fresh work. It must
    // not resurrect the revoked generation, its session, or its reservation.
    let next = local_commit(&mut store, terms(2, 22));
    acknowledge(&mut store, &next);
    assert_pairing_denied(&mut store, 1);
    assert!(store
        .pairing_handle(B, remote_ack(&original))
        .unwrap()
        .is_err());
    let current = open_wire(&mut store, 2);
    assert_eq!(current.handle(&mut store, &pending), Ok(Outcome::Denied));
    assert_eq!(
        current.handle(&mut store, &encode(B, A, PENDING_ID, Kind::Recover)),
        Ok(Outcome::Denied)
    );
    assert_eq!(
        current.handle(&mut store, &encode(B, A, FRESH_ID, Kind::Write(7))),
        Ok(Outcome::Value(7))
    );
    assert_eq!(
        current.handle(&mut store, &encode(B, A, WRITE_ID, Kind::Recover)),
        Ok(Outcome::Value(41))
    );
    assert_eq!(wire.handle(&mut store, &pending), Ok(Outcome::Closed));
    assert_eq!(store.value().unwrap(), 7);
    drop(store);

    let path = fixture.path.clone();
    drop(fixture);
    assert_eq!(
        fs::symlink_metadata(path).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn rejected_expired_invitation_remains_retired_after_durable_reopen() {
    let fixture = Fixture::new();
    let mut store = DurableCore::create(&fixture.path, A, 16).unwrap();
    store
        .configure_pairing(B, LOCAL_PIN, CLOCK)
        .unwrap()
        .unwrap();
    let selected = InvitationTerms {
        expires_at: MonotonicTime(100),
        ..terms(1, 23)
    };
    let invitation_id = prepare_approved(&mut store, selected);
    assert!(store
        .pairing_handle(
            B,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(100),
            },
        )
        .unwrap()
        .is_err());
    drop(store);

    let mut store = DurableCore::open(&fixture.path, A).unwrap();
    store.resume_pairing(CLOCK, &floors(0)).unwrap().unwrap();
    assert!(
        store
            .pairing_handle(
                B,
                PairingAction::Commit {
                    invitation_id,
                    now: MonotonicTime(12),
                },
            )
            .unwrap()
            .is_err(),
        "a rejected expiry must survive reopen and forbid an earlier commit time"
    );
    assert!(
        store
            .pairing_handle(
                B,
                PairingAction::Offer(OfferInvitation {
                    kind: InvitationKind::Pairing,
                    terms: selected,
                    now: MonotonicTime(99),
                }),
            )
            .unwrap()
            .is_err(),
        "the exact expired invitation must not return through a rolled-back clock"
    );
    let state = store.pairing_state(B).unwrap().unwrap();
    assert_eq!(state.high_watermark(), Generation(0));
    assert!(state.local_committed_record().is_none());
    assert!(state.active_record().is_none());
    assert_pairing_denied(&mut store, 1);
    assert_eq!(store.value().unwrap(), 0);
    drop(store);

    let path = fixture.path.clone();
    drop(fixture);
    assert_eq!(
        fs::symlink_metadata(path).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn legacy_snapshot_fixture_is_unchanged_and_v2_requires_integrity_and_resume_floor() {
    // Literal v1 empty-store fixture: identity A, value 0, capacity 16,
    // zero peers and zero operations. Its bytes remain a compatibility gate.
    let mut legacy = b"RDCCSNP1".to_vec();
    legacy.extend_from_slice(&A);
    legacy.extend_from_slice(&[0; 8]);
    legacy.extend_from_slice(&[16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(snapshot::encode(&Core::new(A, 16)).unwrap(), legacy);
    let mut core = snapshot::decode(&legacy, A).unwrap();
    assert_eq!(snapshot::encode(&core).unwrap(), legacy);

    core.configure_pairing(B, LOCAL_PIN, CLOCK).unwrap();
    let paired = snapshot::encode(&core).unwrap();
    assert!(paired.starts_with(b"RDCCSNP2"));
    let mut restored = snapshot::decode(&paired, A).unwrap();
    assert_eq!(snapshot::encode(&restored).unwrap(), paired);
    assert_eq!(
        restored.open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL),
        Err(Outcome::Denied)
    );
    assert!(restored.resume_pairing(CLOCK, &floors(1)).is_err());
    assert_eq!(snapshot::encode(&restored).unwrap(), paired);
    restored.resume_pairing(CLOCK, &floors(0)).unwrap();
    assert_eq!(
        restored.open_authenticated(B, PROTOCOL),
        Err(Outcome::Denied)
    );
    assert_eq!(
        restored.open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL),
        Err(Outcome::Denied)
    );

    let mut corrupt = paired.clone();
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 0x40;
    assert!(snapshot::decode(&corrupt, A).is_err());
    assert!(snapshot::decode(&paired[..paired.len() - 1], A).is_err());
    let mut trailing = paired.clone();
    trailing.push(0);
    assert!(snapshot::decode(&trailing, A).is_err());
    assert!(snapshot::decode(&paired, B).is_err());
}

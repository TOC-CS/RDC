#![cfg(unix)]

use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::wire::exchange::{DurableExchangeError, DurableSessionExchange};
use rdc_connect_core::durable::{DurableCore, StoreError};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, NegotiatedSession, SessionError, SessionOffer, REQUEST_LEN,
};
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Action, Capability, Outcome, PeerId, Request, Start, PROTOCOL};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const A: PeerId = [11; 32];
const B: PeerId = [12; 32];
const C: PeerId = [13; 32];
const FORWARD: Direction = Direction::InitiatorToResponder;
const REVERSE: Direction = Direction::ResponderToInitiator;
static COUNT: AtomicU64 = AtomicU64::new(0);
type Config = (ChannelContext, SessionOffer, SessionOffer);

struct Temp(PathBuf, u64, u64);
impl Temp {
    fn new() -> Self {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        for _ in 0..256 {
            let path = base.join(format!(
                "rdc-durable-exchange-contract-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let m = fs::symlink_metadata(&path).unwrap();
                    return Self(path, m.dev(), m.ino());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("private fixture directory: {e}"),
            }
        }
        panic!("no unique fixture directory");
    }
    fn snapshot(&self) -> Vec<u8> {
        fs::read(self.0.join("state")).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if let Ok(m) = fs::symlink_metadata(&self.0) {
            if m.is_dir() && m.dev() == self.1 && m.ino() == self.2 {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
}
fn profile(peer: PeerId) -> DeviceProfile {
    DeviceProfile {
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
    }
}
fn config(salt: u8) -> Config {
    (
        ChannelContext {
            initiator: A,
            responder: B,
            initiator_target: A,
            responder_target: B,
            binding: [salt; 32],
        },
        SessionOffer {
            protocol: PROTOCOL,
            nonce: [salt + 40; 32],
            profile: profile(A),
        },
        SessionOffer {
            protocol: PROTOCOL,
            nonce: [salt + 80; 32],
            profile: profile(B),
        },
    )
}
fn negotiated(c: &Config) -> NegotiatedSession {
    NegotiatedSession::negotiate(c.0, &c.1, &c.2).unwrap()
}
fn setup(d: &Temp, local: PeerId, peer: PeerId, grant: bool, capacity: usize) -> DurableCore {
    let mut s = DurableCore::create(&d.0, local, capacity).unwrap();
    assert!(s.enroll(peer).unwrap());
    if grant {
        assert!(s.grant(peer, Capability::ReadFixture).unwrap());
        assert!(s.grant(peer, Capability::WriteFixture).unwrap());
    }
    s
}
fn open(s: &mut DurableCore, c: &Config, direction: Direction) -> DurableSessionExchange {
    DurableSessionExchange::open(s, c.0, &c.1, &c.2, direction).unwrap()
}
fn frame(
    n: &NegotiatedSession,
    direction: Direction,
    from: PeerId,
    to: PeerId,
    id: u8,
    kind: Kind,
) -> [u8; REQUEST_LEN] {
    n.encode_request(direction, &encode(from, to, [id; 16], kind))
        .unwrap()
}
fn call(x: &DurableSessionExchange, s: &mut DurableCore, id: u8, kind: Kind) -> Outcome {
    let request = frame(x.session(), FORWARD, A, B, id, kind);
    let response = x.handle(s, &request).unwrap();
    x.session()
        .decode_response(FORWARD, &request, &response)
        .unwrap()
}
fn raw_envelope(n: &NegotiatedSession, inner: &[u8; 128]) -> [u8; REQUEST_LEN] {
    let mut result = [0; REQUEST_LEN];
    result[..4].copy_from_slice(b"RQS1");
    result[4..6].copy_from_slice(&PROTOCOL.to_be_bytes());
    result[8..40].copy_from_slice(&n.id());
    result[40..168].copy_from_slice(inner);
    let digest = Sha256::digest(&result[..168]);
    result[168..].copy_from_slice(&digest);
    result
}

#[test]
fn both_directions_commit_real_stores_and_return_exact_bound_responses() {
    let da = Temp::new();
    let db = Temp::new();
    let mut a = setup(&da, A, B, true, 8);
    let mut b = setup(&db, B, A, true, 8);
    let c = config(1);
    let xa = open(&mut a, &c, REVERSE);
    let xb = open(&mut b, &c, FORWARD);
    assert_eq!(xa.session().id(), xb.session().id());
    let ab = frame(xb.session(), FORWARD, A, B, 1, Kind::Write(17));
    let ba = frame(xa.session(), REVERSE, B, A, 1, Kind::Write(29));
    let rb = xb.handle(&mut b, &ab).unwrap();
    let ra = xa.handle(&mut a, &ba).unwrap();
    assert_eq!(
        xb.session().decode_response(FORWARD, &ab, &rb),
        Ok(Outcome::Value(17))
    );
    assert_eq!(
        xa.session().decode_response(REVERSE, &ba, &ra),
        Ok(Outcome::Value(29))
    );
    assert_eq!((a.value().unwrap(), b.value().unwrap()), (29, 17));
    assert!(xa.session().decode_response(REVERSE, &ba, &rb).is_err());
}

#[test]
fn lost_response_then_reopen_and_fresh_context_recovers_without_reapplying() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let old = config(1);
    let mut x = open(&mut s, &old, FORWARD);
    let request = frame(x.session(), FORWARD, A, B, 1, Kind::Write(42));
    let lost_response = x.handle(&mut s, &request).unwrap();
    assert_eq!(call(&x, &mut s, 2, Kind::Write(17)), Outcome::Value(17));
    let before = d.snapshot();
    assert!(x.close(&mut s).unwrap());
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    let fresh = open(&mut s, &config(2), FORWARD);
    assert_ne!(fresh.session().id(), x.session().id());
    assert!(matches!(
        fresh.handle(&mut s, &request),
        Err(DurableExchangeError::Session(SessionError::Session))
    ));
    let recovery = frame(fresh.session(), FORWARD, A, B, 1, Kind::Recover);
    let reply = fresh.handle(&mut s, &recovery).unwrap();
    assert_eq!(
        fresh.session().decode_response(FORWARD, &recovery, &reply),
        Ok(Outcome::Value(42))
    );
    assert!(fresh
        .session()
        .decode_response(FORWARD, &recovery, &lost_response)
        .is_err());
    assert_eq!(call(&fresh, &mut s, 1, Kind::Write(42)), Outcome::Value(42));
    assert_eq!(call(&fresh, &mut s, 1, Kind::Write(99)), Outcome::Conflict);
    assert_eq!(s.value().unwrap(), 17);
    assert_eq!(d.snapshot(), before);
}

#[test]
fn persisted_pending_is_uncertain_through_the_new_envelope_after_reopen() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let inner = encode(A, B, [1; 16], Kind::Write(42));
    let mut digest = [0; 32];
    digest.copy_from_slice(&inner[96..]);
    let raw = s.open_authenticated(A, PROTOCOL).unwrap().unwrap();
    assert!(matches!(
        s.begin(
            raw,
            Request {
                id: [1; 16],
                action: Action::Write(42),
                digest
            }
        )
        .unwrap(),
        Start::Dispatch(_)
    ));
    let before = d.snapshot();
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    let x = open(&mut s, &config(2), FORWARD);
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Uncertain);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(42)), Outcome::Uncertain);
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Uncertain);
    assert_eq!(s.value().unwrap(), 0);
    assert_eq!(d.snapshot(), before);
}

#[test]
fn persisted_denial_survives_later_grant_and_new_authenticated_context() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, false, 8);
    let mut x = open(&mut s, &config(1), FORWARD);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(99)), Outcome::Denied);
    assert!(s.grant(A, Capability::WriteFixture).unwrap());
    assert_eq!(call(&x, &mut s, 1, Kind::Write(99)), Outcome::Denied);
    assert_eq!(call(&x, &mut s, 2, Kind::Write(8)), Outcome::Value(8));
    assert!(x.close(&mut s).unwrap());
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    let x = open(&mut s, &config(2), FORWARD);
    let before = d.snapshot();
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Denied);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(99)), Outcome::Denied);
    assert_eq!(s.value().unwrap(), 8);
    assert_eq!(d.snapshot(), before);
}

#[test]
fn live_revocation_blocks_receipt_disclosure_despite_negotiated_claims() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let mut x = open(&mut s, &config(1), FORWARD);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(33)), Outcome::Value(33));
    assert!(s.revoke(A, Capability::WriteFixture).unwrap());
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Denied);
    assert!(x.close(&mut s).unwrap());
    let x = open(&mut s, &config(2), FORWARD);
    let before = d.snapshot();
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Denied);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(33)), Outcome::Denied);
    assert_eq!(d.snapshot(), before);
    assert_eq!(s.value().unwrap(), 33);
    assert!(s.grant(A, Capability::WriteFixture).unwrap());
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Value(33));
}

#[test]
fn invalid_negotiation_cannot_consume_core_session_capacity() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let before = d.snapshot();
    let mut bad = config(1);
    bad.0.binding = [0; 32];
    for _ in 0..65 {
        assert!(matches!(
            DurableSessionExchange::open(&mut s, bad.0, &bad.1, &bad.2, FORWARD),
            Err(DurableExchangeError::Session(SessionError::Channel))
        ));
    }
    assert_eq!(d.snapshot(), before);
    let x = open(&mut s, &config(1), FORWARD);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(7)), Outcome::Value(7));
}

#[test]
fn handshake_requires_existing_enrollment_and_does_not_create_grants() {
    let d = Temp::new();
    let mut s = DurableCore::create(&d.0, B, 8).unwrap();
    let c = config(1);
    let before = d.snapshot();
    assert!(matches!(
        DurableSessionExchange::open(&mut s, c.0, &c.1, &c.2, FORWARD),
        Err(DurableExchangeError::Admission(Outcome::Denied))
    ));
    assert_eq!(d.snapshot(), before);
    assert!(s.enroll(A).unwrap());
    let x = open(&mut s, &c, FORWARD);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(7)), Outcome::Denied);
    assert_eq!(s.value().unwrap(), 0);
}

#[test]
fn pinned_bridge_target_must_match_actual_store_while_response_uses_transport_peer() {
    let d = Temp::new();
    let other = Temp::new();
    let mut s = setup(&d, C, A, true, 8);
    let mut wrong = setup(&other, B, A, true, 8);
    let mut c = config(1);
    c.0.responder_target = C;
    c.2.profile.target = C;
    c.2.profile.mode = ConnectionMode::CompanionBridge;
    c.2.profile.adapter_id = Some("fixture.bridge".into());
    assert!(matches!(
        DurableSessionExchange::open(&mut wrong, c.0, &c.1, &c.2, FORWARD),
        Err(DurableExchangeError::Admission(Outcome::Denied))
    ));
    let x = open(&mut s, &c, FORWARD);
    let req = frame(x.session(), FORWARD, A, C, 1, Kind::Write(23));
    let reply = x.handle(&mut s, &req).unwrap();
    assert_eq!(&reply[8..40], &B);
    assert_eq!(
        x.session().decode_response(FORWARD, &req, &reply),
        Ok(Outcome::Value(23))
    );
    assert_eq!(s.value().unwrap(), 23);
    assert_eq!(wrong.value().unwrap(), 0);
}

#[test]
fn equal_peer_ids_do_not_allow_substituting_another_live_core_or_closing_it() {
    let d = Temp::new();
    let other = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let mut t = setup(&other, B, A, true, 8);
    let c = config(1);
    let mut x = open(&mut s, &c, FORWARD);
    let y = open(&mut t, &c, FORWARD);
    let req = frame(x.session(), FORWARD, A, B, 1, Kind::Write(99));
    let before = other.snapshot();
    assert_eq!(x.handle(&mut t, &req), Err(DurableExchangeError::Closed));
    assert_eq!(x.close(&mut t), Err(DurableExchangeError::Closed));
    assert_eq!(other.snapshot(), before);
    assert_eq!(call(&y, &mut t, 1, Kind::Write(17)), Outcome::Value(17));
    assert_eq!(call(&x, &mut s, 1, Kind::Write(29)), Outcome::Value(29));
    assert!(x.close(&mut s).unwrap());
}

#[test]
fn stale_core_handle_is_rejected_after_reopening_the_same_directory() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let mut old = open(&mut s, &config(1), FORWARD);
    let req = frame(old.session(), FORWARD, A, B, 1, Kind::Write(99));
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    let fresh = open(&mut s, &config(2), FORWARD);
    let before = d.snapshot();
    assert_eq!(old.handle(&mut s, &req), Err(DurableExchangeError::Closed));
    assert_eq!(old.close(&mut s), Err(DurableExchangeError::Closed));
    assert_eq!(d.snapshot(), before);
    assert_eq!(call(&fresh, &mut s, 1, Kind::Write(7)), Outcome::Value(7));
}

#[test]
fn close_is_idempotent_and_closed_wrapper_cannot_dispatch_or_close_fresh_session() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let mut old = open(&mut s, &config(1), FORWARD);
    let request = frame(old.session(), FORWARD, A, B, 1, Kind::Write(99));
    assert!(old.close(&mut s).unwrap());
    assert!(!old.close(&mut s).unwrap());
    let fresh = open(&mut s, &config(2), FORWARD);
    assert_eq!(
        old.handle(&mut s, &request),
        Err(DurableExchangeError::Closed)
    );
    assert!(!old.close(&mut s).unwrap());
    assert_eq!(call(&fresh, &mut s, 1, Kind::Write(7)), Outcome::Value(7));
}

#[test]
fn malformed_reflected_or_other_session_requests_never_enter_the_durable_journal() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 1);
    let x = open(&mut s, &config(1), FORWARD);
    let req = frame(x.session(), FORWARD, A, B, 1, Kind::Write(7));
    let reflected = frame(x.session(), REVERSE, B, A, 1, Kind::Write(7));
    let other = frame(&negotiated(&config(2)), FORWARD, A, B, 1, Kind::Write(7));
    let mut corrupt = req;
    corrupt[199] ^= 1;
    let before = d.snapshot();
    for bad in [&req[..199], &reflected[..], &other[..], &corrupt[..]] {
        assert!(matches!(
            x.handle(&mut s, bad),
            Err(DurableExchangeError::Session(_))
        ));
    }
    assert_eq!(d.snapshot(), before);
    assert_eq!(call(&x, &mut s, 1, Kind::Recover), Outcome::Unknown);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(7)), Outcome::Value(7));
}

#[test]
fn negotiated_read_only_compatibility_cannot_admit_a_correctly_sealed_write() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 1);
    let mut c = config(1);
    c.2.profile.capabilities[1].support = Support::Unavailable;
    let x = open(&mut s, &c, FORWARD);
    let req = raw_envelope(x.session(), &encode(A, B, [1; 16], Kind::Write(99)));
    let before = d.snapshot();
    assert_eq!(
        x.handle(&mut s, &req),
        Err(DurableExchangeError::Session(SessionError::Capabilities))
    );
    assert_eq!(d.snapshot(), before);
    assert_eq!(call(&x, &mut s, 1, Kind::Read), Outcome::Value(0));
}

#[test]
fn real_storage_failure_returns_no_response_and_failed_close_retires_wrapper() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 8);
    let mut x = open(&mut s, &config(1), FORWARD);
    let req = frame(x.session(), FORWARD, A, B, 1, Kind::Write(99));
    fs::write(d.0.join("state"), b"corrupt owned synthetic snapshot").unwrap();
    assert!(matches!(
        x.handle(&mut s, &req),
        Err(DurableExchangeError::Store(_))
    ));
    assert_eq!(
        x.handle(&mut s, &req),
        Err(DurableExchangeError::Store(StoreError::Poisoned))
    );
    assert_eq!(
        x.close(&mut s),
        Err(DurableExchangeError::Store(StoreError::Poisoned))
    );
    assert_eq!(x.handle(&mut s, &req), Err(DurableExchangeError::Closed));
    assert!(!x.close(&mut s).unwrap());
}

#[test]
fn actual_full_outcome_is_encoded_without_admitting_an_extra_operation() {
    let d = Temp::new();
    let mut s = setup(&d, B, A, true, 1);
    let x = open(&mut s, &config(1), FORWARD);
    assert_eq!(call(&x, &mut s, 1, Kind::Write(7)), Outcome::Value(7));
    let before = d.snapshot();
    let request = frame(x.session(), FORWARD, A, B, 2, Kind::Write(99));
    let response = x.handle(&mut s, &request).unwrap();
    assert_eq!(
        x.session().decode_response(FORWARD, &request, &response),
        Ok(Outcome::Full)
    );
    assert_eq!(&response[152..160], &[0; 8]);
    assert_eq!(call(&x, &mut s, 2, Kind::Recover), Outcome::Unknown);
    assert_eq!(d.snapshot(), before);
    assert_eq!(s.value().unwrap(), 7);
}

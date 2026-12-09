//! Independent acceptance contract for the proposed trusted-transport wire adapter.
//! Staged test-first; run only against reviewed adapter implementation.
use rdc_connect_core::wire::{encode, Kind, WireError, WireSession, FRAME_LEN};
use rdc_connect_core::{Capability, Core, Outcome, PeerId, PROTOCOL};
use sha2::{Digest, Sha256};

const A: PeerId = [1; 32];
const B: PeerId = [2; 32];
const C: PeerId = [3; 32];
fn id(n: u8) -> [u8; 16] {
    [n; 16]
}

fn fixture(local: PeerId, peer: PeerId, capacity: usize) -> Core {
    let mut core = Core::new(local, capacity);
    assert!(core.enroll(peer));
    assert!(core.grant(peer, Capability::ReadFixture));
    assert!(core.grant(peer, Capability::WriteFixture));
    core
}

fn resign(frame: &mut [u8; FRAME_LEN]) {
    let digest = Sha256::digest(&frame[..96]);
    frame[96..].copy_from_slice(&digest);
}

#[test]
fn independent_canonical_layout() {
    let frame = encode(A, B, id(7), Kind::Write(42));
    let mut expected = [0_u8; 128];
    expected[..4].copy_from_slice(b"RDC1");
    expected[4..6].copy_from_slice(&1_u16.to_be_bytes());
    expected[6] = 2;
    expected[8..40].copy_from_slice(&A);
    expected[40..72].copy_from_slice(&B);
    expected[72..88].copy_from_slice(&id(7));
    expected[88..96].copy_from_slice(&42_u64.to_be_bytes());
    let digest = Sha256::digest(&expected[..96]);
    expected[96..].copy_from_slice(&digest);
    assert_eq!(frame, expected);
}

#[test]
fn handshake_enforces_enrollment_version_and_actual_target() {
    let mut c = fixture(B, A, 8);
    assert!(WireSession::open(&mut c, C, B, PROTOCOL).is_err());
    assert!(WireSession::open(&mut c, A, A, PROTOCOL).is_err());
    assert!(WireSession::open(&mut c, A, B, PROTOCOL + 1).is_err());
    // A caller-supplied target MUST equal the actual Core's configured identity.
    // Repeated failures must not consume the bounded session pool.
    for _ in 0..65 {
        assert!(WireSession::open(&mut c, A, C, PROTOCOL).is_err());
    }
    assert!(WireSession::open(&mut c, A, B, PROTOCOL).is_ok());
}

#[test]
fn independent_two_direction_fixture_operations() {
    let mut ca = fixture(A, B, 8);
    let mut cb = fixture(B, A, 8);
    let ab = WireSession::open(&mut cb, A, B, PROTOCOL).unwrap();
    let ba = WireSession::open(&mut ca, B, A, PROTOCOL).unwrap();
    assert_eq!(
        ab.handle(&mut cb, &encode(A, B, id(1), Kind::Write(17))),
        Ok(Outcome::Value(17))
    );
    assert_eq!(
        ba.handle(&mut ca, &encode(B, A, id(1), Kind::Write(29))),
        Ok(Outcome::Value(29))
    );
    assert_eq!((ca.value(), cb.value()), (29, 17));
    assert!(ab.close(&mut cb));
    assert!(ba.close(&mut ca));
}

#[test]
fn rejects_sender_target_and_malformed_header_before_admission() {
    let mut c = fixture(B, A, 1);
    let s = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    let frame = encode(A, B, id(1), Kind::Write(12));
    assert_eq!(
        s.handle(&mut c, &encode(C, B, id(1), Kind::Write(12))),
        Err(WireError::Sender)
    );
    assert_eq!(
        s.handle(&mut c, &encode(A, C, id(1), Kind::Write(12))),
        Err(WireError::Target)
    );
    for (offset, value, error) in [
        (0, b'X', WireError::Magic),
        (5, 2, WireError::Version),
        (6, 99, WireError::Kind),
        (7, 1, WireError::Reserved),
    ] {
        let mut bad = frame;
        bad[offset] = value;
        resign(&mut bad);
        assert_eq!(s.handle(&mut c, &bad), Err(error));
    }
    assert_eq!(
        s.handle(&mut c, &encode(A, B, [0; 16], Kind::Write(12))),
        Err(WireError::Id)
    );
    assert_eq!(c.value(), 0);
    assert_eq!(s.handle(&mut c, &frame), Ok(Outcome::Value(12)));
}

#[test]
fn strict_length_digest_and_canonical_nonwrite_values() {
    let mut c = fixture(B, A, 1);
    let s = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    let frame = encode(A, B, id(1), Kind::Write(42));
    assert_eq!(s.handle(&mut c, &frame[..127]), Err(WireError::Length));
    let mut trailing = frame.to_vec();
    trailing.push(0);
    assert_eq!(s.handle(&mut c, &trailing), Err(WireError::Length));
    let mut bad = frame;
    bad[95] ^= 1;
    assert_eq!(s.handle(&mut c, &bad), Err(WireError::Digest));
    for kind in [Kind::Read, Kind::Recover] {
        let mut bad = encode(A, B, id(1), kind);
        bad[95] = 1;
        resign(&mut bad);
        assert_eq!(s.handle(&mut c, &bad), Err(WireError::Value));
    }
    assert_eq!(c.value(), 0);
    assert_eq!(s.handle(&mut c, &frame), Ok(Outcome::Value(42)));
}

#[test]
fn recovery_does_not_admit_new_operations() {
    let mut c = fixture(B, A, 1);
    let s = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(1), Kind::Recover)),
        Ok(Outcome::Unknown)
    );
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(2), Kind::Write(42))),
        Ok(Outcome::Value(42))
    );
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(2), Kind::Recover)),
        Ok(Outcome::Value(42))
    );
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(3), Kind::Write(9))),
        Ok(Outcome::Full)
    );
}

#[test]
fn original_id_recovery_and_replay_preserve_newer_effect() {
    let mut c = fixture(B, A, 4);
    let s = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    let old = encode(A, B, id(1), Kind::Write(7));
    assert_eq!(s.handle(&mut c, &old), Ok(Outcome::Value(7)));
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(2), Kind::Write(19))),
        Ok(Outcome::Value(19))
    );
    assert!(s.close(&mut c));
    let s = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(1), Kind::Recover)),
        Ok(Outcome::Value(7))
    );
    assert_eq!(s.handle(&mut c, &old), Ok(Outcome::Value(7)));
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(1), Kind::Write(99))),
        Ok(Outcome::Conflict)
    );
    assert_eq!(c.value(), 19);
}

#[test]
fn denial_and_revocation_survive_regrant_without_old_mutation() {
    let mut c = fixture(B, A, 8);
    let s = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    assert!(c.revoke(A, Capability::WriteFixture));
    let f = encode(A, B, id(1), Kind::Write(31));
    assert_eq!(s.handle(&mut c, &f), Ok(Outcome::Denied));
    assert!(c.grant(A, Capability::WriteFixture));
    assert_eq!(s.handle(&mut c, &f), Ok(Outcome::Denied));
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(1), Kind::Recover)),
        Ok(Outcome::Denied)
    );
    assert_eq!(c.value(), 0);
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(2), Kind::Write(9))),
        Ok(Outcome::Value(9))
    );
    assert!(c.revoke(A, Capability::WriteFixture));
    assert_eq!(
        s.handle(&mut c, &encode(A, B, id(2), Kind::Recover)),
        Ok(Outcome::Denied)
    );
}

#[test]
fn same_operation_id_is_independent_for_different_enrolled_peers() {
    let mut c = fixture(B, A, 8);
    assert!(c.enroll(C));
    assert!(c.grant(C, Capability::WriteFixture));
    let a = WireSession::open(&mut c, A, B, PROTOCOL).unwrap();
    let b = WireSession::open(&mut c, C, B, PROTOCOL).unwrap();
    assert_eq!(
        a.handle(&mut c, &encode(A, B, id(1), Kind::Write(11))),
        Ok(Outcome::Value(11))
    );
    assert_eq!(
        b.handle(&mut c, &encode(C, B, id(1), Kind::Recover)),
        Ok(Outcome::Unknown)
    );
    assert_eq!(
        b.handle(&mut c, &encode(C, B, id(1), Kind::Write(22))),
        Ok(Outcome::Value(22))
    );
    assert_eq!(
        a.handle(&mut c, &encode(A, B, id(1), Kind::Recover)),
        Ok(Outcome::Value(11))
    );
}

#[test]
fn wire_session_cannot_dispatch_on_a_different_core() {
    let mut first = fixture(B, A, 8);
    let mut second = fixture(C, A, 8);
    let session = WireSession::open(&mut first, A, B, PROTOCOL).unwrap();
    let got = session.handle(&mut second, &encode(A, B, id(1), Kind::Write(99)));
    assert!(matches!(got, Ok(Outcome::Closed) | Err(WireError::Closed)));
    assert_eq!(second.value(), 0);
    assert!(session.close(&mut first));
}

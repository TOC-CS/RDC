//! Independent snapshot acceptance. No files, network, or external effects.
use rdc_connect_core::snapshot::{decode, encode};
use rdc_connect_core::{Action, Capability, Core, Outcome, Request, Session, Start, PROTOCOL};

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const C: [u8; 32] = [3; 32];

fn req(n: u8, action: Action) -> Request {
    Request {
        id: [n; 16],
        action,
        digest: [n.wrapping_add(30); 32],
    }
}

fn run(c: &mut Core, s: Session, r: Request) -> Outcome {
    match c.begin(s, r) {
        Start::Known(o) => o,
        Start::Dispatch(d) => c.complete(d),
    }
}

fn fixture() -> (Core, Session, Request, Request, Request) {
    let mut c = Core::new(A, 12);
    assert!(c.enroll(B));
    assert!(c.enroll(C));
    assert!(c.grant(B, Capability::ReadFixture));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    let denied = req(1, Action::Write(99));
    assert_eq!(run(&mut c, s, denied), Outcome::Denied);
    assert!(c.grant(B, Capability::WriteFixture));
    let done = req(2, Action::Write(42));
    assert_eq!(run(&mut c, s, done), Outcome::Value(42));
    let pending = req(3, Action::Write(123));
    assert!(matches!(c.begin(s, pending), Start::Dispatch(_)));
    (c, s, denied, done, pending)
}

#[test]
fn restart_preserves_value_and_original_receipts_without_dispatch() {
    let (c, old, denied, done, pending) = fixture();
    let mut restored = decode(&encode(&c).unwrap(), A).unwrap();
    assert_eq!(restored.recover(old, done.id), Outcome::Closed);
    assert_eq!(restored.value(), 42);
    let s = restored.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(restored.recover(s, denied.id), Outcome::Denied);
    assert_eq!(restored.recover(s, done.id), Outcome::Value(42));
    assert_eq!(restored.recover(s, pending.id), Outcome::Uncertain);
    assert!(matches!(
        restored.begin(s, pending),
        Start::Known(Outcome::Uncertain)
    ));
    assert!(matches!(
        restored.begin(s, done),
        Start::Known(Outcome::Value(42))
    ));
    assert!(matches!(
        restored.begin(s, denied),
        Start::Known(Outcome::Denied)
    ));
    assert_eq!(restored.value(), 42);
    assert_eq!(
        run(&mut restored, s, req(4, Action::Write(7))),
        Outcome::Value(7)
    );
    assert_eq!(restored.recover(s, done.id), Outcome::Value(42));
}

#[test]
fn restored_grants_and_revocations_remain_peer_specific() {
    let (mut c, _, _, done, _) = fixture();
    assert!(c.revoke(B, Capability::WriteFixture));
    let mut restored = decode(&encode(&c).unwrap(), A).unwrap();
    let b = restored.open_authenticated(B, PROTOCOL).unwrap();
    let other = restored.open_authenticated(C, PROTOCOL).unwrap();
    assert_eq!(restored.recover(b, done.id), Outcome::Denied);
    assert_eq!(restored.recover(other, done.id), Outcome::Unknown);
    assert!(matches!(
        restored.begin(other, req(5, Action::Read)),
        Start::Known(Outcome::Denied)
    ));
    assert_eq!(restored.value(), 42);
}

#[test]
fn retained_capacity_is_not_reset_by_restart() {
    let mut c = Core::new(A, 1);
    assert!(c.enroll(B));
    assert!(c.grant(B, Capability::ReadFixture));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    let pending = req(1, Action::Read);
    assert!(matches!(c.begin(s, pending), Start::Dispatch(_)));
    let mut d = decode(&encode(&c).unwrap(), A).unwrap();
    let s = d.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(d.recover(s, pending.id), Outcome::Uncertain);
    assert!(matches!(
        d.begin(s, req(2, Action::Read)),
        Start::Known(Outcome::Full)
    ));
}

#[test]
fn deterministic_encoding_excludes_session_handles() {
    let (c, _, _, _, _) = fixture();
    let bytes = encode(&c).unwrap();
    let mut d = decode(&bytes, A).unwrap();
    assert_eq!(encode(&d).unwrap(), bytes);
    let s = d.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(encode(&d).unwrap(), bytes);
    assert!(d.close(s));
    assert_eq!(encode(&d).unwrap(), bytes);
}

#[test]
fn invalid_target_trailing_and_every_truncated_prefix_are_rejected() {
    let (c, _, _, _, _) = fixture();
    let bytes = encode(&c).unwrap();
    assert!(decode(&bytes, C).is_err());
    for n in 0..bytes.len() {
        assert!(
            decode(&bytes[..n], A).is_err(),
            "accepted truncated length {n}"
        );
    }
    let mut trailing = bytes;
    trailing.push(0);
    assert!(decode(&trailing, A).is_err());
}

#[test]
fn bounds_duplicate_peer_and_noncanonical_record_are_rejected() {
    let (c, _, _, _, _) = fixture();
    let bytes = encode(&c).unwrap();
    // 8-byte magic, 32-byte target, 8-byte value, three LE u32 counts.
    const HEADER: usize = 60;
    const PEER: usize = 33;
    const RECORD: usize = 98;
    assert_eq!(bytes.len(), HEADER + 2 * PEER + 3 * RECORD);
    let reject = |data: Vec<u8>| assert!(decode(&data, A).is_err());
    let mut bad = bytes.clone();
    bad[52..56].copy_from_slice(&65u32.to_le_bytes());
    reject(bad);
    let mut bad = bytes.clone();
    bad[56..60].copy_from_slice(&4097u32.to_le_bytes());
    reject(bad);
    let mut bad = bytes.clone();
    bad[48..52].copy_from_slice(&2u32.to_le_bytes());
    reject(bad);
    let mut bad = bytes.clone();
    bad[HEADER + PEER..HEADER + PEER + 32].copy_from_slice(&B);
    reject(bad);
    let mut bad = bytes.clone();
    bad[HEADER + 32] = 0x80;
    reject(bad);
    let rec = HEADER + 2 * PEER;
    let mut bad = bytes.clone();
    bad[rec + 80] = 3;
    reject(bad);
    let mut bad = bytes.clone();
    bad[rec + 89] = 7;
    reject(bad);
    let mut bad = bytes.clone();
    bad[rec + 90] = 1; // denied receipt must have a zero result payload
    reject(bad);
    let mut bad = bytes.clone();
    bad[rec..rec + 32].copy_from_slice(&[4; 32]);
    reject(bad);
    let mut bad = bytes.clone();
    let first = bad[rec..rec + RECORD].to_vec();
    bad[rec + RECORD..rec + 2 * RECORD].copy_from_slice(&first);
    reject(bad);
    let mut bad = bytes.clone();
    bad[rec + RECORD + 90] ^= 1; // write-result receipt must equal requested value
    reject(bad);
    let mut bad = bytes;
    bad[HEADER + 32] = 1; // pending write without current write grant
    reject(bad);
}

#[test]
fn oversized_input_is_rejected() {
    assert!(decode(&vec![0; 512 * 1024 + 1], A).is_err());
}

#[test]
fn stored_capacity_above_core_limit_is_rejected() {
    let c = Core::new(A, 1);
    let mut bytes = encode(&c).unwrap();
    bytes[48..52].copy_from_slice(&4097u32.to_le_bytes());
    assert!(decode(&bytes, A).is_err());
}

use rdc_connect_core::{
    Action, Capability, Core, OperationId, Outcome, PeerId, Request, Session, Start, PROTOCOL,
};

const A: PeerId = [1; 32];
const B: PeerId = [2; 32];
const C: PeerId = [3; 32];

fn req(n: u8, action: Action) -> Request {
    // Synthetic digest supplied by the fixture adapter; real adapters must verify SHA-256.
    let mut digest = [n; 32];
    match action {
        Action::Read => digest[0] = 0,
        Action::Write(v) => {
            digest[0] = 1;
            digest[1..9].copy_from_slice(&v.to_be_bytes());
        }
    }
    Request {
        id: [n; 16] as OperationId,
        action,
        digest,
    }
}

fn setup(target: PeerId, peer: PeerId, capacity: usize) -> (Core, Session) {
    let mut core = Core::new(target, capacity);
    assert!(core.enroll(peer));
    assert!(core.grant(peer, Capability::ReadFixture));
    assert!(core.grant(peer, Capability::WriteFixture));
    let session = core.open_authenticated(peer, PROTOCOL).unwrap();
    (core, session)
}

fn execute(core: &mut Core, s: Session, r: Request) -> Outcome {
    match core.begin(s, r) {
        Start::Dispatch(d) => core.complete(d),
        Start::Known(o) => o,
    }
}

#[test]
fn explicit_enrollment_and_grant_are_separate() {
    let mut a = Core::new(A, 8);
    assert_eq!(a.open_authenticated(B, PROTOCOL), Err(Outcome::Denied));
    assert!(!a.grant(B, Capability::WriteFixture));
    assert!(!a.enroll(A));
    assert!(a.enroll(B));
    assert_eq!(
        a.open_authenticated(B, PROTOCOL + 1),
        Err(Outcome::Unsupported)
    );
    let s = a.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(execute(&mut a, s, req(1, Action::Read)), Outcome::Denied);
    assert!(a.grant(B, Capability::ReadFixture));
    assert_eq!(execute(&mut a, s, req(2, Action::Read)), Outcome::Value(0));
    assert_eq!(
        execute(&mut a, s, req(3, Action::Write(5))),
        Outcome::Denied
    );
}

#[test]
fn two_independent_endpoints_exchange_both_directions() {
    let (mut a, from_b) = setup(A, B, 8);
    let (mut b, from_a) = setup(B, A, 8);
    assert_eq!(
        execute(&mut a, from_b, req(1, Action::Write(17))),
        Outcome::Value(17)
    );
    assert_eq!(
        execute(&mut b, from_a, req(1, Action::Write(29))),
        Outcome::Value(29)
    );
    assert_eq!(
        execute(&mut a, from_b, req(2, Action::Read)),
        Outcome::Value(17)
    );
    assert_eq!(
        execute(&mut b, from_a, req(2, Action::Read)),
        Outcome::Value(29)
    );
}

#[test]
fn receipt_recovery_survives_reconnect_without_reexecution() {
    let (mut a, s) = setup(A, B, 8);
    let r = req(1, Action::Write(7));
    assert_eq!(execute(&mut a, s, r), Outcome::Value(7));
    assert_eq!(
        execute(&mut a, s, req(2, Action::Write(9))),
        Outcome::Value(9)
    );
    assert!(a.close(s));
    let again = a.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(a.recover(again, r.id), Outcome::Value(7));
    assert_eq!(execute(&mut a, again, r), Outcome::Value(7));
    assert_eq!(a.value(), 9);
    assert_eq!(
        execute(&mut a, again, req(1, Action::Write(11))),
        Outcome::Conflict
    );
    let mut changed = r;
    changed.digest[31] ^= 1;
    assert_eq!(execute(&mut a, again, changed), Outcome::Conflict);
}

#[test]
fn unknown_pending_and_stale_session_never_replay() {
    let (mut a, s) = setup(A, B, 8);
    let r = req(1, Action::Write(8));
    assert_eq!(a.recover(s, r.id), Outcome::Unknown);
    let d = match a.begin(s, r) {
        Start::Dispatch(d) => d,
        other => panic!("{other:?}"),
    };
    assert_eq!(a.recover(s, r.id), Outcome::Uncertain);
    assert!(a.close(s));
    let again = a.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(a.recover(again, r.id), Outcome::Uncertain);
    assert_eq!(a.begin(again, r), Start::Known(Outcome::Uncertain));
    assert_eq!(a.complete(d), Outcome::Uncertain);
    assert_eq!(a.value(), 0);
    assert_eq!(a.recover(s, r.id), Outcome::Closed);
}

#[test]
fn revoke_between_reservation_and_commit_denies_effect() {
    let (mut a, s) = setup(A, B, 8);
    let r = req(1, Action::Write(8));
    let d = match a.begin(s, r) {
        Start::Dispatch(d) => d,
        other => panic!("{other:?}"),
    };
    assert!(a.revoke(B, Capability::WriteFixture));
    assert_eq!(a.recover(s, r.id), Outcome::Denied);
    assert_eq!(a.complete(d), Outcome::Denied);
    assert_eq!(a.value(), 0);
    assert!(a.grant(B, Capability::WriteFixture));
    assert_eq!(execute(&mut a, s, r), Outcome::Denied);
    assert_eq!(
        execute(&mut a, s, req(2, Action::Write(3))),
        Outcome::Value(3)
    );
}

#[test]
fn grants_and_operation_ids_are_isolated_by_peer() {
    let (mut a, b) = setup(A, B, 8);
    assert!(a.enroll(C));
    assert!(a.grant(C, Capability::ReadFixture));
    assert!(a.grant(C, Capability::WriteFixture));
    let c = a.open_authenticated(C, PROTOCOL).unwrap();
    let r = req(1, Action::Write(3));
    assert_eq!(execute(&mut a, b, r), Outcome::Value(3));
    assert_eq!(a.recover(c, r.id), Outcome::Unknown);
    assert_eq!(
        execute(&mut a, c, req(1, Action::Write(4))),
        Outcome::Value(4)
    );
    assert!(a.revoke(B, Capability::WriteFixture));
    assert_eq!(a.recover(b, r.id), Outcome::Denied);
    assert_eq!(
        execute(&mut a, c, req(2, Action::Write(5))),
        Outcome::Value(5)
    );
    assert_eq!(execute(&mut a, b, req(3, Action::Read)), Outcome::Value(5));
}

#[test]
fn bounded_journal_retains_original_and_rejects_new_work() {
    let (mut a, s) = setup(A, B, 1);
    let first = req(1, Action::Write(3));
    assert_eq!(execute(&mut a, s, first), Outcome::Value(3));
    assert_eq!(execute(&mut a, s, req(2, Action::Write(6))), Outcome::Full);
    assert_eq!(a.recover(s, first.id), Outcome::Value(3));
    assert_eq!(a.value(), 3);
}

#[test]
fn sessions_cannot_be_used_on_another_endpoint() {
    let (mut a, from_b) = setup(A, B, 8);
    let (mut b, from_a) = setup(B, A, 8);
    assert_eq!(
        execute(&mut a, from_a, req(1, Action::Write(7))),
        Outcome::Closed
    );
    assert_eq!(
        execute(&mut b, from_b, req(1, Action::Write(7))),
        Outcome::Closed
    );
    assert_eq!(a.value(), 0);
    assert_eq!(b.value(), 0);
}

#[test]
fn regrant_before_old_reservation_completion_does_not_revive_it() {
    let (mut a, s) = setup(A, B, 8);
    let r = req(1, Action::Write(42));
    let d = match a.begin(s, r) {
        Start::Dispatch(d) => d,
        other => panic!("{other:?}"),
    };
    assert!(a.revoke(B, Capability::WriteFixture));
    assert!(a.grant(B, Capability::WriteFixture));
    assert_eq!(a.complete(d), Outcome::Denied);
    assert_eq!(a.recover(s, r.id), Outcome::Denied);
    assert_eq!(a.value(), 0);
    assert_eq!(
        execute(&mut a, s, req(2, Action::Write(7))),
        Outcome::Value(7)
    );
}

#[test]
fn recreated_endpoint_does_not_accept_an_old_in_process_handle() {
    let (old, s) = setup(A, B, 8);
    drop(old);
    let (mut fresh, current) = setup(A, B, 8);
    assert_eq!(
        execute(&mut fresh, s, req(1, Action::Write(3))),
        Outcome::Closed
    );
    assert_eq!(
        execute(&mut fresh, current, req(1, Action::Write(4))),
        Outcome::Value(4)
    );
}

#[test]
fn pending_capacity_is_not_evicted_or_replayed() {
    let (mut a, s) = setup(A, B, 1);
    let r = req(1, Action::Write(15));
    assert!(matches!(a.begin(s, r), Start::Dispatch(_)));
    assert_eq!(a.begin(s, r), Start::Known(Outcome::Uncertain));
    assert_eq!(
        a.begin(s, req(2, Action::Read)),
        Start::Known(Outcome::Full)
    );
    assert_eq!(a.recover(s, r.id), Outcome::Uncertain);
    assert_eq!(a.value(), 0);
}

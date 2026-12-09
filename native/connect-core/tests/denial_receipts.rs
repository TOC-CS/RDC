use rdc_connect_core::{Action, Capability, Core, Outcome, Request, Start, PROTOCOL};
const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
fn request(n: u8, action: Action) -> Request {
    Request {
        id: [n; 16],
        action,
        digest: [n; 32],
    }
}
fn dispatch(core: &mut Core, s: rdc_connect_core::Session, r: Request) -> Outcome {
    match core.begin(s, r) {
        Start::Known(o) => o,
        Start::Dispatch(d) => core.complete(d),
    }
}
#[test]
fn prior_explicit_denial_cannot_become_a_write_after_grant() {
    let mut c = Core::new(A, 8);
    assert!(c.enroll(B));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    let r = request(1, Action::Write(42));
    assert_eq!(dispatch(&mut c, s, r), Outcome::Denied);
    assert!(c.grant(B, Capability::WriteFixture));
    // A deliberately replayed old operation ID must not silently become a new mutation.
    let outcome = dispatch(&mut c, s, r);
    assert_eq!((outcome, c.value()), (Outcome::Denied, 0));
}
#[test]
fn denied_id_cannot_be_rebound_to_a_different_action_after_grant() {
    let mut c = Core::new(A, 8);
    assert!(c.enroll(B));
    assert!(c.grant(B, Capability::ReadFixture));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(
        dispatch(&mut c, s, request(2, Action::Write(7))),
        Outcome::Denied
    );
    let reused = dispatch(&mut c, s, request(2, Action::Read));
    assert_eq!(reused, Outcome::Conflict);
}
#[test]
fn explicit_denial_does_not_affect_a_fresh_granted_operation() {
    let mut c = Core::new(A, 8);
    assert!(c.enroll(B));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(
        dispatch(&mut c, s, request(3, Action::Write(7))),
        Outcome::Denied
    );
    assert!(c.grant(B, Capability::WriteFixture));
    assert_eq!(
        dispatch(&mut c, s, request(4, Action::Write(8))),
        Outcome::Value(8)
    );
    assert_eq!(c.value(), 8);
}

#[test]
fn admitted_denial_is_recoverable_after_grant_and_reconnect() {
    let mut c = Core::new(A, 8);
    assert!(c.enroll(B));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    let r = request(5, Action::Write(42));
    assert_eq!(dispatch(&mut c, s, r), Outcome::Denied);
    assert!(c.close(s));
    assert!(c.grant(B, Capability::WriteFixture));
    let next = c.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(c.recover(next, r.id), Outcome::Denied);
    assert_eq!(dispatch(&mut c, next, r), Outcome::Denied);
    assert_eq!(c.value(), 0);
}

#[test]
fn denial_receipts_respect_capacity_without_evicting_pending() {
    let mut c = Core::new(A, 1);
    assert!(c.enroll(B));
    assert!(c.grant(B, Capability::ReadFixture));
    let s = c.open_authenticated(B, PROTOCOL).unwrap();
    let pending = request(6, Action::Read);
    assert!(matches!(c.begin(s, pending), Start::Dispatch(_)));
    let denied = request(7, Action::Write(42));
    assert_eq!(dispatch(&mut c, s, denied), Outcome::Full);
    assert_eq!(c.recover(s, pending.id), Outcome::Uncertain);
    assert!(c.grant(B, Capability::WriteFixture));
    assert_eq!(c.recover(s, denied.id), Outcome::Unknown);
    assert_eq!(dispatch(&mut c, s, denied), Outcome::Full);
    assert_eq!(c.value(), 0);
}

//! Independent external-floor regression using an authentic legacy snapshot.
//!
//! All identities, authority inputs, receipts, and effects are synthetic. This
//! test exercises the public codec and Core only, with no process or filesystem
//! activity. Its author has not compiled or executed it.

use rdc_connect_core::pairing::{ClockEpoch, Generation};
use rdc_connect_core::snapshot;
use rdc_connect_core::{Action, Capability, Core, Outcome, Request, Session, Start, PROTOCOL};
use std::collections::BTreeMap;

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const CLOCK: ClockEpoch = ClockEpoch([5; 32]);

fn request(id: u8, value: u64) -> Request {
    Request {
        id: [id; 16],
        digest: [id; 32],
        action: Action::Write(value),
    }
}

fn execute(core: &mut Core, session: Session, request: Request) -> Outcome {
    match core.begin(session, request) {
        Start::Known(outcome) => outcome,
        Start::Dispatch(dispatch) => core.complete(dispatch),
    }
}

#[test]
fn rejected_external_floor_on_v1_restore_closes_legacy_authority() {
    let completed = request(71, 7);
    let mut legacy = Core::new(A, 8);
    assert!(legacy.enroll(B));
    assert!(legacy.grant(B, Capability::WriteFixture));
    let original = legacy.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(execute(&mut legacy, original, completed), Outcome::Value(7));

    // The trusted external floor is deliberately absent from this older v1
    // snapshot. The bytes are emitted by the real codec, without patching them.
    let bytes = snapshot::encode(&legacy).unwrap();
    assert!(bytes.starts_with(b"RDCCSNP1"));
    let mut restored = snapshot::decode(&bytes, A).unwrap();
    assert!(restored.pairing_state(B).is_none());
    let before_policy = restored.open_authenticated(B, PROTOCOL).unwrap();
    assert_eq!(
        restored.recover(before_policy, completed.id),
        Outcome::Value(7)
    );

    let external_floors = BTreeMap::from([(B, Generation(1))]);
    assert!(restored.resume_pairing(CLOCK, &external_floors).is_err());
    assert_eq!(
        restored.recover(before_policy, completed.id),
        Outcome::Closed
    );
    assert!(matches!(
        restored.begin(before_policy, request(72, 99)),
        Start::Known(Outcome::Closed)
    ));

    // Collect all fallback observations before asserting, so a regression
    // reports both receipt disclosure and a fresh synthetic write if admitted.
    let admission = restored.open_authenticated(B, PROTOCOL);
    let (disclosed_receipt, execution) = match admission {
        Ok(session) => (
            Some(restored.recover(session, completed.id)),
            Some(execute(&mut restored, session, request(73, 99))),
        ),
        Err(_) => (None, None),
    };
    assert_eq!(
        (admission, disclosed_receipt, execution, restored.value()),
        (Err(Outcome::Denied), None, None, 7),
        "a failed trusted generation policy must close legacy admission, receipt disclosure, and execution"
    );
    assert_eq!(
        snapshot::encode(&restored).unwrap(),
        bytes,
        "policy rejection must retain the original legacy grants and receipts"
    );
}

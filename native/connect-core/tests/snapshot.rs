use rdc_connect_core::snapshot::{decode, encode};
use rdc_connect_core::{Action, Capability, Core, Outcome, Request, Start, PROTOCOL};

const TARGET: [u8; 32] = [0x11; 32];
const PEER: [u8; 32] = [0x22; 32];
const OTHER: [u8; 32] = [0x33; 32];
const HEADER_LEN: usize = 60;
const PEER_LEN: usize = 33;

fn add_peer(core: &mut Core, peer: [u8; 32], capabilities: &[Capability]) {
    assert!(core.enroll(peer));
    for &capability in capabilities {
        assert!(core.grant(peer, capability));
    }
}

fn request(id: u8, action: Action) -> Request {
    Request {
        id: [id; 16],
        action,
        digest: [id.wrapping_add(1); 32],
    }
}

#[test]
fn roundtrip_preserves_values_receipts_and_encoding() {
    let mut core = Core::new(TARGET, 8);
    add_peer(
        &mut core,
        PEER,
        &[Capability::ReadFixture, Capability::WriteFixture],
    );
    add_peer(&mut core, OTHER, &[Capability::ReadFixture]);

    let write = request(1, Action::Write(41));
    let session = core.open_authenticated(PEER, PROTOCOL).unwrap();
    let dispatch = match core.begin(session, write) {
        Start::Dispatch(dispatch) => dispatch,
        Start::Known(outcome) => panic!("expected dispatch, got {outcome:?}"),
    };
    assert_eq!(core.complete(dispatch), Outcome::Value(41));

    let read = request(2, Action::Read);
    let session = core.open_authenticated(PEER, PROTOCOL).unwrap();
    let dispatch = match core.begin(session, read) {
        Start::Dispatch(dispatch) => dispatch,
        Start::Known(outcome) => panic!("expected read reservation, got {outcome:?}"),
    };
    assert_eq!(core.complete(dispatch), Outcome::Value(41));

    let denied = request(3, Action::Write(7));
    let session = core.open_authenticated(OTHER, PROTOCOL).unwrap();
    assert!(matches!(
        core.begin(session, denied),
        Start::Known(Outcome::Denied)
    ));
    assert!(core.grant(OTHER, Capability::WriteFixture));

    let encoded = encode(&core).unwrap();
    let mut restored = decode(&encoded, TARGET).unwrap();
    assert_eq!(restored.value(), 41);
    assert_eq!(encode(&restored).unwrap(), encoded);

    let session = restored.open_authenticated(PEER, PROTOCOL).unwrap();
    assert_eq!(restored.recover(session, write.id), Outcome::Value(41));
    let session = restored.open_authenticated(PEER, PROTOCOL).unwrap();
    assert_eq!(restored.recover(session, read.id), Outcome::Value(41));
    let session = restored.open_authenticated(OTHER, PROTOCOL).unwrap();
    assert_eq!(restored.recover(session, denied.id), Outcome::Denied);
}

#[test]
fn restored_pending_is_uncertain_and_sessions_are_not_restored() {
    let mut core = Core::new(TARGET, 4);
    add_peer(&mut core, PEER, &[Capability::WriteFixture]);

    let pending = request(4, Action::Write(99));
    let session = core.open_authenticated(PEER, PROTOCOL).unwrap();
    {
        let _dispatch = match core.begin(session, pending) {
            Start::Dispatch(dispatch) => dispatch,
            Start::Known(outcome) => panic!("expected dispatch, got {outcome:?}"),
        };
    }
    let old_session = core.open_authenticated(PEER, PROTOCOL).unwrap();

    let encoded = encode(&core).unwrap();
    let mut restored = decode(&encoded, TARGET).unwrap();
    assert!(!restored.close(old_session));
    assert_eq!(encode(&restored).unwrap(), encoded);

    let fresh = restored.open_authenticated(PEER, PROTOCOL).unwrap();
    assert_eq!(restored.recover(fresh, pending.id), Outcome::Uncertain);
}

#[test]
fn restored_grants_are_enforced() {
    let mut core = Core::new(TARGET, 4);
    add_peer(&mut core, OTHER, &[Capability::ReadFixture]);
    let encoded = encode(&core).unwrap();
    let mut restored = decode(&encoded, TARGET).unwrap();

    let write = request(5, Action::Write(1));
    let session = restored.open_authenticated(OTHER, PROTOCOL).unwrap();
    assert!(matches!(
        restored.begin(session, write),
        Start::Known(Outcome::Denied)
    ));

    let read = request(6, Action::Read);
    let session = restored.open_authenticated(OTHER, PROTOCOL).unwrap();
    let dispatch = match restored.begin(session, read) {
        Start::Dispatch(dispatch) => dispatch,
        Start::Known(outcome) => panic!("expected read reservation, got {outcome:?}"),
    };
    assert_eq!(restored.complete(dispatch), Outcome::Value(0));
}

#[test]
fn malformed_snapshots_are_rejected() {
    let mut core = Core::new(TARGET, 4);
    add_peer(
        &mut core,
        PEER,
        &[Capability::ReadFixture, Capability::WriteFixture],
    );
    add_peer(&mut core, OTHER, &[Capability::ReadFixture]);

    let write = request(9, Action::Write(12));
    let session = core.open_authenticated(PEER, PROTOCOL).unwrap();
    let dispatch = match core.begin(session, write) {
        Start::Dispatch(dispatch) => dispatch,
        Start::Known(outcome) => panic!("expected dispatch, got {outcome:?}"),
    };
    assert_eq!(core.complete(dispatch), Outcome::Value(12));
    let bytes = encode(&core).unwrap();
    let reject = |candidate: &[u8]| assert!(decode(candidate, TARGET).is_err());

    let mut bad_peer_count = bytes.clone();
    bad_peer_count[52..56].copy_from_slice(&65u32.to_le_bytes());
    reject(&bad_peer_count);

    let mut bad_record_count = bytes.clone();
    bad_record_count[56..60].copy_from_slice(&5u32.to_le_bytes());
    reject(&bad_record_count);

    assert!(decode(&bytes, [0x44; 32]).is_err());

    let mut truncated = bytes.clone();
    truncated.pop();
    reject(&truncated);

    let mut trailing = bytes.clone();
    trailing.push(0);
    reject(&trailing);

    let mut duplicate_peer = bytes.clone();
    let second_peer = HEADER_LEN + PEER_LEN;
    duplicate_peer[second_peer..second_peer + 32]
        .copy_from_slice(&bytes[HEADER_LEN..HEADER_LEN + 32]);
    reject(&duplicate_peer);

    let mut unknown_grant = bytes.clone();
    unknown_grant[HEADER_LEN + 32] = 0x80;
    reject(&unknown_grant);

    let record_start = HEADER_LEN + 2 * PEER_LEN;

    let mut bad_action_tag = bytes.clone();
    bad_action_tag[record_start + 80] = 9;
    reject(&bad_action_tag);

    let mut bad_state_tag = bytes.clone();
    bad_state_tag[record_start + 89] = 9;
    reject(&bad_state_tag);

    let mut nonzero_read_argument = bytes.clone();
    nonzero_read_argument[record_start + 80] = 0;
    reject(&nonzero_read_argument);

    let mut inconsistent_value = bytes.clone();
    inconsistent_value[record_start + 90..record_start + 98].copy_from_slice(&13u64.to_le_bytes());
    reject(&inconsistent_value);

    reject(&vec![0u8; 512 * 1024 + 1]);
}

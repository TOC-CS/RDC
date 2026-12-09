use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, NegotiatedSession, SessionError, SessionOffer,
};
use rdc_connect_core::wire::{encode, Kind, WireSession};
use rdc_connect_core::{Capability, Core, Outcome, PeerId, PROTOCOL};
use sha2::{Digest, Sha256};

const A: PeerId = [11; 32];
const B: PeerId = [12; 32];
const C: PeerId = [13; 32];
const READ: &str = "rdc.fixture.read";
const WRITE: &str = "rdc.fixture.write";
const FORWARD: Direction = Direction::InitiatorToResponder;
const REVERSE: Direction = Direction::ResponderToInitiator;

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
                id: READ.into(),
                version: 1,
                support: Support::Qualified,
            },
            CapabilityProfile {
                id: WRITE.into(),
                version: 1,
                support: Support::Qualified,
            },
        ],
    }
}
fn offers() -> (ChannelContext, SessionOffer, SessionOffer) {
    (
        ChannelContext {
            initiator: A,
            responder: B,
            initiator_target: A,
            responder_target: B,
            binding: [31; 32],
        },
        SessionOffer {
            protocol: PROTOCOL,
            nonce: [41; 32],
            profile: profile(A),
        },
        SessionOffer {
            protocol: PROTOCOL,
            nonce: [42; 32],
            profile: profile(B),
        },
    )
}
fn negotiated() -> NegotiatedSession {
    let (c, a, b) = offers();
    NegotiatedSession::negotiate(c, &a, &b).unwrap()
}
fn seal<const N: usize>(frame: &mut [u8; N]) {
    let n = N - 32;
    let hash = Sha256::digest(&frame[..n]);
    frame[n..].copy_from_slice(&hash);
}
fn request(n: &NegotiatedSession, id: u8, value: u64) -> [u8; 200] {
    n.encode_request(FORWARD, &encode(A, B, [id; 16], Kind::Write(value)))
        .unwrap()
}

#[test]
fn real_bidirectional_exchange_preserves_exact_request_and_outcome() {
    let n = negotiated();
    for (dir, sender, target) in [(FORWARD, A, B), (REVERSE, B, A)] {
        let inner = encode(sender, target, [1; 16], Kind::Write(u64::MAX));
        let req = n.encode_request(dir, &inner).unwrap();
        assert_eq!(n.decode_request(dir, &req), Ok(inner));
        let reply = n
            .encode_response(dir, &req, Outcome::Value(u64::MAX))
            .unwrap();
        assert_eq!(
            n.decode_response(dir, &req, &reply),
            Ok(Outcome::Value(u64::MAX))
        );
        assert!(n
            .decode_request(if dir == FORWARD { REVERSE } else { FORWARD }, &req)
            .is_err());
        assert!(n
            .decode_response(if dir == FORWARD { REVERSE } else { FORWARD }, &req, &reply)
            .is_err());
    }
}

#[test]
fn negotiated_metadata_never_grants_core_permission_or_revives_denial() {
    let n = negotiated();
    let mut core = Core::new(B, 16);
    assert!(core.enroll(A));
    let wire = WireSession::open(&mut core, A, B, PROTOCOL).unwrap();
    let req = request(&n, 1, 99);
    let inner = n.decode_request(FORWARD, &req).unwrap();
    assert_eq!(wire.handle(&mut core, &inner), Ok(Outcome::Denied));
    assert_eq!(core.value(), 0);
    assert!(core.grant(A, Capability::WriteFixture));
    assert_eq!(wire.handle(&mut core, &inner), Ok(Outcome::Denied));
    assert_eq!(core.value(), 0);
    let fresh = n.decode_request(FORWARD, &request(&n, 2, 77)).unwrap();
    assert_eq!(wire.handle(&mut core, &fresh), Ok(Outcome::Value(77)));
    assert!(core.revoke(A, Capability::WriteFixture));
    assert_eq!(wire.handle(&mut core, &fresh), Ok(Outcome::Denied));
}

#[test]
fn capability_intersection_requires_exact_version_and_qualified_support() {
    for support in [Support::Unavailable, Support::ReferenceOnly] {
        let (c, a, mut b) = offers();
        b.profile.capabilities[1].support = support;
        let n = NegotiatedSession::negotiate(c, &a, &b).unwrap();
        assert_eq!(n.capabilities().len(), 1);
        assert_eq!(n.capabilities()[0].id, READ);
        assert!(n
            .encode_request(FORWARD, &encode(A, B, [1; 16], Kind::Write(7)))
            .is_err());
        assert!(n
            .encode_request(FORWARD, &encode(A, B, [2; 16], Kind::Read))
            .is_ok());
    }
    let (c, a, mut b) = offers();
    b.profile.capabilities[1].version = 2;
    let n = NegotiatedSession::negotiate(c, &a, &b).unwrap();
    assert_eq!(n.capabilities().len(), 1);
    assert_eq!(n.capabilities()[0].version, 1);
    assert!(n
        .encode_request(FORWARD, &encode(A, B, [1; 16], Kind::Write(7)))
        .is_err());
    let (c, a, mut b) = offers();
    for cap in &mut b.profile.capabilities {
        cap.support = Support::ReferenceOnly;
    }
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
}

#[test]
fn untrusted_identity_targets_and_profile_claims_cannot_negotiate() {
    let (c, a, mut b) = offers();
    b.profile.transport_peer = C;
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (mut c, a, b) = offers();
    c.responder_target = C;
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (c, a, mut b) = offers();
    b.profile.capabilities.reverse();
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (c, a, mut b) = offers();
    b.profile.schema_version = 2;
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (c, a, mut b) = offers();
    b.protocol = 2;
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (mut c, a, mut b) = offers();
    c.responder = A;
    c.responder_target = A;
    b.profile = profile(A);
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
}

#[test]
fn missing_channel_binding_or_fresh_independent_nonces_fail_closed() {
    let (mut c, a, b) = offers();
    c.binding = [0; 32];
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (c, mut a, b) = offers();
    a.nonce = [0; 32];
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (c, a, mut b) = offers();
    b.nonce = a.nonce;
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
}

#[test]
fn channel_nonce_and_complete_profile_changes_invalidate_prior_frames() {
    let old = negotiated();
    let req = request(&old, 1, 7);
    let reply = old
        .encode_response(FORWARD, &req, Outcome::Value(7))
        .unwrap();
    for variation in 0..4 {
        let (mut c, mut a, mut b) = offers();
        match variation {
            0 => c.binding = [32; 32],
            1 => a.nonce = [43; 32],
            2 => b.nonce = [44; 32],
            _ => b.profile.os_version = "2".into(),
        }
        let fresh = NegotiatedSession::negotiate(c, &a, &b).unwrap();
        assert_ne!(fresh.id(), old.id());
        assert!(fresh.decode_request(FORWARD, &req).is_err());
        let new_req = request(&fresh, 1, 7);
        assert!(fresh.decode_response(FORWARD, &new_req, &reply).is_err());
    }
}

#[test]
fn bridge_transport_identity_is_distinct_from_the_pinned_target() {
    let (mut c, a, mut b) = offers();
    c.responder_target = C;
    b.profile.target = C;
    b.profile.mode = ConnectionMode::CompanionBridge;
    b.profile.adapter_id = Some("fixture.bridge".into());
    let n = NegotiatedSession::negotiate(c, &a, &b).unwrap();
    let inner = encode(A, C, [1; 16], Kind::Read);
    let req = n.encode_request(FORWARD, &inner).unwrap();
    assert_eq!(n.decode_request(FORWARD, &req), Ok(inner));
    assert!(n
        .encode_request(FORWARD, &encode(A, B, [2; 16], Kind::Read))
        .is_err());
    let reply = n.encode_response(FORWARD, &req, Outcome::Value(5)).unwrap();
    assert_eq!(&reply[8..40], &B);
    assert_eq!(
        n.decode_response(FORWARD, &req, &reply),
        Ok(Outcome::Value(5))
    );
}

#[test]
fn receipt_cannot_move_to_another_operation_value_or_request_kind() {
    let n = negotiated();
    let req = request(&n, 1, 7);
    let reply = n.encode_response(FORWARD, &req, Outcome::Value(7)).unwrap();
    for inner in [
        encode(A, B, [2; 16], Kind::Write(7)),
        encode(A, B, [1; 16], Kind::Write(8)),
        encode(A, B, [1; 16], Kind::Read),
        encode(A, B, [1; 16], Kind::Recover),
    ] {
        let different = n.encode_request(FORWARD, &inner).unwrap();
        assert!(n.decode_response(FORWARD, &different, &reply).is_err());
    }
}

#[test]
fn every_truncated_or_extended_frame_is_rejected_before_dispatch() {
    let n = negotiated();
    let req = request(&n, 1, 7);
    let reply = n.encode_response(FORWARD, &req, Outcome::Value(7)).unwrap();
    for length in 0..req.len() {
        assert!(n.decode_request(FORWARD, &req[..length]).is_err());
    }
    let mut extra = req.to_vec();
    extra.push(0);
    assert!(n.decode_request(FORWARD, &extra).is_err());
    for length in 0..reply.len() {
        assert!(n.decode_response(FORWARD, &req, &reply[..length]).is_err());
    }
    let mut extra = reply.to_vec();
    extra.push(0);
    assert!(n.decode_response(FORWARD, &req, &extra).is_err());
}

#[test]
fn single_byte_corruption_is_detected_at_every_envelope_position() {
    let n = negotiated();
    let req = request(&n, 1, 7);
    let reply = n.encode_response(FORWARD, &req, Outcome::Value(7)).unwrap();
    for index in 0..req.len() {
        let mut corrupt = req;
        corrupt[index] ^= 1;
        assert!(
            n.decode_request(FORWARD, &corrupt).is_err(),
            "request byte {index}"
        );
    }
    for index in 0..reply.len() {
        let mut corrupt = reply;
        corrupt[index] ^= 1;
        assert!(
            n.decode_response(FORWARD, &req, &corrupt).is_err(),
            "response byte {index}"
        );
    }
}

#[test]
fn authenticated_rechecksummed_bad_response_semantics_are_rejected() {
    let n = negotiated();
    let req = request(&n, 1, 7);
    let reply = n.encode_response(FORWARD, &req, Outcome::Value(7)).unwrap();
    for (index, replacement) in [
        (0, b'X'),
        (5, 2),
        (6, 8),
        (7, 1),
        (8, 99),
        (40, 99),
        (72, 99),
        (88, 99),
        (120, 99),
    ] {
        let mut forged = reply;
        forged[index] = replacement;
        seal(&mut forged);
        assert!(
            n.decode_response(FORWARD, &req, &forged).is_err(),
            "response field {index}"
        );
    }
    let mut forged = n.encode_response(FORWARD, &req, Outcome::Denied).unwrap();
    forged[159] = 1;
    seal(&mut forged);
    assert!(n.decode_response(FORWARD, &req, &forged).is_err());
}

#[test]
fn rechecksummed_bad_request_and_wrong_inner_identity_are_rejected() {
    let n = negotiated();
    let req = request(&n, 1, 7);
    for (index, replacement) in [(0, b'X'), (5, 2), (6, 1), (7, 1), (8, 99)] {
        let mut forged = req;
        forged[index] = replacement;
        seal(&mut forged);
        assert!(
            n.decode_request(FORWARD, &forged).is_err(),
            "request field {index}"
        );
    }
    for inner in [
        encode(C, B, [1; 16], Kind::Read),
        encode(A, C, [1; 16], Kind::Read),
        encode(A, B, [0; 16], Kind::Read),
    ] {
        assert!(n.encode_request(FORWARD, &inner).is_err());
        let mut forged = req;
        forged[40..168].copy_from_slice(&inner);
        seal(&mut forged);
        assert!(n.decode_request(FORWARD, &forged).is_err());
    }
}

#[test]
fn all_outcomes_preserve_uncertainty_and_non_success_has_no_value() {
    let n = negotiated();
    let req = request(&n, 1, 7);
    let outcomes = [
        Outcome::Value(0),
        Outcome::Value(u64::MAX),
        Outcome::Denied,
        Outcome::Conflict,
        Outcome::Uncertain,
        Outcome::Unknown,
        Outcome::Full,
        Outcome::Unsupported,
        Outcome::Closed,
    ];
    for outcome in outcomes {
        let response = n.encode_response(FORWARD, &req, outcome).unwrap();
        assert_eq!(n.decode_response(FORWARD, &req, &response), Ok(outcome));
        if !matches!(outcome, Outcome::Value(_)) {
            assert_eq!(&response[152..160], &[0; 8]);
        }
    }
}

#[test]
fn recovery_in_fresh_session_returns_original_receipt_without_reapplying_write() {
    let mut core = Core::new(B, 16);
    assert!(core.enroll(A));
    assert!(core.grant(A, Capability::WriteFixture));
    let n = negotiated();
    let wire = WireSession::open(&mut core, A, B, PROTOCOL).unwrap();
    for (id, value) in [(1, 42), (2, 17)] {
        let inner = n.decode_request(FORWARD, &request(&n, id, value)).unwrap();
        assert_eq!(wire.handle(&mut core, &inner), Ok(Outcome::Value(value)));
    }
    assert!(wire.close(&mut core));
    let (mut c, a, b) = offers();
    c.binding = [77; 32];
    let fresh = NegotiatedSession::negotiate(c, &a, &b).unwrap();
    let wire = WireSession::open(&mut core, A, B, PROTOCOL).unwrap();
    let recovery = fresh
        .encode_request(FORWARD, &encode(A, B, [1; 16], Kind::Recover))
        .unwrap();
    let inner = fresh.decode_request(FORWARD, &recovery).unwrap();
    let outcome = wire.handle(&mut core, &inner).unwrap();
    assert_eq!(outcome, Outcome::Value(42));
    assert_eq!(core.value(), 17);
    let response = fresh.encode_response(FORWARD, &recovery, outcome).unwrap();
    assert_eq!(
        fresh.decode_response(FORWARD, &recovery, &response),
        Ok(Outcome::Value(42))
    );
    assert!(n.decode_response(FORWARD, &recovery, &response).is_err());
}

#[test]
fn oversized_or_noncanonical_profiles_fail_before_capability_selection() {
    let (c, a, mut b) = offers();
    b.profile.os_family = "x".repeat(65);
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let (c, a, mut b) = offers();
    b.profile.capabilities = (0..65)
        .map(|i| CapabilityProfile {
            id: format!("cap{i:02}"),
            version: 1,
            support: Support::Qualified,
        })
        .collect();
    assert!(NegotiatedSession::negotiate(c, &a, &b).is_err());
    let n = negotiated();
    let req = request(&n, 1, 7);
    let mut stale = req;
    stale[8] ^= 1;
    seal(&mut stale);
    assert!(matches!(
        n.decode_request(FORWARD, &stale),
        Err(SessionError::Session)
    ));
}

fn hex_bytes(s: &str) -> Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| u8::from_str_radix(std::str::from_utf8(x).unwrap(), 16).unwrap())
        .collect()
}
#[test]
fn fixed_frames_match_independent_specification_vectors() {
    let n = negotiated();
    assert_eq!(
        n.id().as_slice(),
        hex_bytes("1c52782e43d1e1f1221bcdec7274c9676dfede8f7ed6527a97ffd6c030aa4b05")
    );
    let req=hex_bytes("52515331000100001c52782e43d1e1f1221bcdec7274c9676dfede8f7ed6527a97ffd6c030aa4b0552444331000102000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0101010101010101010101010101010100000000000000070250223ceab8d308d75e7dac83bbe63a71190b3ca5de1af21d48ffcd870252f744a8fe3470deb3befb662195a38912c4e461c9f9e47ba24311dc86f84a82953d");
    let reply=hex_bytes("52445232000100000c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b010101010101010101010101010101011c52782e43d1e1f1221bcdec7274c9676dfede8f7ed6527a97ffd6c030aa4b05faff0170f926477c1b9f72dadb0bfc686bbfbcfa7e327595885840f8e6c6a1c60000000000000007f3f9eb591ffbc69a661c4c5c3f93f0bf684dcbf64b75928a211a07de3ff3812b");
    assert!(n.decode_request(FORWARD, &req).is_ok());
    assert_eq!(
        n.decode_response(FORWARD, &req, &reply),
        Ok(Outcome::Value(7))
    );
    assert_eq!(
        n.encode_response(FORWARD, &req, Outcome::Value(7))
            .unwrap()
            .as_slice(),
        reply
    );
    let req=hex_bytes("52515331000100001c52782e43d1e1f1221bcdec7274c9676dfede8f7ed6527a97ffd6c030aa4b0552444331000102000c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0101010101010101010101010101010100000000000000075e98ebd8c0f5ad4d9fcfc46f998c7764d4f9f6b1a4da916a148b12899f308e54627840ed19539ffbd2d1cea876cbea7e323c474bce062d91e4ea08adfd1997cf");
    let reply=hex_bytes("52445232000100000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c010101010101010101010101010101011c52782e43d1e1f1221bcdec7274c9676dfede8f7ed6527a97ffd6c030aa4b05ae12f3e2a0e5fd18571b706836a71a0f41809797d3a164ac73efc29fefd04ee500000000000000079b1da52768333fac63ab2ce4ca98cf6c1a518141990cb6393f15b5304f0c33a3");
    assert!(n.decode_request(REVERSE, &req).is_ok());
    assert_eq!(
        n.decode_response(REVERSE, &req, &reply),
        Ok(Outcome::Value(7))
    );
    assert_eq!(
        n.encode_response(REVERSE, &req, Outcome::Value(7))
            .unwrap()
            .as_slice(),
        reply
    );
}

use rdc_connect_core::device_profile::{CapabilityProfile, ConnectionMode, DeviceProfile, Support};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, NegotiatedCapability, NegotiatedSession, SessionError, SessionOffer,
    REQUEST_LEN, RESPONSE_LEN,
};
use rdc_connect_core::wire::{self, Kind, FRAME_LEN};
use rdc_connect_core::{OperationId, Outcome, PeerId, PROTOCOL};
use sha2::{Digest, Sha256};

const READ_ID: &str = "rdc.fixture.read";
const WRITE_ID: &str = "rdc.fixture.write";

fn capability(id: &str, version: u16, support: Support) -> CapabilityProfile {
    CapabilityProfile {
        id: id.to_owned(),
        version,
        support,
    }
}

fn read_write_capabilities() -> Vec<CapabilityProfile> {
    vec![
        capability(READ_ID, 1, Support::Qualified),
        capability(WRITE_ID, 1, Support::Qualified),
    ]
}

fn read_only_capabilities() -> Vec<CapabilityProfile> {
    vec![capability(READ_ID, 1, Support::Qualified)]
}

fn make_profile(
    transport_peer: PeerId,
    target: PeerId,
    mode: ConnectionMode,
    adapter_id: Option<&str>,
    capabilities: Vec<CapabilityProfile>,
) -> DeviceProfile {
    DeviceProfile {
        schema_version: 1,
        transport_peer,
        target,
        mode,
        os_family: "fixture-os".to_owned(),
        os_version: "1.0".to_owned(),
        architecture: "arm64".to_owned(),
        device_family: "fixture-device".to_owned(),
        adapter_id: adapter_id.map(str::to_owned),
        capabilities,
    }
}

fn base_channel() -> ChannelContext {
    ChannelContext {
        initiator: [0x11; 32],
        responder: [0x22; 32],
        initiator_target: [0x11; 32],
        responder_target: [0x22; 32],
        binding: [0x33; 32],
    }
}

fn base_offers(channel: &ChannelContext) -> (SessionOffer, SessionOffer) {
    let initiator = SessionOffer {
        protocol: PROTOCOL,
        nonce: [0x44; 32],
        profile: make_profile(
            channel.initiator,
            channel.initiator_target,
            ConnectionMode::NativePeer,
            None,
            read_write_capabilities(),
        ),
    };
    let responder = SessionOffer {
        protocol: PROTOCOL,
        nonce: [0x55; 32],
        profile: make_profile(
            channel.responder,
            channel.responder_target,
            ConnectionMode::NativePeer,
            None,
            read_write_capabilities(),
        ),
    };
    (initiator, responder)
}

fn base_session() -> (
    NegotiatedSession,
    ChannelContext,
    SessionOffer,
    SessionOffer,
) {
    let channel = base_channel();
    let (initiator, responder) = base_offers(&channel);
    let session = NegotiatedSession::negotiate(channel, &initiator, &responder)
        .expect("valid fixture offers must negotiate");
    (session, channel, initiator, responder)
}

fn negotiation_error(
    channel: ChannelContext,
    initiator: &SessionOffer,
    responder: &SessionOffer,
) -> SessionError {
    match NegotiatedSession::negotiate(channel, initiator, responder) {
        Ok(_) => panic!("negotiation unexpectedly succeeded"),
        Err(error) => error,
    }
}

fn route(channel: &ChannelContext, direction: Direction) -> (PeerId, PeerId) {
    match direction {
        Direction::InitiatorToResponder => (channel.initiator, channel.responder_target),
        Direction::ResponderToInitiator => (channel.responder, channel.initiator_target),
    }
}

fn inner_for(
    channel: &ChannelContext,
    direction: Direction,
    id: OperationId,
    kind: Kind,
) -> [u8; FRAME_LEN] {
    let (sender, target) = route(channel, direction);
    wire::encode(sender, target, id, kind)
}

fn reseal_request(frame: &mut [u8; REQUEST_LEN]) {
    let digest = Sha256::digest(&frame[..168]);
    frame[168..200].copy_from_slice(&digest);
}

fn reseal_response(frame: &mut [u8; RESPONSE_LEN]) {
    let digest = Sha256::digest(&frame[..160]);
    frame[160..192].copy_from_slice(&digest);
}

fn forge_request(session: &NegotiatedSession, inner: [u8; FRAME_LEN]) -> [u8; REQUEST_LEN] {
    let mut frame = [0u8; REQUEST_LEN];
    frame[..4].copy_from_slice(b"RQS1");
    frame[4..6].copy_from_slice(&PROTOCOL.to_be_bytes());
    frame[8..40].copy_from_slice(&session.id());
    frame[40..168].copy_from_slice(&inner);
    reseal_request(&mut frame);
    frame
}

#[test]
fn valid_session_round_trips_requests_and_recovers_in_both_directions() {
    let (session, channel, _, _) = base_session();
    assert_eq!(session.capabilities().len(), 2);

    let id = [0x71; 16];
    for direction in [
        Direction::InitiatorToResponder,
        Direction::ResponderToInitiator,
    ] {
        for kind in [Kind::Read, Kind::Write(u64::MAX), Kind::Recover] {
            let inner = inner_for(&channel, direction, id, kind);
            let envelope = session
                .encode_request(direction, &inner)
                .expect("valid request must encode");
            assert_eq!(envelope.len(), REQUEST_LEN);
            assert_eq!(&envelope[..4], b"RQS1");
            assert_eq!(
                session
                    .decode_request(direction, &envelope)
                    .expect("valid request must decode"),
                inner
            );
        }
    }
}

#[test]
fn capability_intersection_requires_exact_version_and_qualified_support() {
    let channel = base_channel();
    let initiator = SessionOffer {
        protocol: PROTOCOL,
        nonce: [0x44; 32],
        profile: make_profile(
            channel.initiator,
            channel.initiator_target,
            ConnectionMode::NativePeer,
            None,
            vec![
                capability(READ_ID, 1, Support::Qualified),
                capability(WRITE_ID, 1, Support::Qualified),
                capability("vendor.exact", 2, Support::Qualified),
                capability("vendor.support", 1, Support::ReferenceOnly),
            ],
        ),
    };
    let responder = SessionOffer {
        protocol: PROTOCOL,
        nonce: [0x55; 32],
        profile: make_profile(
            channel.responder,
            channel.responder_target,
            ConnectionMode::NativePeer,
            None,
            vec![
                capability(READ_ID, 1, Support::Qualified),
                capability(WRITE_ID, 2, Support::Qualified),
                capability("vendor.exact", 2, Support::Qualified),
                capability("vendor.support", 1, Support::Qualified),
            ],
        ),
    };

    let session = NegotiatedSession::negotiate(channel, &initiator, &responder)
        .expect("common qualified capabilities exist");
    let expected = [
        NegotiatedCapability {
            id: READ_ID.to_owned(),
            version: 1,
        },
        NegotiatedCapability {
            id: "vendor.exact".to_owned(),
            version: 2,
        },
    ];
    assert_eq!(session.capabilities(), &expected[..]);

    let id = [0x72; 16];
    let read = inner_for(&channel, Direction::InitiatorToResponder, id, Kind::Read);
    assert!(session
        .encode_request(Direction::InitiatorToResponder, &read)
        .is_ok());

    let write = inner_for(
        &channel,
        Direction::InitiatorToResponder,
        id,
        Kind::Write(1),
    );
    assert_eq!(
        session
            .encode_request(Direction::InitiatorToResponder, &write)
            .err(),
        Some(SessionError::Capabilities)
    );

    let empty_initiator = SessionOffer {
        profile: make_profile(
            channel.initiator,
            channel.initiator_target,
            ConnectionMode::NativePeer,
            None,
            vec![capability(READ_ID, 1, Support::Qualified)],
        ),
        ..initiator
    };
    let empty_responder = SessionOffer {
        profile: make_profile(
            channel.responder,
            channel.responder_target,
            ConnectionMode::NativePeer,
            None,
            vec![capability(READ_ID, 1, Support::Unavailable)],
        ),
        ..responder
    };
    assert_eq!(
        negotiation_error(channel, &empty_initiator, &empty_responder),
        SessionError::Capabilities
    );
}

#[test]
fn invalid_negotiation_inputs_are_rejected() {
    let channel = base_channel();
    let (initiator, responder) = base_offers(&channel);

    let mut bad = initiator.clone();
    bad.protocol = PROTOCOL + 1;
    assert_eq!(
        negotiation_error(channel, &bad, &responder),
        SessionError::Protocol
    );
    let mut bad = responder.clone();
    bad.protocol = PROTOCOL + 1;
    assert_eq!(
        negotiation_error(channel, &initiator, &bad),
        SessionError::Protocol
    );

    let mut bad_channel = channel;
    bad_channel.initiator = [0u8; 32];
    assert_eq!(
        negotiation_error(bad_channel, &initiator, &responder),
        SessionError::Identity
    );
    let mut bad_channel = channel;
    bad_channel.responder = bad_channel.initiator;
    assert_eq!(
        negotiation_error(bad_channel, &initiator, &responder),
        SessionError::Identity
    );

    let mut bad = initiator.clone();
    bad.profile.transport_peer = [0x77; 32];
    assert!(matches!(
        negotiation_error(channel, &bad, &responder),
        SessionError::Profile(_)
    ));

    let mut bad_channel = channel;
    bad_channel.initiator_target = [0x66; 32];
    assert_eq!(
        negotiation_error(bad_channel, &initiator, &responder),
        SessionError::Target
    );

    let mut bad_channel = channel;
    bad_channel.binding = [0u8; 32];
    assert_eq!(
        negotiation_error(bad_channel, &initiator, &responder),
        SessionError::Channel
    );

    let mut bad = initiator.clone();
    bad.nonce = [0u8; 32];
    assert_eq!(
        negotiation_error(channel, &bad, &responder),
        SessionError::Nonce
    );
    let mut bad = responder.clone();
    bad.nonce = initiator.nonce;
    assert_eq!(
        negotiation_error(channel, &initiator, &bad),
        SessionError::Nonce
    );
}

#[test]
fn session_transcript_binds_metadata_channel_and_nonces() {
    let (session, channel, initiator, responder) = base_session();
    let baseline = session.id();

    let mut changed_channel = channel;
    changed_channel.binding = [0x34; 32];
    let (changed_initiator, changed_responder) = base_offers(&changed_channel);
    let changed =
        NegotiatedSession::negotiate(changed_channel, &changed_initiator, &changed_responder)
            .expect("changed binding remains valid");
    assert_ne!(changed.id(), baseline);

    let mut changed_initiator = initiator.clone();
    changed_initiator.nonce = [0x46; 32];
    let changed = NegotiatedSession::negotiate(channel, &changed_initiator, &responder)
        .expect("changed initiator nonce remains valid");
    assert_ne!(changed.id(), baseline);

    let mut changed_responder = responder.clone();
    changed_responder.nonce = [0x56; 32];
    let changed = NegotiatedSession::negotiate(channel, &initiator, &changed_responder)
        .expect("changed responder nonce remains valid");
    assert_ne!(changed.id(), baseline);

    let mut changed_metadata = initiator.clone();
    changed_metadata.profile.os_version = "1.0.1".to_owned();
    let changed = NegotiatedSession::negotiate(channel, &changed_metadata, &responder)
        .expect("changed metadata remains valid");
    assert_ne!(changed.id(), baseline);

    let mut left = initiator;
    let mut right = responder;
    left.profile
        .capabilities
        .push(capability("vendor.extra", 1, Support::ReferenceOnly));
    right
        .profile
        .capabilities
        .push(capability("vendor.extra", 1, Support::Unavailable));
    let first = NegotiatedSession::negotiate(channel, &left, &right)
        .expect("non-qualified metadata remains valid");

    let mut changed_right = right;
    changed_right.profile.capabilities[2].support = Support::ReferenceOnly;
    let second = NegotiatedSession::negotiate(channel, &left, &changed_right)
        .expect("changed support metadata remains valid");
    assert_eq!(first.capabilities(), second.capabilities());
    assert_ne!(first.id(), second.id());
}

#[test]
fn adapter_transport_identity_can_differ_from_target() {
    let mut channel = base_channel();
    let adapter_target = [0x66; 32];
    channel.responder_target = adapter_target;

    let initiator = SessionOffer {
        protocol: PROTOCOL,
        nonce: [0x44; 32],
        profile: make_profile(
            channel.initiator,
            channel.initiator_target,
            ConnectionMode::NativePeer,
            None,
            read_write_capabilities(),
        ),
    };
    let responder = SessionOffer {
        protocol: PROTOCOL,
        nonce: [0x55; 32],
        profile: make_profile(
            channel.responder,
            adapter_target,
            ConnectionMode::DirectAdapter,
            Some("rdc.fixture.adapter"),
            read_write_capabilities(),
        ),
    };

    assert_ne!(responder.profile.transport_peer, responder.profile.target);
    assert!(responder.profile.validate(channel.responder).is_ok());
    let session = NegotiatedSession::negotiate(channel, &initiator, &responder)
        .expect("adapter transport and target may differ");

    let id = [0x73; 16];
    for direction in [
        Direction::InitiatorToResponder,
        Direction::ResponderToInitiator,
    ] {
        let inner = inner_for(&channel, direction, id, Kind::Read);
        let envelope = session
            .encode_request(direction, &inner)
            .expect("adapter request must encode");
        assert_eq!(
            session
                .decode_request(direction, &envelope)
                .expect("adapter request must decode"),
            inner
        );
    }
}

#[test]
fn request_envelopes_reject_lengths_corruption_and_semantic_forgeries() {
    let (session, channel, initiator, responder) = base_session();
    let id = [0x74; 16];
    let inner = inner_for(
        &channel,
        Direction::InitiatorToResponder,
        id,
        Kind::Write(77),
    );
    let valid = session
        .encode_request(Direction::InitiatorToResponder, &inner)
        .expect("valid request");

    for length in 0..REQUEST_LEN {
        assert_eq!(
            session
                .decode_request(Direction::InitiatorToResponder, &valid[..length])
                .err(),
            Some(SessionError::Length),
            "prefix length {length}"
        );
    }
    for tail in 0..=u8::MAX {
        let mut extended = valid.to_vec();
        extended.push(tail);
        assert_eq!(
            session
                .decode_request(Direction::InitiatorToResponder, &extended)
                .err(),
            Some(SessionError::Length)
        );
    }
    for index in 0..REQUEST_LEN {
        let mut corrupted = valid;
        corrupted[index] ^= 1;
        assert!(
            session
                .decode_request(Direction::InitiatorToResponder, &corrupted)
                .is_err(),
            "request byte {index}"
        );
    }

    let mut forged = valid;
    forged[8..40].copy_from_slice(&[0u8; 32]);
    reseal_request(&mut forged);
    assert_eq!(
        session
            .decode_request(Direction::InitiatorToResponder, &forged)
            .err(),
        Some(SessionError::Session)
    );

    let mut forged = valid;
    forged[6] = 1;
    reseal_request(&mut forged);
    assert_eq!(
        session
            .decode_request(Direction::InitiatorToResponder, &forged)
            .err(),
        Some(SessionError::Reserved)
    );

    let mut forged = valid;
    forged[4..6].copy_from_slice(&2u16.to_be_bytes());
    reseal_request(&mut forged);
    assert_eq!(
        session
            .decode_request(Direction::InitiatorToResponder, &forged)
            .err(),
        Some(SessionError::Protocol)
    );

    let mut forged = valid;
    forged[0] ^= 1;
    reseal_request(&mut forged);
    assert_eq!(
        session
            .decode_request(Direction::InitiatorToResponder, &forged)
            .err(),
        Some(SessionError::Magic)
    );

    let reverse_inner = inner_for(&channel, Direction::ResponderToInitiator, id, Kind::Read);
    let forged = forge_request(&session, reverse_inner);
    assert_eq!(
        session
            .decode_request(Direction::InitiatorToResponder, &forged)
            .err(),
        Some(SessionError::Direction)
    );
    assert_eq!(
        session
            .encode_request(Direction::InitiatorToResponder, &reverse_inner)
            .err(),
        Some(SessionError::Direction)
    );

    let forged = forge_request(&session, [0u8; FRAME_LEN]);
    assert!(matches!(
        session.decode_request(Direction::InitiatorToResponder, &forged),
        Err(SessionError::Wire(_))
    ));

    let wrong_target = wire::encode(channel.initiator, [0x77; 32], id, Kind::Read);
    let forged = forge_request(&session, wrong_target);
    assert!(matches!(
        session.decode_request(Direction::InitiatorToResponder, &forged),
        Err(SessionError::Wire(_))
    ));

    for length in 0..FRAME_LEN {
        assert_eq!(
            session
                .encode_request(Direction::InitiatorToResponder, &inner[..length])
                .err(),
            Some(SessionError::Length)
        );
    }
    let mut extended_inner = inner.to_vec();
    extended_inner.push(0);
    assert_eq!(
        session
            .encode_request(Direction::InitiatorToResponder, &extended_inner)
            .err(),
        Some(SessionError::Length)
    );

    let mut read_only_initiator = initiator;
    let mut read_only_responder = responder;
    read_only_initiator.profile.capabilities = read_only_capabilities();
    read_only_responder.profile.capabilities = read_only_capabilities();
    let read_only =
        NegotiatedSession::negotiate(channel, &read_only_initiator, &read_only_responder)
            .expect("read-only session");

    let forged = forge_request(&read_only, inner);
    assert_eq!(
        read_only
            .decode_request(Direction::InitiatorToResponder, &forged)
            .err(),
        Some(SessionError::Capabilities)
    );

    let recover = inner_for(&channel, Direction::InitiatorToResponder, id, Kind::Recover);
    let recover_envelope = read_only
        .encode_request(Direction::InitiatorToResponder, &recover)
        .expect("recover does not require write capability");
    assert_eq!(
        read_only
            .decode_request(Direction::InitiatorToResponder, &recover_envelope)
            .expect("valid recover envelope"),
        recover
    );
}

#[test]
fn all_outcomes_round_trip_in_both_directions() {
    let (session, channel, _, _) = base_session();
    let outcomes = [
        Outcome::Value(0),
        Outcome::Value(1),
        Outcome::Value(u64::MAX),
        Outcome::Denied,
        Outcome::Conflict,
        Outcome::Uncertain,
        Outcome::Unknown,
        Outcome::Full,
        Outcome::Unsupported,
        Outcome::Closed,
    ];

    for direction in [
        Direction::InitiatorToResponder,
        Direction::ResponderToInitiator,
    ] {
        let inner = inner_for(&channel, direction, [0x75; 16], Kind::Write(5));
        let request = session
            .encode_request(direction, &inner)
            .expect("request for outcomes");

        for outcome in outcomes {
            let response = session
                .encode_response(direction, &request, outcome)
                .expect("outcome must encode");
            assert_eq!(response.len(), RESPONSE_LEN);
            assert_eq!(&response[..4], b"RDR2");
            assert_eq!(
                session
                    .decode_response(direction, &request, &response)
                    .expect("outcome must decode"),
                outcome
            );
            if !matches!(outcome, Outcome::Value(_)) {
                assert_eq!(&response[152..160], &[0u8; 8]);
            }
        }
    }
}

#[test]
fn responses_reject_lengths_corruption_and_semantic_forgeries() {
    let (session, channel, initiator, responder) = base_session();
    let direction = Direction::InitiatorToResponder;
    let id = [0x76; 16];
    let inner = inner_for(&channel, direction, id, Kind::Write(11));
    let request = session
        .encode_request(direction, &inner)
        .expect("request for response");
    let response = session
        .encode_response(direction, &request, Outcome::Value(123))
        .expect("response");

    for length in 0..RESPONSE_LEN {
        assert_eq!(
            session
                .decode_response(direction, &request, &response[..length])
                .err(),
            Some(SessionError::Length),
            "response prefix {length}"
        );
    }
    for tail in 0..=u8::MAX {
        let mut extended = response.to_vec();
        extended.push(tail);
        assert_eq!(
            session
                .decode_response(direction, &request, &extended)
                .err(),
            Some(SessionError::Length)
        );
    }
    for index in 0..RESPONSE_LEN {
        let mut corrupted = response;
        corrupted[index] ^= 1;
        assert!(
            session
                .decode_response(direction, &request, &corrupted)
                .is_err(),
            "response byte {index}"
        );
    }

    let mut forged = response;
    forged[88..120].copy_from_slice(&[0u8; 32]);
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Session)
    );

    let mut forged = response;
    forged[72] ^= 1;
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Operation)
    );

    let mut forged = response;
    forged[8..40].copy_from_slice(&response[40..72]);
    forged[40..72].copy_from_slice(&response[8..40]);
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Direction)
    );

    let mut forged = response;
    forged[40] ^= 1;
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Identity)
    );

    let mut forged = response;
    forged[120] ^= 1;
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Digest)
    );

    let mut forged = response;
    forged[6] = 8;
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Outcome)
    );

    let mut forged = response;
    forged[7] = 1;
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Reserved)
    );

    let denied = session
        .encode_response(direction, &request, Outcome::Denied)
        .expect("denied response");
    let mut forged = denied;
    forged[159] = 1;
    reseal_response(&mut forged);
    assert_eq!(
        session.decode_response(direction, &request, &forged).err(),
        Some(SessionError::Value)
    );

    let changed_value_inner = inner_for(&channel, direction, id, Kind::Write(12));
    let changed_value_request = session
        .encode_request(direction, &changed_value_inner)
        .expect("changed value request");
    assert_eq!(
        session
            .decode_response(direction, &changed_value_request, &response)
            .err(),
        Some(SessionError::Digest)
    );

    let changed_kind_inner = inner_for(&channel, direction, id, Kind::Read);
    let changed_kind_request = session
        .encode_request(direction, &changed_kind_inner)
        .expect("changed kind request");
    assert_eq!(
        session
            .decode_response(direction, &changed_kind_request, &response)
            .err(),
        Some(SessionError::Digest)
    );

    let reverse_inner = inner_for(
        &channel,
        Direction::ResponderToInitiator,
        id,
        Kind::Write(11),
    );
    let reverse_request = session
        .encode_request(Direction::ResponderToInitiator, &reverse_inner)
        .expect("reverse request");
    let reverse_response = session
        .encode_response(
            Direction::ResponderToInitiator,
            &reverse_request,
            Outcome::Denied,
        )
        .expect("reverse response");
    assert_eq!(
        session
            .decode_response(direction, &request, &reverse_response)
            .err(),
        Some(SessionError::Direction)
    );

    let mut next_initiator = initiator;
    next_initiator.nonce = [0x46; 32];
    let next_session =
        NegotiatedSession::negotiate(channel, &next_initiator, &responder).expect("fresh session");
    let next_request = next_session
        .encode_request(direction, &inner)
        .expect("request in fresh session");
    assert_eq!(
        next_session
            .decode_response(direction, &next_request, &response)
            .err(),
        Some(SessionError::Session)
    );
}

#[test]
fn fresh_session_recovers_old_operation_without_replaying_write() {
    let (old_session, channel, initiator, responder) = base_session();
    let operation = [0x77; 16];
    let write_inner = inner_for(
        &channel,
        Direction::InitiatorToResponder,
        operation,
        Kind::Write(99),
    );
    let old_request = old_session
        .encode_request(Direction::InitiatorToResponder, &write_inner)
        .expect("old write request");
    let old_response = old_session
        .encode_response(
            Direction::InitiatorToResponder,
            &old_request,
            Outcome::Value(99),
        )
        .expect("old write response");

    let mut next_initiator = initiator;
    next_initiator.nonce = [0x47; 32];
    next_initiator.profile.capabilities = read_only_capabilities();
    let mut next_responder = responder;
    next_responder.nonce = [0x57; 32];
    next_responder.profile.capabilities = read_only_capabilities();

    let next_session = NegotiatedSession::negotiate(channel, &next_initiator, &next_responder)
        .expect("fresh read-only session");
    assert_ne!(next_session.id(), old_session.id());
    assert_eq!(
        next_session
            .decode_request(Direction::InitiatorToResponder, &old_request)
            .err(),
        Some(SessionError::Session)
    );

    let recover_inner = inner_for(
        &channel,
        Direction::InitiatorToResponder,
        operation,
        Kind::Recover,
    );
    let recover_request = next_session
        .encode_request(Direction::InitiatorToResponder, &recover_inner)
        .expect("recover envelope without write capability");
    let decoded = next_session
        .decode_request(Direction::InitiatorToResponder, &recover_request)
        .expect("fresh recover envelope");
    assert_eq!(decoded, recover_inner);
    assert_ne!(decoded, write_inner);

    assert_eq!(
        next_session.capabilities(),
        &[NegotiatedCapability {
            id: READ_ID.to_owned(),
            version: 1,
        },]
    );
    assert!(next_session
        .decode_response(
            Direction::InitiatorToResponder,
            &recover_request,
            &old_response,
        )
        .is_err());
}

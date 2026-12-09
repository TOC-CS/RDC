#![cfg(unix)]
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::offer_handshake::{exchange, Role};
use rdc_connect_core::session_exchange::{
    ChannelContext, Direction, SessionOffer, REQUEST_LEN, RESPONSE_LEN,
};
use rdc_connect_core::wire::{encode, Kind, WireSession};
use rdc_connect_core::{Capability, Core, Outcome, PROTOCOL};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const A: [u8; 32] = [11; 32];
const B: [u8; 32] = [22; 32];
fn offer(peer: [u8; 32], nonce: u8) -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [nonce; 32],
        profile: DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: peer,
            target: peer,
            mode: ConnectionMode::NativePeer,
            os_family: "fixture".into(),
            os_version: "1".into(),
            architecture: "native".into(),
            device_family: "test".into(),
            adapter_id: None,
            capabilities: vec![CapabilityProfile {
                id: "rdc.fixture.read".into(),
                version: 1,
                support: Support::Qualified,
            }],
        },
    }
}
fn channel() -> ChannelContext {
    ChannelContext {
        initiator: A,
        responder: B,
        initiator_target: A,
        responder_target: B,
        binding: [33; 32],
    }
}
fn pair() -> (UnixStream, UnixStream) {
    let (a, b) = UnixStream::pair().unwrap();
    for s in [&a, &b] {
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    (a, b)
}
fn serve_read(
    stream: &mut UnixStream,
    session: &rdc_connect_core::session_exchange::NegotiatedSession,
    direction: Direction,
    local: [u8; 32],
    remote: [u8; 32],
) {
    let mut core = Core::new(local, 8);
    assert!(core.enroll(remote));
    assert!(core.grant(remote, Capability::ReadFixture));
    let wire = WireSession::open(&mut core, remote, local, PROTOCOL).unwrap();
    let mut req = [0; REQUEST_LEN];
    stream.read_exact(&mut req).unwrap();
    let inner = session.decode_request(direction, &req).unwrap();
    let outcome = wire.handle(&mut core, &inner).unwrap();
    assert_eq!(outcome, Outcome::Value(0));
    let resp = session.encode_response(direction, &req, outcome).unwrap();
    stream.write_all(&resp).unwrap();
    assert!(wire.close(&mut core));
}
fn send_read(
    stream: &mut UnixStream,
    session: &rdc_connect_core::session_exchange::NegotiatedSession,
    direction: Direction,
    local: [u8; 32],
    remote: [u8; 32],
) {
    let req = session
        .encode_request(direction, &encode(local, remote, [1; 16], Kind::Read))
        .unwrap();
    stream.write_all(&req).unwrap();
    let mut resp = [0; RESPONSE_LEN];
    stream.read_exact(&mut resp).unwrap();
    assert_eq!(
        session.decode_response(direction, &req, &resp),
        Ok(Outcome::Value(0))
    );
}
#[test]
fn native_socket_pair_negotiates_and_transfers_bound_fixture_reads_both_ways() {
    let (mut a, mut b) = pair();
    let handle = std::thread::spawn(move || {
        let x = exchange(&mut b, Role::Responder, channel(), &offer(B, 5)).unwrap();
        serve_read(&mut b, x.session(), Direction::InitiatorToResponder, B, A);
        send_read(&mut b, x.session(), Direction::ResponderToInitiator, B, A);
        x.session().id()
    });
    let x = exchange(&mut a, Role::Initiator, channel(), &offer(A, 4)).unwrap();
    send_read(&mut a, x.session(), Direction::InitiatorToResponder, A, B);
    serve_read(&mut a, x.session(), Direction::ResponderToInitiator, A, B);
    assert_eq!(x.session().id(), handle.join().unwrap());
}
#[test]
fn native_socket_pair_rejects_mismatched_transcript_binding() {
    let (mut a, mut b) = pair();
    let handle = std::thread::spawn(move || {
        let mut c = channel();
        c.binding = [99; 32];
        exchange(&mut b, Role::Responder, c, &offer(B, 5)).is_err()
    });
    assert!(exchange(&mut a, Role::Initiator, channel(), &offer(A, 4)).is_err());
    assert!(handle.join().unwrap());
}

use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::offer_handshake::{exchange, HandshakeError, Role};
use rdc_connect_core::offer_wire::encode_offer;
use rdc_connect_core::session_exchange::{ChannelContext, NegotiatedSession, SessionOffer};
use rdc_connect_core::PROTOCOL;
use std::io::{self, Cursor, Read, Write};

fn offer(peer: u8, nonce: u8) -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [nonce; 32],
        profile: DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: [peer; 32],
            target: [peer; 32],
            mode: ConnectionMode::NativePeer,
            os_family: "macOS".into(),
            os_version: "12.7.6".into(),
            architecture: "x86_64".into(),
            device_family: "desktop".into(),
            adapter_id: None,
            capabilities: vec![CapabilityProfile {
                id: "rdc.fixture.read".into(),
                version: 1,
                support: Support::Qualified,
            }],
        },
    }
}
fn context() -> ChannelContext {
    ChannelContext {
        initiator: [1; 32],
        responder: [2; 32],
        initiator_target: [1; 32],
        responder_target: [2; 32],
        binding: [9; 32],
    }
}
fn framed(o: &SessionOffer) -> Vec<u8> {
    let bytes = encode_offer(o, o.profile.transport_peer, o.profile.target).unwrap();
    let mut result = (bytes.len() as u16).to_be_bytes().to_vec();
    result.extend(bytes);
    result
}
fn confirm(magic: &[u8; 4], id: [u8; 32]) -> Vec<u8> {
    let mut v = magic.to_vec();
    v.extend(id);
    v
}
struct Script {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
    flushes: usize,
    fail_flush: bool,
}
impl Script {
    fn new(input: Vec<u8>) -> Self {
        Self {
            input: Cursor::new(input),
            output: vec![],
            flushes: 0,
            fail_flush: false,
        }
    }
}
impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(3);
        self.input.read(&mut buf[..n])
    }
}
impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(2);
        self.output.extend_from_slice(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        if self.fail_flush {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        } else {
            Ok(())
        }
    }
}

#[test]
fn both_roles_exact_stream_and_following_bytes() {
    let a = offer(1, 3);
    let b = offer(2, 4);
    let c = context();
    let id = NegotiatedSession::negotiate(c, &a, &b).unwrap().id();
    for (role, local, remote, incoming, outgoing) in [
        (Role::Initiator, &a, &b, b"SCR1", b"SCI1"),
        (Role::Responder, &b, &a, b"SCI1", b"SCR1"),
    ] {
        let mut input = framed(remote);
        input.extend(confirm(incoming, id));
        input.extend(b"NEXT");
        let mut stream = Script::new(input);
        let result = exchange(&mut stream, role, c, local).unwrap();
        assert_eq!(result.channel(), c);
        assert_eq!(result.initiator_offer(), &a);
        assert_eq!(result.responder_offer(), &b);
        assert_eq!(result.session().id(), id);
        let mut expected = framed(local);
        expected.extend(confirm(outgoing, id));
        assert_eq!(stream.output, expected);
        assert_eq!(stream.flushes, 2);
        let mut next = [0; 4];
        stream.read_exact(&mut next).unwrap();
        assert_eq!(&next, b"NEXT");
    }
}
#[test]
fn invalid_pins_and_channel_fail_before_any_io() {
    let mut stream = Script::new(vec![7; 20]);
    assert!(exchange(&mut stream, Role::Initiator, context(), &offer(2, 4)).is_err());
    assert_eq!(stream.input.position(), 0);
    assert!(stream.output.is_empty());
    assert_eq!(stream.flushes, 0);
    let mut c = context();
    c.binding = [0; 32];
    assert_eq!(
        exchange(&mut stream, Role::Initiator, c, &offer(1, 3)).unwrap_err(),
        HandshakeError::Channel
    );
    assert_eq!(stream.input.position(), 0);
    assert!(stream.output.is_empty());
}
#[test]
fn malformed_confirmations_and_frames_fail() {
    let a = offer(1, 3);
    let b = offer(2, 4);
    let c = context();
    let id = NegotiatedSession::negotiate(c, &a, &b).unwrap().id();
    for confirmation in [
        confirm(b"SCI1", id),
        confirm(b"SCR1", [8; 32]),
        confirm(b"SCR1", id)[..35].to_vec(),
    ] {
        let mut input = framed(&b);
        input.extend(confirmation);
        assert!(exchange(&mut Script::new(input), Role::Initiator, c, &a).is_err());
    }
    for input in [vec![0, 0], vec![0xff, 0xff], vec![0, 5, 1, 2], vec![0]] {
        assert!(exchange(&mut Script::new(input), Role::Responder, c, &b).is_err());
    }
}
#[test]
fn flush_error_is_not_success() {
    let mut stream = Script::new(vec![]);
    stream.fail_flush = true;
    assert_eq!(
        exchange(&mut stream, Role::Initiator, context(), &offer(1, 3)).unwrap_err(),
        HandshakeError::Io(io::ErrorKind::BrokenPipe)
    );
}

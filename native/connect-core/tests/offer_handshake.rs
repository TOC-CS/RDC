use std::convert::TryFrom;
use std::io::{self, ErrorKind, Read, Write};

use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::offer_handshake::{exchange, HandshakeError, Role};
use rdc_connect_core::offer_wire::{encode_offer, MAX_OFFER_LEN};
use rdc_connect_core::session_exchange::{ChannelContext, NegotiatedSession, SessionOffer};
use rdc_connect_core::{PeerId, PROTOCOL};

const A: PeerId = [0x11; 32];
const B: PeerId = [0x22; 32];
const C: PeerId = [0x33; 32];

fn native_profile(peer: PeerId, capability_ids: &[&str]) -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: peer,
        target: peer,
        mode: ConnectionMode::NativePeer,
        os_family: "test-os".to_owned(),
        os_version: "1".to_owned(),
        architecture: "test-arch".to_owned(),
        device_family: "test-device".to_owned(),
        adapter_id: None,
        capabilities: capability_ids
            .iter()
            .map(|id| CapabilityProfile {
                id: (*id).to_owned(),
                version: 1,
                support: Support::Qualified,
            })
            .collect(),
    }
}

fn offer(nonce: u8, peer: PeerId, capability_ids: &[&str]) -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [nonce; 32],
        profile: native_profile(peer, capability_ids),
    }
}

fn make_channel(binding: u8) -> ChannelContext {
    ChannelContext {
        initiator: A,
        responder: B,
        initiator_target: A,
        responder_target: B,
        binding: [binding; 32],
    }
}

fn negotiated_id(
    channel: ChannelContext,
    initiator: &SessionOffer,
    responder: &SessionOffer,
) -> [u8; 32] {
    NegotiatedSession::negotiate(channel, initiator, responder)
        .expect("valid fixture must negotiate")
        .id()
}

fn fixture() -> (ChannelContext, SessionOffer, SessionOffer, [u8; 32]) {
    let channel = make_channel(0x33);
    let initiator = offer(1, A, &["alpha", "beta"]);
    let responder = offer(2, B, &["alpha", "beta"]);
    let id = negotiated_id(channel, &initiator, &responder);
    (channel, initiator, responder, id)
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let len = u16::try_from(payload.len()).expect("test payload fits the wire length");
    let mut framed = Vec::with_capacity(2 + payload.len());
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(payload);
    framed
}

fn framed_offer(
    offer: &SessionOffer,
    authenticated_peer: PeerId,
    expected_target: PeerId,
) -> Vec<u8> {
    frame(&encode_offer(offer, authenticated_peer, expected_target).expect("valid test offer"))
}

fn confirmation(tag: &[u8; 4], id: [u8; 32]) -> [u8; 36] {
    let mut bytes = [0u8; 36];
    bytes[..4].copy_from_slice(tag);
    bytes[4..].copy_from_slice(&id);
    bytes
}

struct ScriptedStream {
    input: Vec<u8>,
    position: usize,
    output: Vec<u8>,
    max_read: usize,
    max_write: usize,
    reads: usize,
    writes: usize,
    flushes: usize,
    fail_reads: bool,
    fail_writes: bool,
    fail_flush_on: Option<usize>,
}

impl ScriptedStream {
    fn new(input: Vec<u8>) -> Self {
        Self {
            input,
            position: 0,
            output: Vec::new(),
            max_read: usize::MAX,
            max_write: usize::MAX,
            reads: 0,
            writes: 0,
            flushes: 0,
            fail_reads: false,
            fail_writes: false,
            fail_flush_on: None,
        }
    }

    fn fragmented(input: Vec<u8>, max_read: usize, max_write: usize) -> Self {
        let mut stream = Self::new(input);
        stream.max_read = max_read.max(1);
        stream.max_write = max_write.max(1);
        stream
    }

    fn remaining(&self) -> &[u8] {
        &self.input[self.position..]
    }
}

impl Read for ScriptedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        self.reads += 1;
        if self.fail_reads {
            return Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "injected read failure",
            ));
        }
        if self.position == self.input.len() {
            return Ok(0);
        }

        let count = buf
            .len()
            .min(self.max_read)
            .min(self.input.len() - self.position);
        buf[..count].copy_from_slice(&self.input[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

impl Write for ScriptedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        self.writes += 1;
        if self.fail_writes {
            return Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "injected write failure",
            ));
        }

        let count = buf.len().min(self.max_write);
        self.output.extend_from_slice(&buf[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        if self.fail_flush_on == Some(self.flushes) {
            Err(io::Error::other("injected flush failure"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn initiator_writes_exact_flight_and_leaves_following_bytes() {
    let (channel, local, remote, id) = fixture();

    let mut input = framed_offer(&remote, B, B);
    input.extend_from_slice(&confirmation(b"SCR1", id));
    input.extend_from_slice(b"next-initiator");

    let mut stream = ScriptedStream::fragmented(input, 5, 3);
    let exchanged = exchange(&mut stream, Role::Initiator, channel, &local)
        .expect("initiator exchange should succeed");

    assert_eq!(exchanged.channel(), channel);
    assert_eq!(exchanged.initiator_offer(), &local);
    assert_eq!(exchanged.responder_offer(), &remote);
    assert_eq!(exchanged.session().id(), id);
    assert!(!exchanged.session().capabilities().is_empty());

    let mut expected = framed_offer(&local, A, A);
    expected.extend_from_slice(&confirmation(b"SCI1", id));

    assert_eq!(&stream.output, &expected);
    assert_eq!(stream.flushes, 2);
    assert!(stream.reads > 2);
    assert!(stream.writes > 1);
    assert_eq!(stream.remaining(), &b"next-initiator"[..]);
}

#[test]
fn responder_reads_first_and_writes_exact_final_flight() {
    let (channel, initiator, responder, id) = fixture();

    let mut input = framed_offer(&initiator, A, A);
    input.extend_from_slice(&confirmation(b"SCI1", id));
    input.extend_from_slice(b"next-responder");

    let mut stream = ScriptedStream::fragmented(input, 2, 7);
    let exchanged = exchange(&mut stream, Role::Responder, channel, &responder)
        .expect("responder exchange should succeed");

    assert_eq!(exchanged.channel(), channel);
    assert_eq!(exchanged.initiator_offer(), &initiator);
    assert_eq!(exchanged.responder_offer(), &responder);
    assert_eq!(exchanged.session().id(), id);

    let mut expected = framed_offer(&responder, B, B);
    expected.extend_from_slice(&confirmation(b"SCR1", id));

    assert_eq!(&stream.output, &expected);
    assert_eq!(stream.flushes, 2);
    assert!(stream.reads > 2);
    assert!(stream.writes > 1);
    assert_eq!(stream.remaining(), &b"next-responder"[..]);
}

#[test]
fn wrong_confirmation_role_magic_and_id_are_rejected() {
    let (channel, local, remote, id) = fixture();
    let remote_frame = framed_offer(&remote, B, B);

    let mut input = remote_frame.clone();
    input.extend_from_slice(&confirmation(b"SCI1", id));
    let mut stream = ScriptedStream::new(input);
    assert_eq!(
        exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
        HandshakeError::Confirmation
    );

    let mut wrong_id = id;
    wrong_id[0] ^= 1;
    let mut input = remote_frame;
    input.extend_from_slice(&confirmation(b"SCR1", wrong_id));
    let mut stream = ScriptedStream::new(input);
    assert_eq!(
        exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
        HandshakeError::Confirmation
    );

    let mut input = framed_offer(&local, A, A);
    input.extend_from_slice(&confirmation(b"SCR1", id));
    let mut stream = ScriptedStream::new(input);
    assert_eq!(
        exchange(&mut stream, Role::Responder, channel, &remote).unwrap_err(),
        HandshakeError::Confirmation
    );
}

#[test]
fn invalid_lengths_truncation_and_malformed_payloads_are_rejected() {
    let (channel, local, remote, id) = fixture();

    let run = |input: Vec<u8>| {
        let mut stream = ScriptedStream::new(input);
        exchange(&mut stream, Role::Initiator, channel, &local)
    };

    assert_eq!(run(vec![0, 0]).unwrap_err(), HandshakeError::Length);

    let oversize = u16::try_from(MAX_OFFER_LEN + 1)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    assert_eq!(run(oversize).unwrap_err(), HandshakeError::Length);

    assert_eq!(
        run(vec![0]).unwrap_err(),
        HandshakeError::Io(ErrorKind::UnexpectedEof)
    );
    assert_eq!(
        run(vec![0, 4, 1, 2]).unwrap_err(),
        HandshakeError::Io(ErrorKind::UnexpectedEof)
    );
    assert!(matches!(
        run(frame(&[0])).unwrap_err(),
        HandshakeError::Offer(_)
    ));

    let mut truncated_confirmation = framed_offer(&remote, B, B);
    let full_confirmation = confirmation(b"SCR1", id);
    truncated_confirmation.extend_from_slice(&full_confirmation[..35]);
    assert_eq!(
        run(truncated_confirmation).unwrap_err(),
        HandshakeError::Io(ErrorKind::UnexpectedEof)
    );
}

#[test]
fn invalid_local_metadata_and_channel_pins_fail_before_io() {
    let (channel, local, _, _) = fixture();

    let mut wrong_peer = local.clone();
    wrong_peer.profile.transport_peer = B;

    let mut wrong_target = local.clone();
    wrong_target.profile.target = B;

    for bad_offer in [wrong_peer, wrong_target] {
        let mut stream = ScriptedStream::new(Vec::new());
        let error = exchange(&mut stream, Role::Initiator, channel, &bad_offer).unwrap_err();
        assert!(matches!(error, HandshakeError::Offer(_)));
        assert_eq!((stream.reads, stream.writes, stream.flushes), (0, 0, 0));
    }

    let mut zero_binding = channel;
    zero_binding.binding = [0; 32];

    let mut same_peer = channel;
    same_peer.responder = same_peer.initiator;

    let mut zero_target = channel;
    zero_target.responder_target = [0; 32];

    for bad_channel in [zero_binding, same_peer, zero_target] {
        let mut stream = ScriptedStream::new(Vec::new());
        let error = exchange(&mut stream, Role::Initiator, bad_channel, &local).unwrap_err();
        assert_eq!(error, HandshakeError::Channel);
        assert_eq!((stream.reads, stream.writes, stream.flushes), (0, 0, 0));
    }
}

#[test]
fn remote_identity_and_target_pins_are_enforced() {
    let (channel, local, remote, _) = fixture();
    let wire = encode_offer(&remote, B, B).unwrap();

    // Equal target pins are valid channel inputs; this must reach remote decoding.
    let mut wrong_target = channel;
    wrong_target.responder_target = A;

    let mut wrong_peer = channel;
    wrong_peer.responder = C;
    wrong_peer.responder_target = C;

    for bad_channel in [wrong_target, wrong_peer] {
        let mut stream = ScriptedStream::new(frame(&wire));
        let error = exchange(&mut stream, Role::Initiator, bad_channel, &local).unwrap_err();
        assert!(matches!(error, HandshakeError::Offer(_)));
    }
}

#[test]
fn binding_mismatch_is_detected_by_confirmation() {
    let (channel, local, remote, local_id) = fixture();

    let mut remote_channel = channel;
    remote_channel.binding = [0x55; 32];
    let remote_id = negotiated_id(remote_channel, &local, &remote);
    assert_ne!(remote_id, local_id);

    let mut input = framed_offer(&remote, B, B);
    input.extend_from_slice(&confirmation(b"SCR1", remote_id));

    let mut stream = ScriptedStream::new(input);
    assert_eq!(
        exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
        HandshakeError::Confirmation
    );
}

#[test]
fn negotiation_failures_are_returned() {
    let (channel, local, _, _) = fixture();
    let no_shared = offer(2, B, &["other"]);
    let duplicate_nonce = offer(1, B, &["alpha", "beta"]);

    for remote in [no_shared, duplicate_nonce] {
        let expected = NegotiatedSession::negotiate(channel, &local, &remote).unwrap_err();
        let input = framed_offer(&remote, B, B);
        let mut stream = ScriptedStream::new(input);

        assert_eq!(
            exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
            HandshakeError::Session(expected)
        );
    }
}

#[test]
fn io_and_flush_errors_are_returned() {
    let (channel, local, _, _) = fixture();

    let mut stream = ScriptedStream::new(Vec::new());
    stream.fail_writes = true;
    assert_eq!(
        exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
        HandshakeError::Io(ErrorKind::BrokenPipe)
    );

    let mut stream = ScriptedStream::new(Vec::new());
    stream.fail_flush_on = Some(1);
    assert_eq!(
        exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
        HandshakeError::Io(ErrorKind::Other)
    );

    let mut stream = ScriptedStream::new(Vec::new());
    stream.fail_reads = true;
    assert_eq!(
        exchange(&mut stream, Role::Initiator, channel, &local).unwrap_err(),
        HandshakeError::Io(ErrorKind::ConnectionReset)
    );
}

#[test]
fn responder_does_not_succeed_if_final_flush_fails() {
    let (channel, initiator, responder, id) = fixture();

    let mut input = framed_offer(&initiator, A, A);
    input.extend_from_slice(&confirmation(b"SCI1", id));

    let mut stream = ScriptedStream::new(input);
    stream.fail_flush_on = Some(2);

    assert_eq!(
        exchange(&mut stream, Role::Responder, channel, &responder).unwrap_err(),
        HandshakeError::Io(ErrorKind::Other)
    );
    assert_eq!(stream.flushes, 2);
    assert!(stream.output.ends_with(&confirmation(b"SCR1", id)));
}

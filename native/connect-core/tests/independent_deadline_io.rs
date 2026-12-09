#![cfg(unix)]

use rdc_connect_core::deadline_io::DeadlineStream;
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::offer_handshake::{exchange, HandshakeError, Role};
use rdc_connect_core::session_exchange::{ChannelContext, SessionOffer};
use rdc_connect_core::PROTOCOL;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

#[test]
fn native_socket_read_write_and_flush_before_deadline() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut stream = DeadlineStream::from_unix(socket, Instant::now() + Duration::from_secs(3));
    peer.write_all(b"abcd").unwrap();
    let mut read = [0; 4];
    stream.read_exact(&mut read).unwrap();
    assert_eq!(&read, b"abcd");
    stream.write_all(b"xyz").unwrap();
    stream.flush().unwrap();
    let mut reply = [0; 3];
    peer.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"xyz");
    assert!(stream.check_deadline().is_ok());
    assert!(!stream.is_poisoned());
}

#[test]
fn expired_stream_fails_closed_before_any_write() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    peer.set_nonblocking(true).unwrap();
    let mut stream = DeadlineStream::from_unix(socket, Instant::now());
    assert_eq!(
        stream.write(b"x").unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(stream.is_poisoned());
    assert_eq!(
        stream.flush().unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    let mut read = [0; 1];
    assert_eq!(
        peer.read(&mut read).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn successful_partial_read_does_not_renew_absolute_deadline() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_millis(350);
    let mut stream = DeadlineStream::from_unix(socket, deadline);
    peer.write_all(b"ab").unwrap();
    let mut byte = [0; 1];
    stream.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [b'a']);
    std::thread::sleep(
        deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(10),
    );
    assert_eq!(
        stream.read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(stream.is_poisoned());
    assert_eq!(
        stream.write(b"x").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn stalled_read_uses_remaining_deadline_and_retires_stream() {
    let (socket, _peer) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut stream = DeadlineStream::from_unix(socket, deadline);
    let mut byte = [0; 1];
    assert_eq!(
        stream.read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(stream.is_poisoned());
    assert_eq!(
        stream.check_deadline().unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn eof_retires_dedicated_stream() {
    let (socket, peer) = UnixStream::pair().unwrap();
    peer.shutdown(Shutdown::Write).unwrap();
    let mut stream = DeadlineStream::from_unix(socket, Instant::now() + Duration::from_secs(3));
    let mut byte = [0; 1];
    assert_eq!(stream.read(&mut byte).unwrap(), 0);
    assert!(stream.is_poisoned());
    assert_eq!(
        stream.write(b"x").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

fn local_offer() -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [2; 32],
        profile: DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: [2; 32],
            target: [2; 32],
            mode: ConnectionMode::NativePeer,
            os_family: "test-os".into(),
            os_version: "1".into(),
            architecture: "test-arch".into(),
            device_family: "test-device".into(),
            adapter_id: None,
            capabilities: vec![CapabilityProfile {
                id: "alpha".into(),
                version: 1,
                support: Support::Qualified,
            }],
        },
    }
}

#[test]
fn incomplete_handshake_prefix_cannot_reset_socket_deadline() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    peer.write_all(&[0]).unwrap();
    let mut stream = DeadlineStream::from_unix(socket, Instant::now() + Duration::from_millis(100));
    let context = ChannelContext {
        initiator: [1; 32],
        responder: [2; 32],
        initiator_target: [1; 32],
        responder_target: [2; 32],
        binding: [3; 32],
    };
    let error = exchange(&mut stream, Role::Responder, context, &local_offer()).unwrap_err();
    assert_eq!(error, HandshakeError::Io(io::ErrorKind::TimedOut));
    assert!(stream.is_poisoned());
}

#[test]
fn backpressure_does_not_allow_unbounded_write_progress() {
    let (socket, _peer) = UnixStream::pair().unwrap();
    let mut stream = DeadlineStream::from_unix(socket, Instant::now() + Duration::from_millis(100));
    let chunk = [0u8; 65536];
    // No reader. Either the kernel send buffer fills or the absolute deadline
    // expires while writing; each subsequent attempt must fail closed.
    let error = loop {
        match stream.write_all(&chunk) {
            Ok(()) => {}
            Err(error) => break error,
        }
    };
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(stream.is_poisoned());
}

#[test]
fn operation_deadline_scope_can_shorten_but_never_extend_session() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let start = Instant::now();
    let mut stream = DeadlineStream::from_unix(socket, start + Duration::from_secs(3));
    stream
        .begin_operation(start + Duration::from_millis(500))
        .unwrap();
    peer.write_all(b"a").unwrap();
    let mut b = [0; 1];
    stream.read_exact(&mut b).unwrap();
    assert_eq!(b, [b'a']);
    stream.finish_operation().unwrap();
    stream
        .begin_operation(start + Duration::from_millis(100))
        .unwrap();
    assert_eq!(
        stream.read(&mut b).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(stream.finish_operation().is_err());
    assert!(stream.is_poisoned());
    let (socket, _peer) = UnixStream::pair().unwrap();
    let now = Instant::now();
    let mut stream = DeadlineStream::from_unix(socket, now + Duration::from_millis(80));
    stream
        .begin_operation(now + Duration::from_secs(4))
        .unwrap();
    assert_eq!(
        stream.read(&mut b).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(now.elapsed() < Duration::from_secs(1));
}

#[test]
fn nested_operation_deadline_refuses_without_renewal() {
    let (socket, _peer) = UnixStream::pair().unwrap();
    let now = Instant::now();
    let mut stream = DeadlineStream::from_unix(socket, now + Duration::from_secs(2));
    stream
        .begin_operation(now + Duration::from_millis(80))
        .unwrap();
    assert!(stream
        .begin_operation(now + Duration::from_secs(1))
        .is_err());
    let mut b = [0; 1];
    assert_eq!(
        stream.read(&mut b).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}

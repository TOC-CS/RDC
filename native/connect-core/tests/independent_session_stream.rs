#![cfg(unix)]
use rdc_connect_core::deadline_io::DeadlineStream;
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::DurableCore;
use rdc_connect_core::offer_handshake::Role;
use rdc_connect_core::session_exchange::{ChannelContext, SessionOffer};
use rdc_connect_core::session_stream::{SessionStream, StreamError};
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Capability, Outcome, PROTOCOL};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const A: [u8; 32] = [11; 32];
const B: [u8; 32] = [22; 32];
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf, u64, u64);
impl Temp {
    fn new() -> Self {
        let root = fs::canonicalize(std::env::temp_dir()).unwrap();
        for _ in 0..256 {
            let path = root.join(format!(
                "rdc-session-stream-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let m = fs::symlink_metadata(&path).unwrap();
                    return Self(path, m.dev(), m.ino());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture directory {e}"),
            }
        }
        panic!("fixture directory exhaustion");
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if let Ok(m) = fs::symlink_metadata(&self.0) {
            if m.is_dir() && m.dev() == self.1 && m.ino() == self.2 {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
}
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
            capabilities: vec![
                CapabilityProfile {
                    id: "rdc.fixture.read".into(),
                    version: 1,
                    support: Support::Qualified,
                },
                CapabilityProfile {
                    id: "rdc.fixture.write".into(),
                    version: 1,
                    support: Support::Qualified,
                },
            ],
        },
    }
}
fn channel(salt: u8) -> ChannelContext {
    ChannelContext {
        initiator: A,
        responder: B,
        initiator_target: A,
        responder_target: B,
        binding: [salt; 32],
    }
}
fn pair() -> (DeadlineStream, DeadlineStream) {
    let (a, b) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    (
        DeadlineStream::from_unix(a, deadline),
        DeadlineStream::from_unix(b, deadline),
    )
}
fn store(d: &Temp, local: [u8; 32], peer: [u8; 32]) -> DurableCore {
    let mut s = DurableCore::create(&d.0, local, 8).unwrap();
    assert!(s.enroll(peer).unwrap());
    assert!(s.grant(peer, Capability::ReadFixture).unwrap());
    assert!(s.grant(peer, Capability::WriteFixture).unwrap());
    s
}
#[test]
fn actual_owned_stream_duplex_durable_dispatch_and_recovery() {
    let (a, b) = pair();
    let da = Temp::new();
    let db = Temp::new();
    let mut sa = store(&da, A, B);
    let h = std::thread::spawn(move || {
        let mut sb = store(&db, B, A);
        let mut x = SessionStream::establish(b, Role::Responder, channel(1), &offer(B, 4)).unwrap();
        x.serve_one(&mut sb).unwrap();
        x.serve_one(&mut sb).unwrap();
        assert_eq!(sb.value().unwrap(), 42);
        assert_eq!(
            x.call(&encode(B, A, [3; 16], Kind::Write(29))).unwrap(),
            Outcome::Value(29)
        );
        let id = x.session_id().unwrap();
        x.close();
        assert!(x.is_closed());
        id
    });
    let mut x = SessionStream::establish(a, Role::Initiator, channel(1), &offer(A, 3)).unwrap();
    assert_eq!(
        x.call(&encode(A, B, [1; 16], Kind::Write(42))).unwrap(),
        Outcome::Value(42)
    );
    assert_eq!(
        x.call(&encode(A, B, [1; 16], Kind::Recover)).unwrap(),
        Outcome::Value(42)
    );
    x.serve_one(&mut sa).unwrap();
    assert_eq!(sa.value().unwrap(), 29);
    assert_eq!(x.session_id().unwrap(), h.join().unwrap());
    x.close();
    assert_eq!(
        x.call(&encode(A, B, [2; 16], Kind::Read)),
        Err(StreamError::Closed)
    );
}
#[test]
fn invalid_local_frame_closes_and_peer_cannot_dispatch() {
    let (a, b) = pair();
    let (responder_ready, ready) = std::sync::mpsc::channel();
    let h = std::thread::spawn(move || {
        let db = Temp::new();
        let mut sb = store(&db, B, A);
        let mut x = SessionStream::establish(b, Role::Responder, channel(2), &offer(B, 6)).unwrap();
        responder_ready.send(()).unwrap();
        assert!(x.serve_one(&mut sb).is_err());
        assert!(x.is_closed());
        assert_eq!(sb.value().unwrap(), 0);
    });
    let mut x = SessionStream::establish(a, Role::Initiator, channel(2), &offer(A, 5)).unwrap();
    // Both local handshake returns must complete before deliberately closing.
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(x.call(&[0; 128]).is_err());
    assert!(x.is_closed());
    assert_eq!(
        x.call(&encode(A, B, [1; 16], Kind::Write(99))),
        Err(StreamError::Closed)
    );
    h.join().unwrap();
}

// A transport failure after durable commit must never trigger a replay.
struct FailResponse {
    inner: DeadlineStream,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl std::io::Read for FailResponse {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}
impl std::io::Write for FailResponse {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.armed.load(Ordering::SeqCst) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
impl rdc_connect_core::session_stream::DeadlineIo for FailResponse {
    fn check_deadline(&mut self) -> std::io::Result<()> {
        self.inner.check_deadline()
    }
}

#[test]
fn lost_response_after_commit_is_explicitly_recovered_on_fresh_session() {
    use std::sync::{atomic::AtomicBool, Arc};
    let (a, b) = pair();
    let (a2, b2) = pair();
    let db = Temp::new();
    let armed = Arc::new(AtomicBool::new(false));
    let h = std::thread::spawn(move || {
        let mut sb = store(&db, B, A);
        let fault = FailResponse {
            inner: b,
            armed: armed.clone(),
        };
        let mut server =
            SessionStream::establish(fault, Role::Responder, channel(3), &offer(B, 8)).unwrap();
        armed.store(true, Ordering::SeqCst);
        assert_eq!(
            server.serve_one(&mut sb),
            Err(StreamError::Io(std::io::ErrorKind::BrokenPipe))
        );
        assert!(server.is_closed());
        assert_eq!(sb.value().unwrap(), 42);
        drop(sb);
        let mut sb = DurableCore::open(&db.0, B).unwrap();
        let mut fresh =
            SessionStream::establish(b2, Role::Responder, channel(4), &offer(B, 10)).unwrap();
        fresh.serve_one(&mut sb).unwrap();
        fresh.serve_one(&mut sb).unwrap();
        assert_eq!(sb.value().unwrap(), 42);
    });
    let mut client =
        SessionStream::establish(a, Role::Initiator, channel(3), &offer(A, 7)).unwrap();
    let prior = client.session_id().unwrap();
    let original = encode(A, B, [5; 16], Kind::Write(42));
    assert!(client.call(&original).is_err());
    assert!(client.is_closed());
    assert_eq!(client.call(&original), Err(StreamError::Closed));
    let mut fresh =
        SessionStream::establish(a2, Role::Initiator, channel(4), &offer(A, 9)).unwrap();
    assert_ne!(fresh.session_id().unwrap(), prior);
    assert_eq!(
        fresh.call(&encode(A, B, [5; 16], Kind::Recover)).unwrap(),
        Outcome::Value(42)
    );
    assert_eq!(
        fresh.call(&encode(A, B, [6; 16], Kind::Read)).unwrap(),
        Outcome::Value(42)
    );
    h.join().unwrap();
}

#[test]
fn malformed_response_retires_session_without_second_dispatch() {
    use rdc_connect_core::offer_handshake::exchange;
    use rdc_connect_core::session_exchange::{REQUEST_LEN, RESPONSE_LEN};
    use std::io::{Read, Write};
    let (a, mut b) = UnixStream::pair().unwrap();
    b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    b.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let a = DeadlineStream::from_unix(a, Instant::now() + Duration::from_secs(5));
    let h = std::thread::spawn(move || {
        exchange(&mut b, Role::Responder, channel(5), &offer(B, 12)).unwrap();
        let mut request = [0; REQUEST_LEN];
        b.read_exact(&mut request).unwrap();
        b.write_all(&[0; RESPONSE_LEN]).unwrap();
        b.flush().unwrap();
        let mut next = [0; 1];
        assert_eq!(b.read(&mut next).unwrap(), 0);
    });
    let mut client =
        SessionStream::establish(a, Role::Initiator, channel(5), &offer(A, 11)).unwrap();
    let request = encode(A, B, [7; 16], Kind::Read);
    assert!(matches!(
        client.call(&request),
        Err(StreamError::Session(_))
    ));
    assert_eq!(client.session_id(), Err(StreamError::Closed));
    assert_eq!(client.call(&request), Err(StreamError::Closed));
    h.join().unwrap();
}

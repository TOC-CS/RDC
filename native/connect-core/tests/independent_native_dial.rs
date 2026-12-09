//! No LAN activity: native discovery is explicitly cancelled before polling.
//! All connections are to ephemeral loopback listeners.
use fast_connect_gate::Scenario;
use rdc_connect_core::deadline_io::DeadlineStream;
use rdc_connect_core::native_dial::dial_route;
use rdc_connect_core::native_discovery::native_capture;
use rdc_connect_core::route_capture::AttemptContext;
use rdc_fc1_discovery::capture::{Architecture, CacheState, CohortKey, RunMode};
use rdc_fc1_discovery::{CandidateSource, ConfiguredPeer, ConnectPermit, RawInterface};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn permit(
    endpoint: SocketAddr,
    interface: Option<RawInterface>,
    at: Instant,
    ttl: u32,
) -> ConnectPermit {
    assert!(endpoint.ip().is_loopback());
    fixture_permit(endpoint, interface, at, ttl, RunMode::Synthetic)
}

fn fixture_permit(
    endpoint: SocketAddr,
    interface: Option<RawInterface>,
    at: Instant,
    ttl: u32,
    mode: RunMode,
) -> ConnectPermit {
    let key = CohortKey {
        run_id: 405,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "native-dial-loopback".into(),
        architecture: if cfg!(target_arch = "aarch64") {
            Architecture::Arm64
        } else {
            Architecture::Intel
        },
        environment_sha256: "cd".repeat(32),
        mode,
    };
    let (mut capture, cancel) = native_capture(
        "_rdc-fixture._tcp",
        1,
        Duration::from_millis(20),
        vec![ConfiguredPeer::new(
            endpoint.ip().to_string(),
            u32::from(endpoint.port()),
            interface,
            ttl,
        )],
        key,
        2,
    )
    .unwrap();
    cancel.store(true, Ordering::Release);
    let report = capture.refresh_with_clock(|| at).unwrap();
    assert!(report.fallback_used);
    let route = capture.best_route(at).unwrap();
    let context = AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation: 9,
    };
    let token = capture.begin(17, context, route, at).unwrap();
    capture
        .with_route(&token, at, |p, ctx| {
            assert_eq!(*ctx, context);
            assert_eq!(p.source(), CandidateSource::ConfiguredPeerHint);
            p.clone()
        })
        .unwrap()
}

fn error_kind(result: io::Result<DeadlineStream>) -> io::ErrorKind {
    match result {
        Ok(_) => panic!("unexpected connection"),
        Err(e) => e.kind(),
    }
}

fn no_connection(listener: &TcpListener) {
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
}

fn roundtrip(listener: TcpListener, scope: Option<RawInterface>) {
    let now = Instant::now();
    let p = permit(listener.local_addr().unwrap(), scope, now, 10);
    let mut conn = dial_route(&p, now + Duration::from_secs(3)).unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    peer.set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    conn.write_all(b"rdc").unwrap();
    let mut data = [0; 3];
    peer.read_exact(&mut data).unwrap();
    assert_eq!(&data, b"rdc");
    peer.write_all(b"ack").unwrap();
    conn.read_exact(&mut data).unwrap();
    assert_eq!(&data, b"ack");
}

#[test]
fn native_unscoped_v4_loopback() {
    roundtrip(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(), None);
}

#[test]
fn native_unscoped_v6_loopback() {
    roundtrip(TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap(), None);
}

#[test]
fn expired_request_and_expired_permit_emit_no_connection() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let now = Instant::now();
    let p = permit(listener.local_addr().unwrap(), None, now, 10);
    assert_eq!(error_kind(dial_route(&p, now)), io::ErrorKind::TimedOut);
    no_connection(&listener);
    let p = permit(
        listener.local_addr().unwrap(),
        None,
        now - Duration::from_secs(3),
        1,
    );
    assert_eq!(
        error_kind(dial_route(&p, now + Duration::from_secs(3))),
        io::ErrorKind::TimedOut
    );
    no_connection(&listener);
}

#[cfg(target_os = "macos")]
fn loopback_index() -> u32 {
    // SAFETY: the static literal is NUL terminated and lives through the call.
    let idx = unsafe { libc::if_nametoindex(c"lo0".as_ptr()) };
    assert_ne!(idx, 0);
    idx
}

#[cfg(target_os = "macos")]
#[test]
fn native_scoped_v4_and_v6_use_real_loopback_interface() {
    let idx = loopback_index();
    let scope = RawInterface {
        name: Some("lo0".into()),
        index: Some(idx),
    };
    roundtrip(
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        Some(scope.clone()),
    );
    roundtrip(
        TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap(),
        Some(scope),
    );
    roundtrip(
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        Some(RawInterface::indexed(idx)),
    );
    roundtrip(
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        Some(RawInterface::named("lo0")),
    );
}

#[cfg(target_os = "macos")]
#[test]
fn invalid_and_conflicting_scope_fail_before_connect() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let now = Instant::now();
    for scope in [
        RawInterface::named("rdc_no_such_if"),
        RawInterface::indexed(u32::MAX),
        RawInterface {
            name: Some("lo0".into()),
            index: Some(loopback_index().checked_add(1).unwrap()),
        },
    ] {
        let p = permit(listener.local_addr().unwrap(), Some(scope), now, 10);
        assert_ne!(
            error_kind(dial_route(&p, now + Duration::from_secs(2))),
            io::ErrorKind::TimedOut
        );
        no_connection(&listener);
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn unsupported_scoped_platform_never_drops_the_scope() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let now = Instant::now();
    let p = permit(
        listener.local_addr().unwrap(),
        Some(RawInterface::indexed(1)),
        now,
        10,
    );
    assert_eq!(
        error_kind(dial_route(&p, now + Duration::from_secs(2))),
        io::ErrorKind::Unsupported
    );
    no_connection(&listener);
}

#[test]
fn cloned_synthetic_permits_confine_native_dials_to_loopback() {
    for addr in ["192.0.2.2:4444", "[2001:db8::1]:4444"] {
        for mode in [RunMode::Synthetic, RunMode::Physical] {
            let p = fixture_permit(addr.parse().unwrap(), None, Instant::now(), 10, mode);
            let copy = p.clone();
            assert_eq!(copy.allows_native_endpoint(), mode == RunMode::Physical);
            if mode == RunMode::Synthetic {
                assert_eq!(
                    error_kind(dial_route(&copy, copy.valid_until())),
                    io::ErrorKind::PermissionDenied
                );
            }
        }
    }
}

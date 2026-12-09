//! Independent connector observation cases using disposable loopback TLS.
use super::*;
use rdc_connect_core::route_capture::{AttemptContext, AttemptToken};
use rdc_connect_transport_tls::{NativeConnectOutcome, NativeTlsConnector};

fn issued(endpoint: SocketAddr, original: u128) -> (ConnectPermit, AttemptToken, AttemptSpec) {
    let at = Instant::now();
    let cohort = CohortKey {
        run_id: original,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "native-phase-diagnostics".into(),
        architecture: if cfg!(target_arch = "aarch64") {
            Architecture::Arm64
        } else {
            Architecture::Intel
        },
        environment_sha256: "ab".repeat(32),
        mode: RunMode::Synthetic,
    };
    let fallback = ConfiguredPeerFallback::new(vec![ConfiguredPeer::new(
        endpoint.ip().to_string(),
        u32::from(endpoint.port()),
        None,
        60,
    )])
    .unwrap();
    let mut capture = ConnectionCapture::new(Inert, fallback, cohort, 1).unwrap();
    capture.refresh_with_clock(|| at).unwrap();
    let route = capture.best_route(at).unwrap();
    let token = capture
        .begin(
            original,
            AttemptContext {
                peer_id: A,
                target_id: B,
                authority_generation: 3,
            },
            route.clone(),
            at,
        )
        .unwrap();
    let permit = capture
        .with_route(&token, at, |permit, _| permit.clone())
        .unwrap();
    let spec = AttemptSpec {
        original_id: original,
        route,
        local_peer: A,
        remote_peer: B,
        local_generation: Generation(3),
        local_pin: pin(A),
        remote_pin: pin(B),
        local_offer: offer(A, original),
        deadline: at + BUDGET,
    };
    (permit, token, spec)
}
fn connector(name: &'static str) -> NativeTlsConnector {
    NativeTlsConnector::new(identity("client"), roots("ca"), server_name(name))
}
fn server(listener: TcpListener, deadline: Instant) -> thread::JoinHandle<bool> {
    thread::spawn(move || {
        let socket = accept_before(listener, deadline).unwrap();
        let binding = PairingBinding::from_trusted_pairing(B, A, pin(B), pin(A)).unwrap();
        accept_authenticated(
            DeadlineStream::from_tcp(socket, deadline),
            identity("server"),
            roots("ca"),
            binding,
        )
        .is_ok()
    })
}

#[test]
fn rejected_preflight_has_no_dial_or_tls_measurement() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (permit, token, mut spec) = issued(listener.local_addr().unwrap(), 15101);
    spec.original_id += 1;
    let (result, trace) =
        connector("localhost").connect_observed(&permit, &token, &spec, spec.deadline);
    assert!(matches!(result, Err(ConnectorError::Authentication)));
    assert_eq!(
        (trace.run_id, trace.original_id, trace.route_generation),
        (
            token.run_id(),
            token.original_id(),
            token.route_generation()
        )
    );
    assert_eq!(trace.outcome, NativeConnectOutcome::PreflightRejected);
    assert!(trace.preflight_elapsed.is_some());
    assert!(trace.dial_elapsed.is_none() && trace.tls_elapsed.is_none());
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}
#[test]
fn expired_dial_never_records_tls_or_accepts_a_socket() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (permit, token, spec) = issued(listener.local_addr().unwrap(), 15102);
    let (result, trace) =
        connector("localhost").connect_observed(&permit, &token, &spec, Instant::now());
    assert!(matches!(
        result,
        Err(ConnectorError::Io(io::ErrorKind::TimedOut))
    ));
    assert_eq!(
        trace.outcome,
        NativeConnectOutcome::DialFailed(io::ErrorKind::TimedOut)
    );
    assert!(trace.preflight_elapsed.is_some() && trace.dial_elapsed.is_some());
    assert!(trace.tls_elapsed.is_none());
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}
#[test]
fn real_tls_authentication_is_observed_without_a_ready_claim() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (permit, token, spec) = issued(listener.local_addr().unwrap(), 15103);
    let worker = server(listener, spec.deadline);
    let (result, trace) =
        connector("localhost").connect_observed(&permit, &token, &spec, spec.deadline);
    assert!(result.is_ok());
    assert_eq!(
        trace.outcome,
        NativeConnectOutcome::AuthenticatedTransportOnly
    );
    assert!(
        trace.preflight_elapsed.is_some()
            && trace.dial_elapsed.is_some()
            && trace.tls_elapsed.is_some()
    );
    drop(result);
    assert!(worker.join().unwrap());
}
#[test]
fn wrong_server_name_preserves_error_and_observes_tls_failure() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (permit, token, spec) = issued(listener.local_addr().unwrap(), 15104);
    let worker = server(listener, spec.deadline);
    let (result, trace) =
        connector("wrong.invalid").connect_observed(&permit, &token, &spec, spec.deadline);
    assert!(result.is_err());
    assert!(matches!(trace.outcome, NativeConnectOutcome::TlsFailed(_)));
    assert!(
        trace.preflight_elapsed.is_some()
            && trace.dial_elapsed.is_some()
            && trace.tls_elapsed.is_some()
    );
    let _ = worker.join().unwrap();
}

#![cfg(unix)]

//! Independent additive raw TLS contract and actual paired outbound composition.
//! Certificates come only from the existing disposable qualification fixture.
//! Consent, generations, and stable-ID mappings are explicit synthetic authority
//! inputs. TLS is real bounded loopback I/O; this suite makes no physical or
//! production-acceptance claim and creates no certificate or key files.
use fast_connect_gate::Scenario;
use rdc_connect_core::deadline_io::DeadlineStream;
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::wire::exchange::DurableExchangeError;
use rdc_connect_core::durable::DurableCore;
use rdc_connect_core::offer_handshake::Role;
use rdc_connect_core::outbound_attempt::{
    AttemptError, AttemptSpec, AuthenticatedStream, ConnectorError, OutboundAttempt,
};
use rdc_connect_core::pairing::{
    self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, Capability as PairingCapability, CapabilitySet,
    ClockEpoch, Generation, InstallAuthority, InvitationKind, InvitationTerms, LeafPin,
    LocalOwnerApproval, LocalOwnerDecision, MonotonicTime, Nonce, OfferInvitation, TargetId,
};
use rdc_connect_core::route_capture::ConnectionCapture;
use rdc_connect_core::session_exchange::{ChannelContext, SessionOffer};
use rdc_connect_core::session_stream::{SessionStream, StreamError};
use rdc_connect_core::{Outcome, PeerId, PROTOCOL};
use rdc_connect_transport_tls::{
    accept_authenticated, connect_authenticated, leaf_id, Identity, PairingBinding, TlsError,
    TlsTransport,
};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CohortKey, ObservedOutcome, RunMode, SecurityFlags,
};
use rdc_fc1_discovery::{
    ConfiguredPeer, ConfiguredPeerFallback, ConnectPermit, DnsSdMdnsProvider, ProviderError,
    ProviderOutput, ProviderRequest,
};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, ServerName},
    RootCertStore,
};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    fs::{self, DirBuilder},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const A: PeerId = [11; 32];
const B: PeerId = [22; 32];
const C: PeerId = [33; 32];
const CLOCK: ClockEpoch = ClockEpoch([81; 32]);
const BUDGET: Duration = Duration::from_secs(8);
static NEXT: AtomicU64 = AtomicU64::new(0);

fn fixture() -> PathBuf {
    PathBuf::from(
        std::env::var_os("RDC_TLS_FIXTURE_DIR")
            .expect("run qualification.py for disposable test identities"),
    )
}

fn cert(name: &str) -> CertificateDer<'static> {
    CertificateDer::from(fs::read(fixture().join(format!("{name}.der"))).unwrap())
}

fn identity(name: &str) -> Identity {
    Identity {
        chain: vec![cert(name)],
        key: PrivateKeyDer::try_from(fs::read(fixture().join(format!("{name}.key.der"))).unwrap())
            .expect("fixture private key DER"),
    }
}

fn roots(name: &str) -> RootCertStore {
    let mut store = RootCertStore::empty();
    store.add(cert(name)).unwrap();
    store
}

fn server_name(host: &'static str) -> ServerName<'static> {
    ServerName::try_from(host).unwrap()
}

fn pin(peer: PeerId) -> LeafPin {
    LeafPin(leaf_id(&cert(match peer {
        A => "client",
        B => "server",
        C => "server2",
        _ => panic!("unknown synthetic stable peer"),
    })))
}

fn binding(local: PeerId, remote: PeerId) -> PairingBinding {
    PairingBinding::from_trusted_pairing(local, remote, pin(local), pin(remote)).unwrap()
}

fn authority_binding(store: &DurableCore, peer: PeerId) -> PairingBinding {
    let state = store.pairing_state(peer).unwrap().unwrap();
    let record = state.active_record().unwrap();
    PairingBinding::from_trusted_pairing(
        record.local_peer.0,
        record.remote_peer.0,
        record.local_leaf_pin,
        record.remote_leaf_pin,
    )
    .unwrap()
}

struct Temp(PathBuf, u64, u64);

impl Temp {
    fn new() -> Self {
        let base = fixture().canonicalize().unwrap();
        for _ in 0..256 {
            let path = base.join(format!(
                "rdc-authenticated-tls-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let metadata = fs::symlink_metadata(&path).unwrap();
                    return Self(path, metadata.dev(), metadata.ino());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("private fixture directory: {error}"),
            }
        }
        panic!("fixture directory exhaustion");
    }

    fn snapshot(&self) -> Vec<u8> {
        fs::read(self.0.join("state")).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.0) {
            if metadata.is_dir()
                && metadata.dev() == self.1
                && metadata.ino() == self.2
                && self.0.canonicalize().ok().as_ref() == Some(&self.0)
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
}

fn one_capability(capability: PairingCapability) -> CapabilitySet {
    let mut capabilities = CapabilitySet::empty();
    capabilities.insert(capability);
    capabilities
}

fn local_commit(
    store: &mut DurableCore,
    local: PeerId,
    peer: PeerId,
    capabilities: CapabilitySet,
    generation: Generation,
) -> InstallAuthority {
    let terms = InvitationTerms {
        nonce: Nonce([91; 32]),
        local_leaf_pin: pin(local),
        remote_peer: pairing::PeerId(peer),
        remote_leaf_pin: pin(peer),
        target: TargetId(local),
        generation,
        capabilities,
        expires_at: MonotonicTime(1_000),
        clock_epoch: CLOCK,
    };
    let invitation_id = terms.invitation_id(pairing::PeerId(local));
    let claims = terms.transcript_claims(pairing::PeerId(local));
    let digest = claims.digest();
    let at = generation.0 * 10;
    for action in [
        PairingAction::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms,
            now: MonotonicTime(at),
        }),
        PairingAction::BindTranscript {
            invitation_id,
            transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
            now: MonotonicTime(at + 1),
        },
        PairingAction::RecordLocalOwnerDecision {
            invitation_id,
            decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
                invitation_id,
                digest,
                capabilities,
            )),
        },
        PairingAction::RecordRemoteApproval {
            invitation_id,
            approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
                invitation_id,
                digest,
                capabilities,
            ),
        },
    ] {
        store.pairing_handle(peer, action).unwrap().unwrap();
    }
    match store
        .pairing_handle(
            peer,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(at + 2),
            },
        )
        .unwrap()
        .unwrap()
        .local_change
    {
        Some(AuthorityAction::Install(install)) => *install,
        other => panic!("expected exact local install: {other:?}"),
    }
}

fn paired_store(
    temp: &Temp,
    local: PeerId,
    peer: PeerId,
    capability: PairingCapability,
    generation: Generation,
) -> DurableCore {
    let mut store = DurableCore::create(&temp.0, local, 32).unwrap();
    store
        .configure_pairing(peer, pin(local), CLOCK)
        .unwrap()
        .unwrap();
    let install = local_commit(
        &mut store,
        local,
        peer,
        one_capability(capability),
        generation,
    );
    store
        .pairing_handle(
            peer,
            PairingAction::RecordRemoteCommit {
                ticket: install.ticket,
                acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                    install.ticket,
                    install.record.digest(),
                ),
            },
        )
        .unwrap()
        .unwrap();
    store
}

fn accept_before(listener: TcpListener, deadline: Instant) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match listener.accept() {
            Ok((socket, address)) => {
                assert!(address.ip().is_loopback());
                socket.set_nonblocking(false)?;
                return Ok(socket);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    }
}

fn tcp_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client =
        TcpStream::connect_timeout(&listener.local_addr().unwrap(), Duration::from_secs(3))
            .unwrap();
    let server = accept_before(listener, Instant::now() + BUDGET).unwrap();
    (client, server)
}

fn deadline_pair() -> (DeadlineStream, DeadlineStream) {
    let (client, server) = tcp_pair();
    let deadline = Instant::now() + BUDGET;
    (
        DeadlineStream::from_tcp(client, deadline),
        DeadlineStream::from_tcp(server, deadline),
    )
}

fn profile(peer: PeerId) -> DeviceProfile {
    DeviceProfile {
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
    }
}

fn offer(peer: PeerId, original: u128) -> SessionOffer {
    let mut digest = Sha256::new();
    digest.update(b"independent-authenticated-tls-offer-v1");
    digest.update(peer);
    digest.update(original.to_be_bytes());
    SessionOffer {
        protocol: PROTOCOL,
        nonce: digest.finalize().into(),
        profile: profile(peer),
    }
}

fn assert_channel(channel: ChannelContext) {
    assert_eq!(channel.initiator, A);
    assert_eq!(channel.responder, B);
    assert_eq!(channel.initiator_target, A);
    assert_eq!(channel.responder_target, B);
    assert_ne!(channel.binding, [0; 32]);
}

struct Inert;

impl DnsSdMdnsProvider for Inert {
    fn poll(
        &mut self,
        _: &ProviderRequest,
        _: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unavailable)
    }
}

fn outbound(
    store: &DurableCore,
    original: u128,
    endpoint: SocketAddr,
    deadline: Instant,
) -> OutboundAttempt<Inert> {
    assert!(endpoint.ip().is_loopback());
    let cohort = CohortKey {
        run_id: 0x544c_5301,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "independent-authenticated-tls-loopback".into(),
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
    let mut capture = ConnectionCapture::new(Inert, fallback, cohort, 2).unwrap();
    capture.refresh_with_clock(Instant::now).unwrap();
    let route = capture.best_route(Instant::now()).unwrap();
    let pairing_state = store.pairing_state(B).unwrap().unwrap();
    let record = pairing_state.active_record().unwrap();
    let spec = AttemptSpec {
        original_id: original,
        route,
        local_peer: record.local_peer.0,
        remote_peer: record.remote_peer.0,
        local_generation: record.generation,
        local_pin: record.local_leaf_pin,
        remote_pin: record.remote_leaf_pin,
        local_offer: offer(A, original),
        deadline,
    };
    OutboundAttempt::new(capture, spec)
}

fn dial(permit: &ConnectPermit, deadline: Instant) -> Result<DeadlineStream, ConnectorError> {
    assert!(permit.address().is_loopback());
    assert!(permit.interface().is_none());
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or(ConnectorError::Io(io::ErrorKind::TimedOut))?;
    let socket = TcpStream::connect_timeout(
        &SocketAddr::new(permit.address(), permit.port()),
        remaining.min(Duration::from_secs(3)),
    )
    .map_err(|error| ConnectorError::Io(error.kind()))?;
    Ok(DeadlineStream::from_tcp(socket, deadline))
}

fn connector_error(error: &TlsError) -> ConnectorError {
    match error {
        TlsError::Io(kind) => ConnectorError::Io(*kind),
        _ => ConnectorError::Authentication,
    }
}

fn assert_consumed(attempt: &mut OutboundAttempt<Inert>, store: &DurableCore) {
    let before = attempt.terminal_evidence().unwrap().canonical_bytes();
    let row_count = attempt.raw_records().len();
    let calls = Cell::new(0);
    let clocks = Cell::new(0);
    let failure = attempt
        .run_with_clock::<TlsTransport, _, _>(
            store,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Err(ConnectorError::Uncertain)
            },
            || {
                clocks.set(clocks.get() + 1);
                Instant::now()
            },
        )
        .expect_err("an observed original cannot create another TLS connection");
    assert!(matches!(failure.cause(), AttemptError::AlreadyRun));
    assert_eq!((calls.get(), clocks.get()), (0, 0));
    assert_eq!(
        attempt.terminal_evidence().unwrap().canonical_bytes(),
        before
    );
    assert_eq!(attempt.raw_records().len(), row_count);
}

#[test]
fn raw_tls_finishes_before_core_and_reconnect_has_a_fresh_ordered_channel() {
    assert_ne!(A, pin(A).0);
    assert_ne!(A, pin(B).0);
    assert_ne!(B, pin(A).0);
    assert_ne!(B, pin(B).0);
    assert_ne!(pin(A), pin(B));
    let mut previous = None;
    for _ in 0..2 {
        let (client_socket, server_socket) = deadline_pair();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (continue_tx, continue_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let raw = accept_authenticated(
                server_socket,
                identity("server"),
                roots("ca"),
                binding(B, A),
            )
            .unwrap();
            let metadata = (raw.channel(), raw.local_pin(), raw.remote_pin());
            ready_tx.send(metadata).unwrap();
            // The client must receive this signal while neither endpoint has
            // started Core. An implicit offer exchange would block this test.
            continue_rx.recv_timeout(BUDGET).unwrap();
            let (mut transport, channel, local_pin, remote_pin) = raw.into_parts();
            assert_eq!((channel, local_pin, remote_pin), metadata);
            let mut message = [0u8; 8];
            transport.read_exact(&mut message).unwrap();
            assert_eq!(&message, b"RAWONLY!");
            transport.write_all(b"TLS-ACK!").unwrap();
            transport.flush().unwrap();
            metadata
        });
        let raw = connect_authenticated(
            client_socket,
            identity("client"),
            roots("ca"),
            binding(A, B),
            server_name("localhost"),
        )
        .unwrap();
        let remote = ready_rx.recv_timeout(BUDGET).unwrap();
        let channel = raw.channel();
        assert_channel(channel);
        assert_eq!(channel, remote.0);
        assert_eq!((raw.local_pin(), raw.remote_pin()), (pin(A), pin(B)));
        assert_eq!((remote.1, remote.2), (pin(B), pin(A)));
        if let Some(old) = previous {
            assert_ne!(
                channel.binding, old,
                "a full reconnect must use fresh TLS exporter material"
            );
        }
        previous = Some(channel.binding);
        continue_tx.send(()).unwrap();
        let (mut transport, copied, local_pin, remote_pin) = raw.into_parts();
        assert_eq!((copied, local_pin, remote_pin), (channel, pin(A), pin(B)));
        transport.write_all(b"RAWONLY!").unwrap();
        transport.flush().unwrap();
        let mut response = [0u8; 8];
        transport.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"TLS-ACK!");
        assert_eq!(server.join().unwrap(), remote);
    }
}

#[test]
fn binding_and_local_leaf_checks_precede_deadline_and_transport_io() {
    let a = pin(A);
    let b = pin(B);
    for (local, remote, local_pin, remote_pin) in [
        ([0; 32], B, a, b),
        (A, [0; 32], a, b),
        (A, A, a, b),
        (A, B, LeafPin([0; 32]), b),
        (A, B, a, LeafPin([0; 32])),
        (A, B, a, a),
    ] {
        assert!(matches!(
            PairingBinding::from_trusted_pairing(local, remote, local_pin, remote_pin),
            Err(TlsError::Input),
        ));
    }
    let approved = binding(A, B);
    assert_eq!((approved.local_peer(), approved.remote_peer()), (A, B));
    assert_eq!((approved.local_pin(), approved.remote_pin()), (a, b));
    // Structural validation compares IDs with IDs and pins with pins. It must
    // not invent a requirement that a stable peer ID equal its certificate hash.
    let cross_pair = PairingBinding::from_trusted_pairing(A, B, LeafPin(B), LeafPin(A)).unwrap();
    assert_eq!(
        (cross_pair.local_peer(), cross_pair.local_pin()),
        (A, LeafPin(B))
    );

    let wrong = LeafPin([99; 32]);
    assert_ne!(wrong, a);
    assert_ne!(wrong, b);
    for client in [true, false] {
        let (socket, mut peer) = tcp_pair();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let socket = DeadlineStream::from_tcp(socket, Instant::now());
        let result = if client {
            connect_authenticated(
                socket,
                identity("client"),
                roots("ca"),
                PairingBinding::from_trusted_pairing(A, B, wrong, b).unwrap(),
                server_name("localhost"),
            )
        } else {
            accept_authenticated(
                socket,
                identity("server"),
                roots("ca"),
                PairingBinding::from_trusted_pairing(B, A, wrong, a).unwrap(),
            )
        };
        assert!(matches!(result, Err(TlsError::Pin)));
        let mut byte = [0u8; 1];
        assert_eq!(
            peer.read(&mut byte).unwrap(),
            0,
            "invalid local pin must emit no TLS bytes"
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum PeerFault {
    ServerPin,
    ClientPin,
    ServerTrust,
    ClientTrust,
    DnsName,
}

#[test]
fn raw_tls_enforces_remote_pins_trust_and_dns_at_the_responsible_endpoint() {
    let wrong = LeafPin([99; 32]);
    for fault in [
        PeerFault::ServerPin,
        PeerFault::ClientPin,
        PeerFault::ServerTrust,
        PeerFault::ClientTrust,
        PeerFault::DnsName,
    ] {
        let (client_socket, server_socket) = deadline_pair();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let remote_pin = if matches!(fault, PeerFault::ClientPin) {
                wrong
            } else {
                pin(A)
            };
            let root = if matches!(fault, PeerFault::ClientTrust) {
                "other-ca"
            } else {
                "ca"
            };
            let result = accept_authenticated(
                server_socket,
                identity("server"),
                roots(root),
                PairingBinding::from_trusted_pairing(B, A, pin(B), remote_pin).unwrap(),
            );
            match result {
                Ok(raw) => {
                    // Retain successful raw transport until the other endpoint
                    // has returned. TLS 1.3 completion is not bilateral policy
                    // acknowledgement, so the other side may still reject.
                    let _ = release_rx.recv_timeout(BUDGET);
                    drop(raw);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        });
        let remote_pin = if matches!(fault, PeerFault::ServerPin) {
            wrong
        } else {
            pin(B)
        };
        let root = if matches!(fault, PeerFault::ServerTrust) {
            "other-ca"
        } else {
            "ca"
        };
        let host = if matches!(fault, PeerFault::DnsName) {
            "wrong.invalid"
        } else {
            "localhost"
        };
        let result = connect_authenticated(
            client_socket,
            identity("client"),
            roots(root),
            PairingBinding::from_trusted_pairing(A, B, pin(A), remote_pin).unwrap(),
            server_name(host),
        );
        // A TLS 1.3 client may finish locally before server-side rejection.
        // Keep its successful transport open until that server verdict exists.
        let client_error = result.as_ref().err();
        let _ = release_tx.send(());
        let server_result = server.join().unwrap();
        match fault {
            PeerFault::ServerPin => assert!(matches!(client_error, Some(TlsError::Pin))),
            PeerFault::ClientPin => assert!(matches!(server_result, Err(TlsError::Pin))),
            PeerFault::ServerTrust | PeerFault::DnsName => {
                assert!(matches!(
                    client_error,
                    Some(TlsError::Io(io::ErrorKind::InvalidData))
                ));
            }
            PeerFault::ClientTrust => {
                assert!(matches!(
                    server_result,
                    Err(TlsError::Io(io::ErrorKind::InvalidData))
                ));
            }
        }
        drop(result);
    }
}

#[derive(Clone, Copy, Debug)]
enum PairedCase {
    Read,
    Denied,
    RevokedAfterTls,
}

struct ServerObservation {
    channel: ChannelContext,
    local_pin: LeafPin,
    remote_pin: LeafPin,
    session_id: [u8; 32],
    serving: Result<(), StreamError>,
    value: u64,
}

#[test]
fn actual_tls_parts_feed_one_outbound_read_and_current_paired_serving() {
    for (index, case) in [
        PairedCase::Read,
        PairedCase::Denied,
        PairedCase::RevokedAfterTls,
    ]
    .into_iter()
    .enumerate()
    {
        let original = 3100 + index as u128;
        let local_dir = Temp::new();
        let remote_dir = Temp::new();
        let local_cap = if matches!(case, PairedCase::Read) {
            PairingCapability::WriteFixture
        } else {
            PairingCapability::ReadFixture
        };
        let remote_cap = if matches!(case, PairedCase::Denied) {
            PairingCapability::WriteFixture
        } else {
            PairingCapability::ReadFixture
        };
        let local = paired_store(&local_dir, A, B, local_cap, Generation(3));
        let mut remote = paired_store(&remote_dir, B, A, remote_cap, Generation(7));
        let local_before = local_dir.snapshot();
        let remote_before = remote_dir.snapshot();
        let remote_state = remote_dir.0.join("state");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = listener.local_addr().unwrap();
        let deadline = Instant::now() + BUDGET;
        let mut attempt = outbound(&local, original, endpoint, deadline);
        let server = thread::spawn(move || {
            let approved = authority_binding(&remote, A);
            let socket = accept_before(listener, deadline).unwrap();
            let raw = accept_authenticated(
                DeadlineStream::from_tcp(socket, deadline),
                identity("server"),
                roots("ca"),
                approved,
            )
            .unwrap();
            let (transport, channel, local_pin, remote_pin) = raw.into_parts();
            assert_channel(channel);
            assert_eq!((local_pin, remote_pin), (pin(B), pin(A)));
            assert_eq!(
                fs::read(remote_state).unwrap(),
                remote_before,
                "TLS alone changes no durable authority"
            );
            if matches!(case, PairedCase::RevokedAfterTls) {
                remote
                    .pairing_handle(
                        A,
                        PairingAction::Revoke {
                            generation: Generation(7),
                        },
                    )
                    .unwrap()
                    .unwrap();
                assert!(remote
                    .pairing_state(A)
                    .unwrap()
                    .unwrap()
                    .active_record()
                    .is_none());
            }
            assert_eq!(
                remote.open_authenticated(A, PROTOCOL).unwrap(),
                Err(Outcome::Denied)
            );
            let mut stream =
                SessionStream::establish(transport, Role::Responder, channel, &offer(B, original))
                    .unwrap();
            let session_id = stream.session_id().unwrap();
            // B checks its own generation 7 and the actual TLS-observed A pin.
            // The caller's context continues to name A's independent generation 3.
            stream.bind_inbound_admission(managed_tls_resource_host(), B, [43;32], 1, managed_tls_resource_demand(), deadline).unwrap();
            let serving = stream.serve_one_paired(&mut remote, Generation(7), remote_pin);
            stream.close();
            ServerObservation {
                channel,
                local_pin,
                remote_pin,
                session_id,
                serving,
                value: remote.value().unwrap(),
            }
        });
        let calls = Cell::new(0);
        let observed_channel = RefCell::new(None);
        let raw_failure = RefCell::new(None);
        let result = attempt.run(&local, |permit, token, spec, effective_deadline| {
            calls.set(calls.get() + 1);
            assert_eq!(spec.local_generation, Generation(3));
            assert_eq!(token.context().peer_id, A);
            assert_eq!(token.context().target_id, B);
            assert_eq!(token.context().authority_generation, 3);
            let socket = dial(permit, effective_deadline)?;
            let raw = connect_authenticated(
                socket,
                identity("client"),
                roots("ca"),
                authority_binding(&local, B),
                server_name("localhost"),
            )
            .map_err(|error| {
                let mapped = connector_error(&error);
                *raw_failure.borrow_mut() = Some(error);
                mapped
            })?;
            let (transport, channel, local_pin, remote_pin) = raw.into_parts();
            assert_channel(channel);
            assert_eq!((local_pin, remote_pin), (pin(A), pin(B)));
            *observed_channel.borrow_mut() = Some(channel);
            Ok(AuthenticatedStream::from_trusted_adapter(
                transport, token, permit, channel, local_pin, remote_pin,
            ))
        });
        let served = server.join().unwrap();
        assert_eq!(calls.get(), 1);
        assert!(raw_failure.borrow().is_none());
        assert_eq!(*observed_channel.borrow(), Some(served.channel));
        assert_eq!((served.local_pin, served.remote_pin), (pin(B), pin(A)));
        assert_eq!(served.value, 0);
        let observed = match case {
            PairedCase::Read => {
                assert_eq!(served.serving, Ok(()));
                let mut ready = result.unwrap();
                assert_eq!(ready.session_id().unwrap(), served.session_id);
                assert_eq!(ready.evidence().decoded_outcome(), Some(Outcome::Value(0)));
                assert_eq!(ready.evidence().probe_id(), Some(original.to_be_bytes()));
                ready.close();
                assert!(ready.is_closed());
                ObservedOutcome::ReadyReported
            }
            PairedCase::Denied => {
                assert_eq!(served.serving, Ok(()));
                let failure = result.expect_err("local Read does not grant remote Read");
                assert!(matches!(
                    failure.cause(),
                    AttemptError::ProbeOutcome(Outcome::Denied)
                ));
                assert_eq!(failure.evidence().decoded_outcome(), Some(Outcome::Denied));
                assert!(failure.finalization_error().is_none());
                ObservedOutcome::Failed
            }
            PairedCase::RevokedAfterTls => {
                assert_eq!(
                    served.serving,
                    Err(StreamError::Durable(DurableExchangeError::Admission(
                        Outcome::Denied
                    )))
                );
                let failure =
                    result.expect_err("TLS success cannot bypass current paired revocation");
                assert!(
                    matches!(failure.cause(), AttemptError::Stream(error) if matches!(
                        error.as_ref(), StreamError::Io(io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe)
                    ))
                );
                assert!(failure.evidence().decoded_outcome().is_none());
                assert!(failure.finalization_error().is_none());
                ObservedOutcome::Uncertain
            }
        };
        let evidence = attempt.terminal_evidence().unwrap();
        assert_eq!(evidence.local_generation(), Generation(3));
        assert_eq!(evidence.session_id(), Some(served.session_id));
        assert_eq!(evidence.observation(), Some(observed));
        assert!(!evidence.independently_verified());
        let records = attempt.raw_records();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.raw.original_id, original);
        assert_eq!(record.context.authority_generation, 3);
        assert_eq!(record.raw.elapsed_us, evidence.elapsed_us());
        let observation = record.raw.observation.as_ref().unwrap();
        assert_eq!(observation.outcome, observed);
        assert_eq!(observation.evidence_sha256, evidence.sha256_hex());
        assert_eq!(observation.flags, SecurityFlags::default());
        assert!(
            attempt.report().is_err(),
            "one loopback attempt cannot qualify a cohort"
        );
        assert_eq!(local.value().unwrap(), 0);
        assert_eq!(local_dir.snapshot(), local_before);
        assert_consumed(&mut attempt, &local);
    }
}

#[test]
fn expired_and_stalled_raw_tls_never_return_an_authenticated_transport() {
    for client in [true, false] {
        for already_expired in [true, false] {
            let (socket, _held_peer) = tcp_pair();
            let deadline = if already_expired {
                Instant::now()
            } else {
                Instant::now() + Duration::from_millis(150)
            };
            let socket = DeadlineStream::from_tcp(socket, deadline);
            let result = if client {
                connect_authenticated(
                    socket,
                    identity("client"),
                    roots("ca"),
                    binding(A, B),
                    server_name("localhost"),
                )
            } else {
                accept_authenticated(socket, identity("server"), roots("ca"), binding(B, A))
            };
            assert!(matches!(result, Err(TlsError::Io(io::ErrorKind::TimedOut))));
            assert!(Instant::now() >= deadline);
        }
    }
}

#[test]
fn actual_tls_timeout_is_retained_by_outbound_without_replay_or_ready() {
    let local_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let before = local_dir.snapshot();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut attempt = outbound(&local, 3201, endpoint, deadline);
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let socket = accept_before(listener, deadline).unwrap();
        // Keep the actual peer connected, without replying to the TLS hello.
        // This observes a deadline, rather than manufacturing an EOF failure.
        let _ = release_rx.recv_timeout(BUDGET);
        drop(socket);
    });
    let calls = Cell::new(0);
    let raw_failure = RefCell::new(None);
    let result = attempt.run(&local, |permit, token, _, effective_deadline| {
        calls.set(calls.get() + 1);
        let socket = dial(permit, effective_deadline)?;
        let raw = connect_authenticated(
            socket,
            identity("client"),
            roots("ca"),
            authority_binding(&local, B),
            server_name("localhost"),
        )
        .map_err(|error| {
            let mapped = connector_error(&error);
            *raw_failure.borrow_mut() = Some(error);
            mapped
        })?;
        let (transport, channel, local_pin, remote_pin) = raw.into_parts();
        Ok(AuthenticatedStream::from_trusted_adapter(
            transport, token, permit, channel, local_pin, remote_pin,
        ))
    });
    let _ = release_tx.send(());
    server.join().unwrap();
    let failure = result.expect_err("stalled TLS cannot produce Ready");
    assert_eq!(calls.get(), 1);
    assert!(matches!(
        raw_failure.borrow().as_ref(),
        Some(TlsError::Io(io::ErrorKind::TimedOut))
    ));
    assert!(matches!(
        failure.cause(),
        AttemptError::Connector(ConnectorError::Io(io::ErrorKind::TimedOut))
    ));
    assert!(failure.finalization_error().is_none());
    assert!(failure.evidence().session_id().is_none());
    assert!(failure.evidence().decoded_outcome().is_none());
    assert_eq!(
        failure.evidence().observation(),
        Some(ObservedOutcome::TimedOut)
    );
    let records = attempt.raw_records();
    assert_eq!(records.len(), 1);
    let observation = records[0].raw.observation.as_ref().unwrap();
    assert_eq!(observation.original_id, 3201);
    assert_eq!(observation.outcome, ObservedOutcome::TimedOut);
    assert_eq!(observation.evidence_sha256, failure.evidence().sha256_hex());
    assert_eq!(observation.flags, SecurityFlags::default());
    assert_eq!(local.value().unwrap(), 0);
    assert_eq!(local_dir.snapshot(), before);
    assert_consumed(&mut attempt, &local);
}

// Full measured-request composition over disposable loopback TLS.
// This deliberately exercises the public controller rather than bypassing it
// with a manually constructed outbound attempt.
fn measured_tls_composition(case: PairedCase, original: u128, native: bool) {
    use rdc_connect_core::benchmark_evidence::{BenchmarkPlan, PlannedAttempt, Provenance};
    use rdc_connect_core::measured_route::{select, SelectionPolicy, SelectionRequest};
    use rdc_connect_core::native_discovery::native_capture;
    use rdc_connect_core::request_controller::{
        ControllerError, OutboundSettings, RequestController,
    };
    use rdc_connect_core::request_timing::RequestLedger;
    use rdc_connect_core::route_capture::AttemptContext;
    use rdc_connect_transport_tls::NativeTlsConnector;
    use rdc_fc1_discovery::RawInterface;
    use std::sync::atomic::Ordering;

    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let remote_cap = if matches!(case, PairedCase::Denied) {
        PairingCapability::WriteFixture
    } else {
        PairingCapability::ReadFixture
    };
    let mut remote = paired_store(&remote_dir, B, A, remote_cap, Generation(7));
    let local_before = local_dir.snapshot();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let started_at = Instant::now();
    let deadline = started_at + BUDGET;
    let context = AttemptContext {
        peer_id: A,
        target_id: B,
        authority_generation: 3,
    };
    let key = CohortKey {
        run_id: original,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "measured-authenticated-tls-loopback".into(),
        architecture: if cfg!(target_arch = "aarch64") {
            Architecture::Arm64
        } else {
            Architecture::Intel
        },
        environment_sha256: "ab".repeat(32),
        mode: RunMode::Synthetic,
    };
    let plan = BenchmarkPlan::new(
        key.clone(),
        vec![PlannedAttempt {
            original_id: original,
            context,
        }],
        Provenance {
            source_sha256: "11".repeat(32),
            artifact_sha256: "22".repeat(32),
            admission_sha256: "33".repeat(32),
        },
    )
    .unwrap();
    let mut ledger = RequestLedger::new(plan, started_at);
    // Explicitly suppress all DNS-SD polling in this loopback fixture.
    // The native provider and real route permit still participate in selection.
    let scope = if native && cfg!(target_os = "macos") {
        Some(RawInterface::named("lo0"))
    } else {
        None
    };
    let (capture, cancellation) = native_capture(
        "_rdc-fixture._tcp",
        1,
        Duration::from_millis(20),
        vec![ConfiguredPeer::new(
            endpoint.ip().to_string(),
            u32::from(endpoint.port()),
            scope,
            60,
        )],
        key,
        2,
    )
    .unwrap();
    cancellation.store(true, Ordering::Release);
    let selected = select(
        &mut ledger,
        capture,
        SelectionRequest {
            original_id: original,
            context,
            started_at,
            deadline,
            policy: SelectionPolicy::Refresh,
        },
    )
    .unwrap();
    if native && cfg!(target_os = "macos") {
        assert_eq!(selected.route.interface().unwrap().name(), Some("lo0"));
    }
    let mut controller = RequestController::new(
        &ledger,
        selected,
        OutboundSettings {
            local_pin: pin(A),
            remote_pin: pin(B),
            local_offer: offer(A, original),
        },
    )
    .unwrap();

    let server = thread::spawn(move || {
        let approved = authority_binding(&remote, A);
        let socket = accept_before(listener, deadline).unwrap();
        let authenticated = accept_authenticated(
            DeadlineStream::from_tcp(socket, deadline),
            identity("server"),
            roots("ca"),
            approved,
        )
        .unwrap();
        let (transport, channel, local_pin, remote_pin) = authenticated.into_parts();
        assert_channel(channel);
        assert_eq!((local_pin, remote_pin), (pin(B), pin(A)));
        if matches!(case, PairedCase::RevokedAfterTls) {
            remote
                .pairing_handle(
                    A,
                    PairingAction::Revoke {
                        generation: Generation(7),
                    },
                )
                .unwrap()
                .unwrap();
        }
        let mut stream =
            SessionStream::establish(transport, Role::Responder, channel, &offer(B, original))
                .unwrap();
        let session = stream.session_id().unwrap();
        stream.bind_inbound_admission(managed_tls_resource_host(), B, [43;32], 1, managed_tls_resource_demand(), deadline).unwrap();
        let serving = stream.serve_one_paired(&mut remote, Generation(7), remote_pin);
        stream.close();
        (session, serving, remote.value().unwrap())
    });
    let calls = Cell::new(0);
    let result = controller.run(
        &mut ledger,
        &local,
        |permit, token, spec, effective_deadline| {
            calls.set(calls.get() + 1);
            assert_eq!(token.context(), context);
            assert_eq!(spec.local_generation, Generation(3));
            if native {
                return NativeTlsConnector::new(
                    identity("client"),
                    roots("ca"),
                    server_name("localhost"),
                )
                .connect(permit, token, spec, effective_deadline);
            }
            let raw = connect_authenticated(
                dial(permit, effective_deadline)?,
                identity("client"),
                roots("ca"),
                authority_binding(&local, B),
                server_name("localhost"),
            )
            .map_err(|error| connector_error(&error))?;
            let (transport, channel, local_pin, remote_pin) = raw.into_parts();
            assert_channel(channel);
            Ok(AuthenticatedStream::from_trusted_adapter(
                transport, token, permit, channel, local_pin, remote_pin,
            ))
        },
    );
    let (session, serving, value) = server.join().unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(value, 0);
    let expected = match case {
        PairedCase::Read => {
            assert_eq!(serving, Ok(()));
            let mut ready = result.unwrap();
            assert_eq!(ready.session_id().unwrap(), session);
            assert_eq!(ready.evidence().decoded_outcome(), Some(Outcome::Value(0)));
            ready.close();
            ObservedOutcome::ReadyReported
        }
        PairedCase::Denied => {
            assert_eq!(serving, Ok(()));
            let failure = result.expect_err("remote denial cannot become Ready");
            assert!(matches!(failure.cause(), ControllerError::Outbound(inner)
                if matches!(inner.cause(), AttemptError::ProbeOutcome(Outcome::Denied))));
            assert!(failure.terminal_recorded());
            assert!(failure.finalization_error().is_none());
            ObservedOutcome::Failed
        }
        PairedCase::RevokedAfterTls => {
            assert_eq!(
                serving,
                Err(StreamError::Durable(DurableExchangeError::Admission(
                    Outcome::Denied
                )))
            );
            let failure = result.expect_err("revoked authority cannot become Ready");
            assert!(matches!(failure.cause(), ControllerError::Outbound(inner)
                if matches!(inner.cause(), AttemptError::Stream(_))));
            assert!(failure.terminal_recorded());
            assert!(failure.finalization_error().is_none());
            ObservedOutcome::Uncertain
        }
    };
    let evidence = controller.attempt_evidence().unwrap();
    assert_eq!(evidence.session_id(), Some(session));
    assert_eq!(evidence.observation(), Some(expected));
    assert!(!evidence.independently_verified());
    let raw = controller.capture().raw_records();
    assert_eq!(raw.len(), 1);
    let records = ledger.raw_records();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!((record.original_id, record.context), (original, context));
    assert!(record.pre_route.is_none());
    let bound = record.bound.as_ref().unwrap();
    assert_eq!(bound.observation.as_ref().unwrap().outcome, expected);
    assert_eq!(
        bound.observation.as_ref().unwrap().evidence_sha256,
        evidence.sha256_hex()
    );
    assert_eq!(bound.elapsed_us, raw[0].raw.elapsed_us);
    assert!(record.elapsed_us.unwrap() >= bound.elapsed_us.unwrap());
    let before = ledger.export().unwrap();
    assert_eq!(
        (
            before.planned,
            before.observed,
            before.missing,
            before.pending,
            before.terminal
        ),
        (1, 1, 0, 0, 1)
    );
    assert!(before.provisional_oracle_passed.is_none());
    let duplicate = controller
        .run::<TlsTransport, _>(&mut ledger, &local, |_, _, _, _| {
            panic!("duplicate original must not create a second socket")
        })
        .expect_err("duplicate original must be refused");
    assert!(matches!(duplicate.cause(), ControllerError::AlreadyRun));
    assert_eq!(ledger.export().unwrap(), before);
    assert_eq!(controller.capture().raw_records().len(), 1);
    assert_eq!(local_dir.snapshot(), local_before);
}

#[test]
fn measured_tls_ready_is_bound_to_original() {
    measured_tls_composition(PairedCase::Read, 8101, false);
}

#[test]
fn measured_tls_denial_is_terminal_and_never_ready() {
    measured_tls_composition(PairedCase::Denied, 8102, false);
}

#[test]
fn measured_tls_revocation_preserves_uncertainty_without_replay() {
    measured_tls_composition(PairedCase::RevokedAfterTls, 8103, false);
}

#[test]
fn native_scoped_tls_ready_is_bound_to_original() {
    measured_tls_composition(PairedCase::Read, 8201, true);
}

#[test]
fn native_scoped_tls_denial_remains_terminal() {
    measured_tls_composition(PairedCase::Denied, 8202, true);
}

#[test]
fn native_scoped_tls_revocation_never_replays() {
    measured_tls_composition(PairedCase::RevokedAfterTls, 8203, true);
}

#[test]
fn native_tls_rejects_wrong_original_identity_and_expired_deadline_before_connect() {
    use rdc_connect_core::route_capture::AttemptContext;
    use rdc_connect_transport_tls::NativeTlsConnector;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let started_at = Instant::now();
    let context = AttemptContext {
        peer_id: A,
        target_id: B,
        authority_generation: 3,
    };
    let cohort = CohortKey {
        run_id: 8301,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "native-connector-preflight".into(),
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
    let mut capture = ConnectionCapture::new(Inert, fallback, cohort, 2).unwrap();
    capture.refresh_with_clock(|| started_at).unwrap();
    let route = capture.best_route(started_at).unwrap();
    let token = capture
        .begin(8301, context, route.clone(), started_at)
        .unwrap();
    let permit = capture
        .with_route(&token, started_at, |permit, _| permit.clone())
        .unwrap();
    let spec = AttemptSpec {
        original_id: 8301,
        route,
        local_peer: A,
        remote_peer: B,
        local_generation: Generation(3),
        local_pin: pin(A),
        remote_pin: pin(B),
        local_offer: offer(A, 8301),
        deadline: started_at + BUDGET,
    };
    let mut wrong_original = spec.clone();
    wrong_original.original_id = 8302;
    let connector =
        || NativeTlsConnector::new(identity("client"), roots("ca"), server_name("localhost"));
    assert!(matches!(
        connector().connect(&permit, &token, &wrong_original, spec.deadline),
        Err(ConnectorError::Authentication)
    ));
    assert!(matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    assert!(matches!(
        NativeTlsConnector::new(identity("server"), roots("ca"), server_name("localhost")).connect(
            &permit,
            &token,
            &spec,
            spec.deadline
        ),
        Err(ConnectorError::Authentication)
    ));
    assert!(matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    assert!(matches!(
        connector().connect(&permit, &token, &spec, started_at),
        Err(ConnectorError::Io(io::ErrorKind::TimedOut))
    ));
    assert!(matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
}

// Managed session tests use disposable loopback only. The manager must never
// mistake a retained historical Ready receipt for current local authorization.
fn managed_selection(
    endpoint: SocketAddr,
    original: u128,
    deadline: Instant,
) -> (
    rdc_connect_core::request_timing::RequestLedger,
    rdc_connect_core::measured_route::SelectedRequest<Inert>,
    rdc_connect_core::request_controller::OutboundSettings,
) {
    managed_selection_for(endpoint, original, deadline, B, Generation(3))
}

fn managed_selection_for(
    endpoint: SocketAddr,
    original: u128,
    deadline: Instant,
    remote: PeerId,
    generation: Generation,
) -> (
    rdc_connect_core::request_timing::RequestLedger,
    rdc_connect_core::measured_route::SelectedRequest<Inert>,
    rdc_connect_core::request_controller::OutboundSettings,
) {
    directional_selection(endpoint, original, deadline, A, remote, generation)
}

fn directional_selection(
    endpoint: SocketAddr,
    original: u128,
    deadline: Instant,
    local: PeerId,
    remote: PeerId,
    generation: Generation,
) -> (
    rdc_connect_core::request_timing::RequestLedger,
    rdc_connect_core::measured_route::SelectedRequest<Inert>,
    rdc_connect_core::request_controller::OutboundSettings,
) {
    use rdc_connect_core::benchmark_evidence::{BenchmarkPlan, PlannedAttempt, Provenance};
    use rdc_connect_core::measured_route::{select, SelectionPolicy, SelectionRequest};
    use rdc_connect_core::request_controller::OutboundSettings;
    use rdc_connect_core::request_timing::RequestLedger;
    use rdc_connect_core::route_capture::AttemptContext;
    assert!(endpoint.ip().is_loopback());
    let at = Instant::now();
    let context = AttemptContext {
        peer_id: local,
        target_id: remote,
        authority_generation: generation.0,
    };
    let key = CohortKey {
        run_id: original,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Cold,
        host: "managed-connection-loopback".into(),
        architecture: if cfg!(target_arch = "aarch64") {
            Architecture::Arm64
        } else {
            Architecture::Intel
        },
        environment_sha256: "ab".repeat(32),
        mode: RunMode::Synthetic,
    };
    let plan = BenchmarkPlan::new(
        key.clone(),
        vec![PlannedAttempt {
            original_id: original,
            context,
        }],
        Provenance {
            source_sha256: "11".repeat(32),
            artifact_sha256: "22".repeat(32),
            admission_sha256: "33".repeat(32),
        },
    )
    .unwrap();
    let mut ledger = RequestLedger::new(plan, at);
    let fallback = ConfiguredPeerFallback::new(vec![ConfiguredPeer::new(
        endpoint.ip().to_string(),
        u32::from(endpoint.port()),
        None,
        60,
    )])
    .unwrap();
    let capture = ConnectionCapture::new(Inert, fallback, key, 2).unwrap();
    let selected = select(
        &mut ledger,
        capture,
        SelectionRequest {
            original_id: original,
            context,
            started_at: at,
            deadline,
            policy: SelectionPolicy::Refresh,
        },
    )
    .unwrap();
    (
        ledger,
        selected,
        OutboundSettings {
            local_pin: pin(local),
            remote_pin: pin(remote),
            local_offer: offer(local, original),
        },
    )
}

// Independent loopback fixture hosts represent the two endpoint runtimes.
fn managed_tls_resource_host() -> std::sync::Arc<rdc_connect_core::runtime_admission::HostAdmission> {
    use rdc_connect_core::runtime_admission::*;
    let capacity = Resources { work_units: 4, buffered_bytes: 4096, expensive_ops: 4 };
    let host = HostAdmission::shared(AdmissionConfig {
        max_entries: 32, max_targets: 4, max_sessions: 4,
        per_target_capacity: capacity, host_capacity: capacity, hub_capacity: capacity,
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30), max_operation_lifetime: Duration::from_secs(30),
        busy_retry_after: Duration::from_millis(10), max_retry_after: Duration::from_millis(80),
    }).unwrap();
    let now=Instant::now();
    host.update_telemetry(TelemetrySample::calibrated(1,now+Duration::from_secs(30),capacity,capacity,MeasuredCpu::from_per_mille(100),None),now).unwrap();
    host
}
fn managed_tls_resource_demand() -> rdc_connect_core::runtime_admission::WorkDemand {
    use rdc_connect_core::runtime_admission::*;
    WorkDemand { local: Resources { work_units: 1, buffered_bytes: 512, expensive_ops: 0 }, hub: Resources::default(), class: WorkClass { id: 1, mode: WorkMode::Ordinary } }
}

fn managed_tls_client(
    store: &DurableCore,
    endpoint: SocketAddr,
    original: u128,
    deadline: Instant,
    history_capacity: usize,
) -> rdc_connect_core::managed_connection::ManagedConnection<TlsTransport> {
    use rdc_connect_core::managed_connection::ManagedConnection;
    use rdc_connect_transport_tls::NativeTlsConnector;
    let (mut ledger, selected, settings) = managed_selection(endpoint, original, deadline);
    let mut managed = ManagedConnection::connect(
        &mut ledger,
        selected,
        settings,
        store,
        history_capacity,
        |permit, token, spec, effective_deadline| {
            NativeTlsConnector::new(identity("client"), roots("ca"), server_name("localhost"))
                .connect(permit, token, spec, effective_deadline)
        },
    )
    .unwrap();
    let receipt = ledger.export().unwrap();
    assert_eq!(
        (receipt.planned, receipt.terminal, receipt.pending),
        (1, 1, 0)
    );
    managed.bind_read_admission(managed_tls_resource_host(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    managed
}

fn managed_tls_server(
    listener: TcpListener,
    remote: &mut DurableCore,
    original: u128,
    deadline: Instant,
) -> SessionStream<TlsTransport> {
    let approved = authority_binding(remote, A);
    let socket = accept_before(listener, deadline).unwrap();
    let raw = accept_authenticated(
        DeadlineStream::from_tcp(socket, deadline),
        identity("server"),
        roots("ca"),
        approved,
    )
    .unwrap();
    let (transport, channel, local_pin, remote_pin) = raw.into_parts();
    assert_channel(channel);
    assert_eq!((local_pin, remote_pin), (pin(B), pin(A)));
    let mut stream = SessionStream::establish(transport, Role::Responder, channel, &offer(B, original)).unwrap();
    stream.bind_inbound_admission(managed_tls_resource_host(), [22;32], [43;32], 1, managed_tls_resource_demand(), deadline).unwrap();
    stream
}

#[test]
fn managed_connection_reuses_stream_only_for_fresh_bounded_reads() {
    use rdc_connect_core::managed_connection::{ManagedError, ManagedStatus, Retirement};
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let mut remote = paired_store(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    );
    let local_before = local_dir.snapshot();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 9101;
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        let session = stream.session_id().unwrap();
        for _ in 0..3 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        // A fourth operation must never be emitted by duplicate/full/closed cases.
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        (session, remote.value().unwrap())
    });
    let mut managed = managed_tls_client(&local, endpoint, original, deadline, 3);
    assert_eq!(managed.status(&local), ManagedStatus::LocallyReady);
    let session = managed.session_id(&local).unwrap();
    assert!(matches!(
        managed.read(&local, original),
        Err(ManagedError::DuplicateOriginal)
    ));
    assert!(matches!(
        managed.read(&local, 0),
        Err(ManagedError::InvalidOriginal)
    ));
    assert_eq!(managed.read(&local, 9102).unwrap(), Outcome::Value(0));
    assert!(matches!(
        managed.read(&local, 9102),
        Err(ManagedError::DuplicateOriginal)
    ));
    assert_eq!(managed.read(&local, 9103).unwrap(), Outcome::Value(0));
    assert!(matches!(
        managed.read(&local, 9104),
        Err(ManagedError::HistoryFull)
    ));
    assert_eq!(managed.session_id(&local).unwrap(), session);
    managed.close();
    managed.close();
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::Closed)
    );
    assert!(matches!(
        managed.read(&local, 9105),
        Err(ManagedError::Retired(Retirement::Closed))
    ));
    assert_eq!(server.join().unwrap(), (session, 0));
    assert_eq!(local_dir.snapshot(), local_before);
}

#[test]
fn managed_connection_local_revocation_retires_before_further_io() {
    use rdc_connect_core::managed_connection::{ManagedError, ManagedStatus, Retirement};
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let mut local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let mut remote = paired_store(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 9201;
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        remote.value().unwrap()
    });
    let mut managed = managed_tls_client(&local, endpoint, original, deadline, 4);
    local
        .pairing_handle(
            B,
            PairingAction::Revoke {
                generation: Generation(3),
            },
        )
        .unwrap()
        .unwrap();
    let after = local_dir.snapshot();
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::AuthorityChanged)
    );
    assert!(matches!(
        managed.read(&local, 9202),
        Err(ManagedError::Retired(Retirement::AuthorityChanged))
    ));
    assert!(matches!(
        managed.session_id(&local),
        Err(ManagedError::Retired(Retirement::AuthorityChanged))
    ));
    managed.close();
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::AuthorityChanged)
    );
    assert_eq!(server.join().unwrap(), 0);
    assert_eq!(local_dir.snapshot(), after);
}

#[test]
fn managed_connection_remote_revocation_never_reconnects_or_replays() {
    use rdc_connect_core::managed_connection::{ManagedError, ManagedStatus, Retirement};
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let mut remote = paired_store(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 9301;
    let deadline = Instant::now() + BUDGET;
    let (revoked_tx, revoked_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        remote
            .pairing_handle(
                A,
                PairingAction::Revoke {
                    generation: Generation(7),
                },
            )
            .unwrap()
            .unwrap();
        revoked_tx.send(()).unwrap();
        assert_eq!(
            stream.serve_one_paired(&mut remote, Generation(7), pin(A)),
            Err(StreamError::Durable(DurableExchangeError::Admission(
                Outcome::Denied
            )))
        );
        stream.close();
        remote.value().unwrap()
    });
    let mut managed = managed_tls_client(&local, endpoint, original, deadline, 4);
    revoked_rx.recv_timeout(BUDGET).unwrap();
    assert!(matches!(
        managed.read(&local, 9302),
        Err(ManagedError::Stream(_))
    ));
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::TransportFailed)
    );
    assert!(matches!(
        managed.read(&local, 9302),
        Err(ManagedError::Retired(Retirement::TransportFailed))
    ));
    assert_eq!(server.join().unwrap(), 0);
}

#[test]
fn managed_connection_expiry_is_sticky_and_does_not_extend_transport_deadline() {
    use rdc_connect_core::managed_connection::{ManagedError, ManagedStatus, Retirement};
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let mut remote = paired_store(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 9401;
    let deadline = Instant::now() + Duration::from_secs(3);
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        remote.value().unwrap()
    });
    let mut managed = managed_tls_client(&local, endpoint, original, deadline, 4);
    thread::sleep(deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(5));
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::Expired)
    );
    assert!(matches!(
        managed.read(&local, 9402),
        Err(ManagedError::Retired(Retirement::Expired))
    ));
    managed.close();
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::Expired)
    );
    assert_eq!(server.join().unwrap(), 0);
}

#[test]
fn managed_connection_rejects_capacity_before_any_connector_callback() {
    use rdc_connect_core::managed_connection::{ManagedConnection, ManagedError};
    let temp = Temp::new();
    let local = paired_store(&temp, A, B, PairingCapability::WriteFixture, Generation(3));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    for (id, capacity) in [(9501, 0), (9502, 4097)] {
        let (mut ledger, selected, settings) = managed_selection(endpoint, id, deadline);
        let result = ManagedConnection::<TlsTransport>::connect(
            &mut ledger,
            selected,
            settings,
            &local,
            capacity,
            |_, _, _, _| panic!("invalid capacity must not enter connector"),
        );
        assert!(matches!(result, Err(ManagedError::InvalidCapacity)));
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }
}

// A transport panic is a retirement event, not permission to replay.
struct PanicOnManagedWrite {
    inner: TlsTransport,
    fail: std::rc::Rc<Cell<bool>>,
}

impl Read for PanicOnManagedWrite {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.inner.read(bytes)
    }
}

impl Write for PanicOnManagedWrite {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        assert!(!self.fail.get(), "injected managed write panic");
        self.inner.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl rdc_connect_core::session_stream::DeadlineIo for PanicOnManagedWrite {
    fn check_deadline(&mut self) -> io::Result<()> {
        rdc_connect_core::session_stream::DeadlineIo::check_deadline(&mut self.inner)
    }
}

#[test]
fn managed_connection_transport_panic_retires_without_replay() {
    use rdc_connect_core::managed_connection::{
        ManagedConnection, ManagedError, ManagedStatus, Retirement,
    };
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let mut remote = paired_store(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 9601;
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        remote.value().unwrap()
    });
    let flag = std::rc::Rc::new(Cell::new(false));
    let transport_flag = flag.clone();
    let (mut ledger, selected, settings) = managed_selection(endpoint, original, deadline);
    let mut managed = ManagedConnection::connect(
        &mut ledger,
        selected,
        settings,
        &local,
        4,
        move |permit, token, _, effective_deadline| {
            let raw = connect_authenticated(
                dial(permit, effective_deadline)?,
                identity("client"),
                roots("ca"),
                binding(A, B),
                server_name("localhost"),
            )
            .map_err(|e| connector_error(&e))?;
            let (transport, channel, local_pin, remote_pin) = raw.into_parts();
            Ok(AuthenticatedStream::from_trusted_adapter(
                PanicOnManagedWrite {
                    inner: transport,
                    fail: transport_flag,
                },
                token,
                permit,
                channel,
                local_pin,
                remote_pin,
            ))
        },
    )
    .unwrap();
    managed.bind_read_admission(managed_tls_resource_host(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    assert_eq!(managed.status(&local), ManagedStatus::LocallyReady);
    flag.set(true);
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = managed.read(&local, 9602);
    }));
    assert!(failure.is_err());
    flag.set(false);
    assert_eq!(
        managed.status(&local),
        ManagedStatus::Retired(Retirement::TransportFailed)
    );
    assert!(matches!(
        managed.read(&local, 9602),
        Err(ManagedError::Retired(Retirement::TransportFailed))
    ));
    assert_eq!(server.join().unwrap(), 0);
}

// Manager coverage uses distinct disposable peer identities and only ephemeral
// loopback sockets. No live service, LAN discovery or external device effects.
fn manager_connector(
    permit: &ConnectPermit,
    token: &rdc_connect_core::route_capture::AttemptToken,
    spec: &AttemptSpec,
    deadline: Instant,
) -> Result<AuthenticatedStream<TlsTransport>, ConnectorError> {
    rdc_connect_transport_tls::NativeTlsConnector::new(
        identity("client"),
        roots("ca"),
        server_name("localhost"),
    )
    .connect(permit, token, spec, deadline)
}

fn add_manager_pair(store: &mut DurableCore, peer: PeerId, generation: Generation) {
    store
        .configure_pairing(peer, pin(A), CLOCK)
        .unwrap()
        .unwrap();
    let install = local_commit(
        store,
        A,
        peer,
        one_capability(PairingCapability::WriteFixture),
        generation,
    );
    store
        .pairing_handle(
            peer,
            PairingAction::RecordRemoteCommit {
                ticket: install.ticket,
                acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                    install.ticket,
                    install.record.digest(),
                ),
            },
        )
        .unwrap()
        .unwrap();
}

fn manager_peer_server(
    listener: TcpListener,
    remote: &mut DurableCore,
    peer: PeerId,
    original: u128,
    deadline: Instant,
) -> SessionStream<TlsTransport> {
    let socket = accept_before(listener, deadline).unwrap();
    let raw = accept_authenticated(
        DeadlineStream::from_tcp(socket, deadline),
        identity(if peer == B { "server" } else { "server2" }),
        roots("ca"),
        authority_binding(remote, A),
    )
    .unwrap();
    let (transport, channel, local_pin, remote_pin) = raw.into_parts();
    assert_eq!((channel.initiator, channel.responder), (A, peer));
    assert_eq!((local_pin, remote_pin), (pin(peer), pin(A)));
    let mut stream = SessionStream::establish(transport, Role::Responder, channel, &offer(peer, original)).unwrap();
    stream.bind_inbound_admission(managed_tls_resource_host(), peer, [43;32], 1, managed_tls_resource_demand(), deadline).unwrap();
    stream
}

#[test]
fn connection_manager_reconnects_with_fresh_session_and_never_reuses_originals() {
    use rdc_connect_core::connection_manager::{ConnectionManager, ManagerError, ManagerStatus};
    use rdc_connect_core::managed_connection::Retirement;
    let local_dir = Temp::new();
    let remote_dir = Temp::new();
    let local = paired_store(
        &local_dir,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    );
    let mut remote = paired_store(
        &remote_dir,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    );
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint1 = first.local_addr().unwrap();
    let endpoint2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut first = managed_tls_server(first, &mut remote, 10101, deadline);
        let id1 = first.session_id().unwrap();
        for _ in 0..2 {
            first
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(first
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut second = managed_tls_server(second, &mut remote, 10103, deadline);
        let id2 = second.session_id().unwrap();
        for _ in 0..2 {
            second
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(second
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        (id1, id2, remote.value().unwrap())
    });
    let mut manager = ConnectionManager::<TlsTransport>::new(A, 1, 4, 4).unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint1, 10101, deadline);
    manager
        .connect(&mut ledger, selected, settings, &local, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    manager.bind_read_admission(B, resource_host.clone(), B, [43;32], 1, managed_tls_resource_demand()).unwrap();
    let id1 = manager.session_id(&local, B).unwrap();
    assert_eq!(manager.read(&local, B, 10102).unwrap(), Outcome::Value(0));
    assert_eq!(manager.claimed_count(), 2);
    assert_eq!(manager.route_changed(B), ManagerStatus::RouteChanged);
    assert_eq!(manager.status(&local, B), ManagerStatus::RouteChanged);
    let (mut ledger, selected, settings) = managed_selection(endpoint2, 10102, deadline);
    assert!(matches!(
        manager.reconnect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("old read original cannot reconnect")
        ),
        Err(ManagerError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) = managed_selection(endpoint2, 10103, deadline);
    manager
        .reconnect(&mut ledger, selected, settings, &local, manager_connector)
        .unwrap();
    manager.bind_read_admission(B, resource_host.clone(), B, [44;32], 2, managed_tls_resource_demand()).unwrap();
    let id2 = manager.session_id(&local, B).unwrap();
    assert_ne!(id1, id2);
    assert!(matches!(
        manager.read(&local, B, 10101),
        Err(ManagerError::DuplicateOriginal)
    ));
    assert!(matches!(
        manager.read(&local, B, 10102),
        Err(ManagerError::DuplicateOriginal)
    ));
    assert_eq!(manager.read(&local, B, 10104).unwrap(), Outcome::Value(0));
    assert_eq!(manager.claimed_count(), 4);
    assert!(matches!(
        manager.read(&local, B, 10105),
        Err(ManagerError::HistoryFull)
    ));
    assert_eq!(manager.close(B), ManagerStatus::Retired(Retirement::Closed));
    assert_eq!(
        manager.route_changed(B),
        ManagerStatus::Retired(Retirement::Closed)
    );
    assert_eq!(worker.join().unwrap(), (id1, id2, 0));
}

#[test]
fn connection_manager_isolates_two_peers_and_rejects_cross_target_replay() {
    use rdc_connect_core::connection_manager::{ConnectionManager, ManagerError, ManagerStatus};
    use rdc_connect_core::managed_connection::Retirement;
    let a = Temp::new();
    let b = Temp::new();
    let c = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    add_manager_pair(&mut local, C, Generation(5));
    let mut remote_b = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let mut remote_c = paired_store(&c, C, A, PairingCapability::ReadFixture, Generation(9));
    let before = a.snapshot();
    let listener_b = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let listener_c = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint_b = listener_b.local_addr().unwrap();
    let endpoint_c = listener_c.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let b_worker = thread::spawn(move || {
        let mut stream = manager_peer_server(listener_b, &mut remote_b, B, 10201, deadline);
        let id = stream.session_id().unwrap();
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote_b, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote_b, Generation(7), pin(A))
            .is_err());
        (id, remote_b.value().unwrap())
    });
    let c_worker = thread::spawn(move || {
        let mut stream = manager_peer_server(listener_c, &mut remote_c, C, 10203, deadline);
        let id = stream.session_id().unwrap();
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote_c, Generation(9), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote_c, Generation(9), pin(A))
            .is_err());
        (id, remote_c.value().unwrap())
    });
    let mut manager = ConnectionManager::<TlsTransport>::new(A, 2, 8, 4).unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint_b, 10201, deadline);
    manager
        .connect(&mut ledger, selected, settings, &local, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    manager.bind_read_admission(B, resource_host.clone(), B, [43;32], 1, managed_tls_resource_demand()).unwrap();
    assert_eq!(manager.read(&local, B, 10202).unwrap(), Outcome::Value(0));
    let (mut ledger, selected, settings) =
        managed_selection_for(endpoint_c, 10202, deadline, C, Generation(5));
    assert!(matches!(
        manager.connect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("cross-target replay must be refused")
        ),
        Err(ManagerError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) =
        managed_selection_for(endpoint_c, 10203, deadline, C, Generation(5));
    manager
        .connect(&mut ledger, selected, settings, &local, manager_connector)
        .unwrap();
    manager.bind_read_admission(C, resource_host.clone(), C, [44;32], 1, managed_tls_resource_demand()).unwrap();
    let id_b = manager.session_id(&local, B).unwrap();
    let id_c = manager.session_id(&local, C).unwrap();
    assert_ne!(id_b, id_c);
    assert_eq!(manager.status(&local, B), ManagerStatus::LocallyReady);
    assert_eq!(manager.status(&local, C), ManagerStatus::LocallyReady);
    assert!(matches!(
        manager.read(&local, C, 10202),
        Err(ManagerError::DuplicateOriginal)
    ));
    assert_eq!(manager.close(B), ManagerStatus::Retired(Retirement::Closed));
    assert_eq!(manager.read(&local, C, 10204).unwrap(), Outcome::Value(0));
    manager.shutdown();
    assert_eq!(
        manager.status(&local, C),
        ManagerStatus::Retired(Retirement::Closed)
    );
    assert!(matches!(
        manager.read(&local, C, 10205),
        Err(ManagerError::Stopped)
    ));
    assert!(matches!(
        manager.session_id(&local, C),
        Err(ManagerError::Stopped)
    ));
    let (mut ledger, selected, settings) = managed_selection(endpoint_b, 10206, deadline);
    assert!(matches!(
        manager.connect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("stopped owner must not connect")
        ),
        Err(ManagerError::Stopped)
    ));
    assert_eq!(manager.claimed_count(), 4);
    assert_eq!(b_worker.join().unwrap(), (id_b, 0));
    assert_eq!(c_worker.join().unwrap(), (id_c, 0));
    assert_eq!(a.snapshot(), before);
}

#[test]
fn connection_manager_revoked_authority_cannot_reconnect() {
    use rdc_connect_core::connection_manager::{ConnectionManager, ManagerError, ManagerStatus};
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let replacement = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    replacement.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 10301, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut manager = ConnectionManager::<TlsTransport>::new(A, 1, 4, 4).unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 10301, deadline);
    manager
        .connect(&mut ledger, selected, settings, &local, manager_connector)
        .unwrap();
    assert_eq!(manager.route_changed(B), ManagerStatus::RouteChanged);
    local
        .pairing_handle(
            B,
            PairingAction::Revoke {
                generation: Generation(3),
            },
        )
        .unwrap()
        .unwrap();
    let after = a.snapshot();
    let (mut ledger, selected, settings) =
        managed_selection(replacement.local_addr().unwrap(), 10302, deadline);
    assert!(matches!(
        manager.reconnect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("revoked pairing cannot connect")
        ),
        Err(ManagerError::AuthorityDenied(_) | ManagerError::AuthorityChanged)
    ));
    assert_ne!(manager.status(&local, B), ManagerStatus::LocallyReady);
    assert_eq!(manager.claimed_count(), 1);
    assert!(matches!(replacement.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    assert_eq!(a.snapshot(), after);
    worker.join().unwrap();
}

#[test]
fn connection_manager_panicked_dispatch_keeps_opening_and_global_claim() {
    use rdc_connect_core::connection_manager::{ConnectionManager, ManagerError, ManagerStatus};
    use rdc_connect_core::managed_connection::Retirement;
    let a = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let mut manager = ConnectionManager::<TlsTransport>::new(A, 1, 8, 4).unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 10401, deadline);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = manager.connect(&mut ledger, selected, settings, &local, |_, _, _, _| {
            panic!("injected connector panic")
        });
    }));
    assert!(result.is_err());
    assert_eq!(manager.status(&local, B), ManagerStatus::Opening);
    assert_eq!(manager.claimed_count(), 1);
    let (mut ledger, selected, settings) = managed_selection(endpoint, 10401, deadline);
    assert!(matches!(
        manager.connect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("replay must not dispatch")
        ),
        Err(ManagerError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) = managed_selection(endpoint, 10402, deadline);
    assert!(matches!(
        manager.reconnect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("unknown opening must not reconnect")
        ),
        Err(ManagerError::ReconnectNotEligible)
    ));
    assert_eq!(manager.close(B), ManagerStatus::Retired(Retirement::Closed));
    assert_eq!(manager.claimed_count(), 1);
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}

#[test]
fn connection_manager_enforces_bounded_admission_and_retains_failed_original() {
    use rdc_connect_core::connection_manager::{ConnectionManager, ManagerError, ManagerStatus};
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    add_manager_pair(&mut local, C, Generation(5));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    for (peer, targets, originals, history) in [
        ([0; 32], 1, 1, 1),
        (A, 0, 1, 1),
        (A, 65, 1, 1),
        (A, 1, 0, 1),
        (A, 1, 4097, 1),
        (A, 1, 1, 0),
        (A, 1, 1, 4097),
    ] {
        assert!(matches!(
            ConnectionManager::<TlsTransport>::new(peer, targets, originals, history),
            Err(ManagerError::InvalidConfig)
        ));
    }
    let mut manager = ConnectionManager::<TlsTransport>::new(A, 1, 4, 4).unwrap();
    let (mut ledger, mut selected, settings) = managed_selection(endpoint, 10501, deadline);
    selected.request.context.peer_id = C;
    assert!(matches!(
        manager.connect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("invalid local context must not dispatch")
        ),
        Err(ManagerError::InvalidContext)
    ));
    assert_eq!(manager.claimed_count(), 0);
    let (mut ledger, selected, settings) = managed_selection(endpoint, 10502, deadline);
    let calls = Cell::new(0);
    assert!(matches!(
        manager.connect(&mut ledger, selected, settings, &local, |_, _, _, _| {
            calls.set(calls.get() + 1);
            Err(ConnectorError::Io(io::ErrorKind::ConnectionRefused))
        }),
        Err(ManagerError::Managed(_))
    ));
    assert_eq!(calls.get(), 1);
    assert_eq!(manager.status(&local, B), ManagerStatus::Failed);
    assert_eq!(manager.claimed_count(), 1);
    let (mut ledger, selected, settings) =
        managed_selection_for(endpoint, 10503, deadline, C, Generation(5));
    assert!(matches!(
        manager.connect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("target capacity must refuse")
        ),
        Err(ManagerError::TargetFull)
    ));
    let (mut ledger, selected, settings) = managed_selection(endpoint, 10504, deadline);
    assert!(matches!(
        manager.reconnect(
            &mut ledger,
            selected,
            settings,
            &local,
            |_, _, _, _| panic!("failed initial connect must not reconnect")
        ),
        Err(ManagerError::ReconnectNotEligible)
    ));
    assert_eq!(manager.claimed_count(), 1);
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}

// Persistent owner qualification uses the same private DurableCore snapshot
// and independently retained checkpoints, never installed credentials.
#[test]
fn persistent_owner_reopen_retains_claims_and_rejects_replayed_connect_and_read() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::connection_manager::ManagerStatus;
    use rdc_connect_core::outbound_claims::{ClaimCheckpoint, ClaimKind};
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let next = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint1 = first.local_addr().unwrap();
    let endpoint2 = next.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 11001, deadline);
        let id1 = stream.session_id().unwrap();
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut stream = managed_tls_server(next, &mut remote, 11003, deadline);
        let id2 = stream.session_id().unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        (id1, id2)
    });
    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        8,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint1, 11001, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let id1 = owner.session_id(B).unwrap();
    assert_eq!(owner.read(B, 11002).unwrap(), Outcome::Value(0));
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 2);
    owner.shutdown();
    drop(owner);
    drop(local);
    let mut local = DurableCore::open(&a.0, A).unwrap();
    assert!(local.verify_outbound_checkpoint(checkpoint).unwrap());
    assert!(matches!(
        PersistentConnectionManager::<TlsTransport>::new(
            &mut local,
            A,
            1,
            8,
            4,
            ClaimCheckpoint::empty(A)
        ),
        Err(PersistentError::CheckpointMismatch)
    ));
    let claims = local.outbound_claims().unwrap();
    assert_eq!(
        claims
            .iter()
            .map(|c| (c.original_id, c.target, c.generation, c.kind))
            .collect::<Vec<_>>(),
        vec![
            (11001, B, Generation(3), ClaimKind::Connect),
            (11002, B, Generation(3), ClaimKind::Read)
        ]
    );
    local
        .resume_pairing(
            CLOCK,
            &std::collections::BTreeMap::from([(B, Generation(3))]),
        )
        .unwrap()
        .unwrap();
    let mut owner =
        PersistentConnectionManager::<TlsTransport>::new(&mut local, A, 1, 8, 4, checkpoint)
            .unwrap();
    assert_eq!(owner.status(B), ManagerStatus::Unknown);
    for id in [11001, 11002] {
        let (mut ledger, selected, settings) = managed_selection(endpoint2, id, deadline);
        assert!(matches!(
            owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
                "persisted claim must never dispatch"
            )),
            Err(PersistentError::DuplicateOriginal)
        ));
    }
    let (mut ledger, selected, settings) = managed_selection(endpoint2, 11003, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [44;32], 2, managed_tls_resource_demand()).unwrap();
    let id2 = owner.session_id(B).unwrap();
    assert_ne!(id1, id2);
    assert!(matches!(
        owner.read(B, 11002),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 3);
    owner.shutdown();
    drop(owner);
    assert!(local.verify_outbound_checkpoint(checkpoint).unwrap());
    assert_eq!(worker.join().unwrap(), (id1, id2));
}

#[test]
fn persistent_owner_claim_survives_failed_and_panicked_dispatch() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    add_manager_pair(&mut local, C, Generation(5));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        2,
        8,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 11101, deadline);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| Err(
            ConnectorError::Io(io::ErrorKind::ConnectionRefused)
        )),
        Err(PersistentError::Manager(_))
    ));
    let (mut ledger, selected, settings) =
        managed_selection_for(endpoint, 11102, deadline, C, Generation(5));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            panic!("injected dispatch interruption")
        });
    }));
    assert!(result.is_err());
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 2);
    drop(owner);
    drop(local);
    let mut local = DurableCore::open(&a.0, A).unwrap();
    local
        .resume_pairing(
            CLOCK,
            &std::collections::BTreeMap::from([(B, Generation(3)), (C, Generation(5))]),
        )
        .unwrap()
        .unwrap();
    let mut owner =
        PersistentConnectionManager::<TlsTransport>::new(&mut local, A, 2, 8, 4, checkpoint)
            .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection_for(endpoint, 11101, deadline, C, Generation(5));
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "cross-peer consumed claim must never dispatch"
        )),
        Err(PersistentError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) = managed_selection(endpoint, 11102, deadline);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "interrupted claim must never dispatch"
        )),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert_eq!(owner.checkpoint().unwrap(), checkpoint);
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}

#[test]
fn persistent_owner_rejects_snapshot_rollback_and_corruption() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    use rdc_connect_core::snapshot;
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let old = a.snapshot();
    assert!(old.starts_with(b"RDCCSNP2"));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + BUDGET;
    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        4,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(listener.local_addr().unwrap(), 11201, deadline);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| Err(
            ConnectorError::Io(io::ErrorKind::ConnectionRefused)
        )),
        Err(PersistentError::Manager(_))
    ));
    let checkpoint = owner.checkpoint().unwrap();
    drop(owner);
    let bytes = a.snapshot();
    assert!(bytes.starts_with(b"RDCCSNP3"));
    let restored = snapshot::decode(&bytes, A).unwrap();
    assert_eq!(snapshot::encode(&restored).unwrap(), bytes);
    assert!(snapshot::decode(&bytes, B).is_err());
    assert!(snapshot::decode(&bytes[..bytes.len() - 1], A).is_err());
    let mut corrupt = bytes.clone();
    corrupt[20] ^= 1;
    assert!(snapshot::decode(&corrupt, A).is_err());
    let mut corrupt = bytes.clone();
    let n = corrupt.len();
    corrupt[n - 33] = 99;
    let digest = Sha256::digest(&corrupt[..n - 32]);
    corrupt[n - 32..].copy_from_slice(&digest);
    assert!(
        snapshot::decode(&corrupt, A).is_err(),
        "valid checksum cannot bless an unknown claim kind"
    );
    let mut duplicate = bytes[..bytes.len() - 32].to_vec();
    duplicate[12..16].copy_from_slice(&2u32.to_le_bytes());
    duplicate.extend_from_slice(&bytes[bytes.len() - 32 - 89..bytes.len() - 32]);
    let digest = Sha256::digest(&duplicate);
    duplicate.extend_from_slice(&digest);
    assert!(
        snapshot::decode(&duplicate, A).is_err(),
        "duplicate original must fail canonical validation"
    );
    drop(local);
    fs::write(a.0.join("state"), old).unwrap();
    let mut local = DurableCore::open(&a.0, A).unwrap();
    assert!(!local.verify_outbound_checkpoint(checkpoint).unwrap());
    assert!(matches!(
        PersistentConnectionManager::<TlsTransport>::new(&mut local, A, 1, 4, 4, checkpoint),
        Err(PersistentError::CheckpointMismatch)
    ));
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}

#[test]
fn persistent_owner_refuses_tampered_store_before_dispatch() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + BUDGET;
    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        4,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    fs::write(a.0.join("state"), b"invalid fixture snapshot").unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(listener.local_addr().unwrap(), 11301, deadline);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "unverified persistence must not dispatch"
        )),
        Err(PersistentError::Store(_))
    ));
    assert!(owner.checkpoint().is_err());
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}

#[test]
fn persistent_owner_claim_survives_actual_process_exit() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    const CHILD: &str = "RDC_TEST_PERSISTENT_OWNER_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = std::path::PathBuf::from(path);
        assert_eq!(
            path.parent(),
            Some(fixture().canonicalize().unwrap().as_path())
        );
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("rdc-authenticated-tls-"));
        assert_eq!(path.canonicalize().unwrap(), path);
        let mut local = DurableCore::open(&path, A).unwrap();
        local
            .resume_pairing(
                CLOCK,
                &std::collections::BTreeMap::from([(B, Generation(3))]),
            )
            .unwrap()
            .unwrap();
        let mut owner = PersistentConnectionManager::<TlsTransport>::new(
            &mut local,
            A,
            1,
            4,
            4,
            ClaimCheckpoint::empty(A),
        )
        .unwrap();
        let endpoint: SocketAddr = std::env::var("RDC_TEST_PERSISTENT_ENDPOINT")
            .unwrap()
            .parse()
            .unwrap();
        let (mut ledger, selected, settings) =
            managed_selection(endpoint, 11401, Instant::now() + BUDGET);
        let _ = owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            // No destructors run. Only a completed pre-dispatch durable
            // publication can make the original visible after this exit.
            std::process::exit(73)
        });
        panic!("child did not enter connector");
    }
    let a = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    drop(local);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "persistent_owner_claim_survives_actual_process_exit",
            "--nocapture",
        ])
        .env(CHILD, &a.0)
        .env("RDC_TEST_PERSISTENT_ENDPOINT", endpoint.to_string())
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(73),
        "{:?}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut local = DurableCore::open(&a.0, A).unwrap();
    let claims = local.outbound_claims().unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].original_id, 11401);
    let checkpoint = local.outbound_checkpoint().unwrap();
    local
        .resume_pairing(
            CLOCK,
            &std::collections::BTreeMap::from([(B, Generation(3))]),
        )
        .unwrap()
        .unwrap();
    let mut owner =
        PersistentConnectionManager::<TlsTransport>::new(&mut local, A, 1, 4, 4, checkpoint)
            .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, 11401, Instant::now() + BUDGET);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "exited original must never replay"
        )),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}

#[test]
fn persistent_owner_reconnect_persists_fresh_claim_and_enforces_global_capacity() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::connection_manager::ManagerStatus;
    use rdc_connect_core::outbound_claims::{ClaimCheckpoint, ClaimKind};
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint1 = first.local_addr().unwrap();
    let endpoint2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 11501, deadline);
        let id1 = stream.session_id().unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut stream = managed_tls_server(second, &mut remote, 11502, deadline);
        let id2 = stream.session_id().unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        (id1, id2)
    });
    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        3,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint1, 11501, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let id1 = owner.session_id(B).unwrap();
    assert_eq!(owner.route_changed(B), ManagerStatus::RouteChanged);
    let (mut ledger, selected, settings) = managed_selection(endpoint2, 11501, deadline);
    assert!(matches!(
        owner.reconnect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "old original cannot reconnect"
        )),
        Err(PersistentError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) = managed_selection(endpoint2, 11502, deadline);
    owner
        .reconnect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [44;32], 2, managed_tls_resource_demand()).unwrap();
    let id2 = owner.session_id(B).unwrap();
    assert_ne!(id1, id2);
    assert_eq!(owner.read(B, 11503).unwrap(), Outcome::Value(0));
    assert!(matches!(
        owner.read(B, 11504),
        Err(PersistentError::HistoryFull)
    ));
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 3);
    owner.shutdown();
    drop(owner);
    assert_eq!(
        local
            .outbound_claims()
            .unwrap()
            .iter()
            .map(|claim| claim.kind)
            .collect::<Vec<_>>(),
        vec![ClaimKind::Connect, ClaimKind::Reconnect, ClaimKind::Read]
    );
    drop(local);
    let mut local = DurableCore::open(&a.0, A).unwrap();
    local
        .resume_pairing(
            CLOCK,
            &std::collections::BTreeMap::from([(B, Generation(3))]),
        )
        .unwrap()
        .unwrap();
    let mut owner =
        PersistentConnectionManager::<TlsTransport>::new(&mut local, A, 1, 3, 4, checkpoint)
            .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint2, 11505, deadline);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "full persisted history cannot dispatch"
        )),
        Err(PersistentError::HistoryFull)
    ));
    assert_eq!(owner.checkpoint().unwrap(), checkpoint);
    assert_eq!(worker.join().unwrap(), (id1, id2));
}

// The host-driven scheduled owner is exercised with disposable native TLS
// connections. Only the due, unconsumed event can enter the route factory.
#[test]
fn scheduled_owner_recovers_once_with_a_fresh_durable_original() {
    use rdc_connect_core::connection_manager::persistent::{
        scheduled::{ReconnectPoll, ScheduledConnectionManager, ScheduledError},
        PersistentConnectionManager,
    };
    use rdc_connect_core::connection_manager::{reconnect_policy::ScheduleError, ManagerStatus};
    use rdc_connect_core::outbound_claims::{ClaimCheckpoint, ClaimKind};
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ep1 = first.local_addr().unwrap();
    let ep2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 12001, deadline);
        let first_id = stream.session_id().unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut stream = managed_tls_server(second, &mut remote, 12002, deadline);
        let second_id = stream.session_id().unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        (first_id, second_id)
    });
    let owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        8,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let mut scheduled =
        ScheduledConnectionManager::new(owner, Duration::from_millis(20), Duration::from_millis(5))
            .unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 12001, deadline);
    scheduled
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let first_id = scheduled.session_id(B).unwrap();
    assert_eq!(scheduled.route_changed(B), ManagerStatus::RouteChanged);
    let window = Instant::now() + Duration::from_secs(4);
    let due = scheduled.arm(B, window).unwrap();
    assert!(matches!(
        scheduled.arm(B, window),
        Err(ScheduledError::Policy(
            ScheduleError::StaleEvent | ScheduleError::Occupied
        ))
    ));
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    let calls = Cell::new(0);
    let result = scheduled
        .poll_reconnect(
            B,
            &mut ledger,
            |ledger, limit| {
                calls.set(calls.get() + 1);
                let (new_ledger, selected, settings) = managed_selection(ep2, 12002, limit);
                *ledger = new_ledger;
                Ok((selected, settings))
            },
            manager_connector,
        )
        .unwrap();
    assert_eq!(result, ReconnectPoll::Connected);
    assert_eq!(calls.get(), 1);
    let second_id = scheduled.session_id(B).unwrap();
    assert_ne!(first_id, second_id);
    assert_eq!(scheduled.checkpoint().unwrap().count, 2);
    assert_eq!(
        scheduled
            .poll_reconnect::<Inert, _, _>(
                B,
                &mut ledger,
                |_, _| panic!("consumed event"),
                manager_connector
            )
            .unwrap(),
        ReconnectPoll::Idle
    );
    assert!(matches!(
        scheduled.arm(B, window),
        Err(ScheduledError::Policy(ScheduleError::Ineligible))
    ));
    scheduled.shutdown();
    drop(scheduled);
    let claims = local.outbound_claims().unwrap();
    assert_eq!(
        claims
            .iter()
            .map(|c| (c.original_id, c.kind))
            .collect::<Vec<_>>(),
        vec![(12001, ClaimKind::Connect), (12002, ClaimKind::Reconnect)]
    );
    assert_eq!(worker.join().unwrap(), (first_id, second_id));
}

#[test]
fn scheduled_owner_cancelled_event_cannot_be_rearmed() {
    use rdc_connect_core::connection_manager::persistent::{
        scheduled::{ReconnectPoll, ScheduledConnectionManager, ScheduledError},
        PersistentConnectionManager,
    };
    use rdc_connect_core::connection_manager::{reconnect_policy::ScheduleError, ManagerStatus};
    use rdc_connect_core::managed_connection::Retirement;
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 12101, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        8,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let mut scheduled =
        ScheduledConnectionManager::new(owner, Duration::from_millis(20), Duration::ZERO).unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 12101, deadline);
    scheduled
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    assert_eq!(scheduled.route_changed(B), ManagerStatus::RouteChanged);
    let window = Instant::now() + Duration::from_secs(4);
    let due = scheduled.arm(B, window).unwrap();
    assert!(scheduled.cancel(B));
    assert!(!scheduled.cancel(B));
    assert!(matches!(
        scheduled.arm(B, window),
        Err(ScheduledError::Policy(ScheduleError::StaleEvent))
    ));
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    assert_eq!(
        scheduled
            .poll_reconnect::<Inert, _, _>(
                B,
                &mut ledger,
                |_, _| panic!("cancelled event"),
                manager_connector
            )
            .unwrap(),
        ReconnectPoll::Idle
    );
    assert_eq!(
        scheduled.close(B),
        ManagerStatus::Retired(Retirement::Closed)
    );
    assert!(matches!(
        scheduled.arm(B, window),
        Err(ScheduledError::Policy(ScheduleError::Ineligible))
    ));
    assert_eq!(scheduled.checkpoint().unwrap().count, 1);
    worker.join().unwrap();
}

#[test]
fn scheduled_owner_rejects_preselected_route_without_dispatch() {
    use rdc_connect_core::connection_manager::persistent::{
        scheduled::{ReconnectPoll, ScheduledConnectionManager, ScheduledError},
        PersistentConnectionManager,
    };
    use rdc_connect_core::connection_manager::reconnect_policy::ScheduleError;
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = first.local_addr().unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    second.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 12201, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        8,
        4,
        ClaimCheckpoint::empty(A),
    )
    .unwrap();
    let mut scheduled =
        ScheduledConnectionManager::new(owner, Duration::from_millis(20), Duration::ZERO).unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 12201, deadline);
    scheduled
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    scheduled.route_changed(B);
    let window = Instant::now() + Duration::from_secs(4);
    let (stale_ledger, stale, stale_settings) =
        managed_selection(second.local_addr().unwrap(), 12202, window);
    let due = scheduled.arm(B, window).unwrap();
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    let result = scheduled.poll_reconnect(
        B,
        &mut ledger,
        |ledger, _| {
            *ledger = stale_ledger;
            Ok((stale, stale_settings))
        },
        |_, _, _, _| panic!("preselected route cannot dispatch"),
    );
    assert!(matches!(result, Err(ScheduledError::InvalidSelection)));
    assert!(matches!(
        scheduled.arm(B, window),
        Err(ScheduledError::Policy(ScheduleError::StaleEvent))
    ));
    assert_eq!(
        scheduled
            .poll_reconnect::<Inert, _, _>(
                B,
                &mut ledger,
                |_, _| panic!("failed event"),
                manager_connector
            )
            .unwrap(),
        ReconnectPoll::Idle
    );
    assert_eq!(scheduled.checkpoint().unwrap().count, 1);
    assert!(matches!(second.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    worker.join().unwrap();
}

#[path = "support/native_phase_diagnostics.rs"]
mod native_phase_diagnostics;

// Native regression: a canonical paired store can exhaust bytes before either
// configured count limit. Fixture seeding uses the public Core request path and
// independently encodes test-only consumed originals; no production store.
#[test]
fn persistent_owner_byte_capacity_refuses_without_poisoning() {
    use rdc_connect_core::connection_manager::persistent::{
        PersistentConnectionManager, PersistentError,
    };
    use rdc_connect_core::outbound_claims::ClaimCheckpoint;
    use rdc_connect_core::{snapshot, Action, Request, Start};
    use std::collections::BTreeMap;

    const LIMIT: usize = 512 * 1024;
    const COUNT_LIMIT: usize = 4096;
    const RECORD: usize = 89;
    let dir = Temp::new();
    let mut local = DurableCore::create(&dir.0, A, COUNT_LIMIT).unwrap();
    add_manager_pair(&mut local, B, Generation(3));
    let floors = BTreeMap::from([(B, Generation(3))]);
    let authority = local
        .check_paired_peer(B, Generation(3), pin(B), PROTOCOL)
        .unwrap()
        .unwrap()
        .digest();
    let mut core = snapshot::decode(&dir.snapshot(), A).unwrap();
    drop(local);
    core.resume_pairing(CLOCK, &floors).unwrap();
    let session = core
        .open_paired(B, Generation(3), pin(B), PROTOCOL)
        .unwrap();
    let mut final_id = [0; 16];
    for n in 1..=COUNT_LIMIT as u128 {
        final_id = n.to_be_bytes();
        let request = Request {
            id: final_id,
            digest: Sha256::digest(final_id).into(),
            action: Action::Write(n as u64),
        };
        let Start::Dispatch(dispatch) = core.begin(session, request) else {
            panic!("valid journal reservation");
        };
        assert_eq!(core.complete(dispatch), Outcome::Value(n as u64));
    }
    let base = snapshot::encode(&core).unwrap();
    assert!(base.starts_with(b"RDCCSNP2"));
    let max_claims = (LIMIT - 16 - 32 - base.len()) / RECORD;
    assert!(max_claims > 1 && max_claims + 1 < COUNT_LIMIT);
    let seed_count = max_claims - 1;

    let mut bytes = b"RDCCSNP3".to_vec();
    bytes.extend_from_slice(&(base.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(seed_count as u32).to_le_bytes());
    bytes.extend_from_slice(&base);
    let mut checkpoint_hash = Sha256::new();
    checkpoint_hash.update(b"RDC-OUTBOUND-CLAIMS-PREFIX-v1\0");
    checkpoint_hash.update(A);
    checkpoint_hash.update((seed_count as u32).to_be_bytes());
    for n in 0..seed_count as u128 {
        let mut record = [0u8; RECORD];
        record[..16].copy_from_slice(&(100_000 + n).to_be_bytes());
        record[16..48].copy_from_slice(&B);
        record[48..56].copy_from_slice(&3u64.to_be_bytes());
        record[56..88].copy_from_slice(&authority.0);
        record[88] = 3;
        bytes.extend_from_slice(&record);
        checkpoint_hash.update(record);
    }
    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);
    let minimum = ClaimCheckpoint {
        count: seed_count as u32,
        digest: checkpoint_hash.finalize().into(),
    };
    assert!(bytes.len() + RECORD <= LIMIT && bytes.len() + 2 * RECORD > LIMIT);
    assert_eq!(
        snapshot::encode(&snapshot::decode(&bytes, A).unwrap()).unwrap(),
        bytes
    );
    fs::write(dir.0.join("state"), &bytes).unwrap();

    let mut local = DurableCore::open(&dir.0, A).unwrap();
    local.resume_pairing(CLOCK, &floors).unwrap().unwrap();
    assert!(local.verify_outbound_checkpoint(minimum).unwrap());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let calls = Cell::new(0);
    let last = 900_001;
    let denied = 900_002;
    let mut owner =
        PersistentConnectionManager::<TlsTransport>::new(&mut local, A, 1, COUNT_LIMIT, 4, minimum)
            .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, last, Instant::now() + BUDGET);
    // Deliberate fixture failure after the final admissible claim is published.
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            calls.set(calls.get() + 1);
            Err(ConnectorError::Io(io::ErrorKind::ConnectionRefused))
        }),
        Err(PersistentError::Manager(_))
    ));
    assert_eq!(calls.get(), 1);
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count as usize, max_claims);
    drop(owner);
    let full = dir.snapshot();
    assert_eq!(full.len(), bytes.len() + RECORD);
    assert!(full.len() <= LIMIT && full.len() + RECORD > LIMIT);

    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut local,
        A,
        1,
        COUNT_LIMIT,
        4,
        checkpoint,
    )
    .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, last, Instant::now() + BUDGET);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            panic!("duplicate original must not dispatch")
        }),
        Err(PersistentError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, denied, Instant::now() + BUDGET);
    let refusal = owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
        panic!("byte capacity refusal must not dispatch")
    });
    assert!(
        matches!(refusal, Err(PersistentError::HistoryFull)),
        "byte capacity must return HistoryFull: {refusal:?}"
    );
    assert_eq!(owner.checkpoint().unwrap(), checkpoint);
    drop(owner);
    assert_eq!(dir.snapshot(), full);
    assert_eq!(local.value().unwrap(), COUNT_LIMIT as u64);
    assert!(local.verify_outbound_checkpoint(minimum).unwrap());
    assert_eq!(local.outbound_claims().unwrap().len(), max_claims);
    let fresh = local
        .open_paired(B, Generation(3), pin(B), PROTOCOL)
        .unwrap()
        .unwrap();
    assert_eq!(
        local.recover(fresh, final_id).unwrap(),
        Outcome::Value(COUNT_LIMIT as u64)
    );
    drop(local);

    let mut reopened = DurableCore::open(&dir.0, A).unwrap();
    reopened.resume_pairing(CLOCK, &floors).unwrap().unwrap();
    assert!(reopened.verify_outbound_checkpoint(checkpoint).unwrap());
    let fresh = reopened
        .open_paired(B, Generation(3), pin(B), PROTOCOL)
        .unwrap()
        .unwrap();
    assert_eq!(
        reopened.recover(fresh, final_id).unwrap(),
        Outcome::Value(COUNT_LIMIT as u64)
    );
    let mut owner = PersistentConnectionManager::<TlsTransport>::new(
        &mut reopened,
        A,
        1,
        COUNT_LIMIT,
        4,
        checkpoint,
    )
    .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, denied, Instant::now() + BUDGET);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            panic!("reopened full store must not dispatch")
        }),
        Err(PersistentError::HistoryFull)
    ));
    assert_eq!(owner.checkpoint().unwrap(), checkpoint);
    drop(owner);
    assert_eq!(dir.snapshot(), full);
    assert_eq!(reopened.value().unwrap(), COUNT_LIMIT as u64);
    assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    println!(
        "CAPACITY_BOUNDARY_GREEN base={} seed={} final={} bytes={} remaining={} denied={}",
        base.len(),
        seed_count,
        max_claims,
        full.len(),
        LIMIT - full.len(),
        denied
    );
}

#[path = "support/predispatch_anchor.rs"]
mod predispatch_anchor;

#[path = "support/file_claim_anchor.rs"]
mod file_claim_anchor;

#[path = "support/inbound_snapshot_capacity.rs"]
mod inbound_snapshot_capacity;

#[path = "support/group_read_execution.rs"]
mod group_read_execution;

#[path = "support/queued_read_owner.rs"]
mod queued_read_owner;

#[test]
fn managed_shared_read_unlocks_transport_and_rechecks_revoked_authority() {
    use rdc_connect_core::managed_connection::{ManagedConnection, ManagedError, Retirement};
    use std::sync::{Arc, Mutex};

    struct Probe {
        inner: TlsTransport,
        store: Arc<Mutex<DurableCore>>,
        armed: std::rc::Rc<Cell<bool>>,
        revoke: std::rc::Rc<Cell<bool>>,
    }
    impl Read for Probe {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if self.armed.get() {
                assert!(
                    self.store.try_lock().is_ok(),
                    "store held during outbound read"
                );
            }
            self.inner.read(bytes)
        }
    }
    impl Write for Probe {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.armed.get() {
                let mut store = self
                    .store
                    .try_lock()
                    .expect("store held during outbound write");
                if self.revoke.replace(false) {
                    store
                        .pairing_handle(
                            B,
                            PairingAction::Revoke {
                                generation: Generation(3),
                            },
                        )
                        .unwrap()
                        .unwrap();
                }
            }
            self.inner.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            if self.armed.get() {
                assert!(
                    self.store.try_lock().is_ok(),
                    "store held during outbound flush"
                );
            }
            self.inner.flush()
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            if self.armed.get() && !std::thread::panicking() {
                assert!(
                    self.store.try_lock().is_ok(),
                    "store held during transport disposal"
                );
            }
        }
    }
    impl rdc_connect_core::session_stream::DeadlineIo for Probe {
        fn check_deadline(&mut self) -> io::Result<()> {
            if self.armed.get() {
                assert!(
                    self.store.try_lock().is_ok(),
                    "store held during deadline check"
                );
            }
            rdc_connect_core::session_stream::DeadlineIo::check_deadline(&mut self.inner)
        }
    }
    let a = Temp::new();
    let b = Temp::new();
    let local = Arc::new(Mutex::new(paired_store(
        &a,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    )));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 98001;
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        for _ in 0..3 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let armed = std::rc::Rc::new(Cell::new(false));
    let revoke = std::rc::Rc::new(Cell::new(false));
    let (mut ledger, selected, settings) = managed_selection(endpoint, original, deadline);
    let mut managed = ManagedConnection::connect(
        &mut ledger,
        selected,
        settings,
        &local.lock().unwrap(),
        4,
        |permit, token, _, effective_deadline| {
            let raw = connect_authenticated(
                dial(permit, effective_deadline)?,
                identity("client"),
                roots("ca"),
                binding(A, B),
                server_name("localhost"),
            )
            .map_err(|e| connector_error(&e))?;
            let (transport, channel, local_pin, remote_pin) = raw.into_parts();
            Ok(AuthenticatedStream::from_trusted_adapter(
                Probe {
                    inner: transport,
                    store: Arc::clone(&local),
                    armed: armed.clone(),
                    revoke: revoke.clone(),
                },
                token,
                permit,
                channel,
                local_pin,
                remote_pin,
            ))
        },
    )
    .unwrap();
    managed.bind_read_admission(managed_tls_resource_host(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    armed.set(true);
    assert_eq!(
        managed.read_shared(&local, 98002).unwrap(),
        Outcome::Value(0)
    );
    revoke.set(true);
    assert!(matches!(
        managed.read_shared(&local, 98003),
        Err(ManagedError::PostRead {
            observed: Outcome::Value(0),
            retirement: Retirement::AuthorityChanged
        })
    ));
    assert!(matches!(
        managed.read_shared(&local, 98004),
        Err(ManagedError::Retired(Retirement::AuthorityChanged))
    ));
    server.join().unwrap();
}

#[test]
fn managed_shared_read_contention_retires_without_network_dispatch() {
    use rdc_connect_core::managed_connection::{ManagedError, Retirement};
    let a = Temp::new();
    let b = Temp::new();
    let local = std::sync::Mutex::new(paired_store(
        &a,
        A,
        B,
        PairingCapability::WriteFixture,
        Generation(3),
    ));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let original = 98101;
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, original, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut managed = managed_tls_client(&local.lock().unwrap(), endpoint, original, deadline, 4);
    let guard = local.lock().unwrap();
    assert!(matches!(
        managed.read_shared(&local, 98102),
        Err(ManagedError::Retired(Retirement::StoreUnavailable))
    ));
    drop(guard);
    assert!(matches!(
        managed.read_shared(&local, 98102),
        Err(ManagedError::Retired(Retirement::StoreUnavailable))
    ));
    server.join().unwrap();
}

#[test]
fn managed_shared_duplex_overlaps_reads_with_one_store_per_peer() {
    use rdc_connect_core::managed_connection::{ManagedConnection, ManagedError};
    use rdc_connect_transport_tls::NativeTlsConnector;
    use std::sync::Mutex;

    let da = Temp::new();
    let db = Temp::new();
    let a = Mutex::new(paired_store(
        &da,
        A,
        B,
        PairingCapability::ReadFixture,
        Generation(3),
    ));
    let b = Mutex::new(paired_store(
        &db,
        B,
        A,
        PairingCapability::ReadFixture,
        Generation(7),
    ));
    let deadline = Instant::now() + BUDGET;
    let a_host = managed_tls_resource_host();
    let b_host = managed_tls_resource_host();
    let open = |local,
                remote,
                generation,
                incoming_generation,
                original,
                client,
                server,
                source: &Mutex<DurableCore>,
                target: &Mutex<DurableCore>| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = listener.local_addr().unwrap();
        let approved = authority_binding(&target.lock().unwrap(), local);
        let (source_host,target_host,route) = if local == A { (a_host.clone(), b_host.clone(), [43;32]) } else { (b_host.clone(), a_host.clone(), [44;32]) };
        thread::scope(|scope| {
            let inbound = scope.spawn(move || {
                let socket = accept_before(listener, deadline).unwrap();
                let pending = socket.try_clone().unwrap();
                let raw = accept_authenticated(
                    DeadlineStream::from_tcp(socket, deadline),
                    identity(server),
                    roots("ca"),
                    approved,
                )
                .unwrap();
                let (transport, channel, _, _) = raw.into_parts();
                let mut stream = SessionStream::establish(
                    transport,
                    Role::Responder,
                    channel,
                    &offer(remote, original),
                )
                .unwrap();
                stream.bind_inbound_admission(target_host, remote, route, 1, managed_tls_resource_demand(), deadline).unwrap();
                stream
                    .serve_one_paired_shared(target, incoming_generation, pin(local))
                    .unwrap();
                (stream, pending)
            });
            let (mut ledger, selected, settings) =
                directional_selection(endpoint, original, deadline, local, remote, generation);
            let mut outbound = ManagedConnection::connect(
                &mut ledger,
                selected,
                settings,
                &source.lock().unwrap(),
                4,
                |permit, token, spec, limit| {
                    NativeTlsConnector::new(identity(client), roots("ca"), server_name("localhost"))
                        .connect(permit, token, spec, limit)
                },
            )
            .unwrap();
            outbound.bind_read_admission(source_host, remote, route, 1, managed_tls_resource_demand()).unwrap();
            (outbound, inbound.join().unwrap())
        })
    };
    let (mut ab, (mut at_b, b_socket)) = open(
        A,
        B,
        Generation(3),
        Generation(7),
        98201,
        "client",
        "server",
        &a,
        &b,
    );
    let (mut ba, (mut at_a, a_socket)) = open(
        B,
        A,
        Generation(7),
        Generation(3),
        98202,
        "server",
        "client",
        &b,
        &a,
    );
    assert_ne!(at_a.session_id().unwrap(), at_b.session_id().unwrap());
    thread::scope(|scope| {
        let first = scope.spawn(|| ab.read_shared(&a, 98203));
        let second = scope.spawn(|| ba.read_shared(&b, 98204));
        // Both Ready exchanges finished. Wait for fresh encrypted traffic on
        // both sockets before allowing either responder to consume a request.
        for socket in [&a_socket, &b_socket] {
            socket
                .set_read_timeout(Some(
                    deadline.checked_duration_since(Instant::now()).unwrap(),
                ))
                .unwrap();
            loop {
                assert!(Instant::now() < deadline, "both directions must dispatch");
                match socket.peek(&mut [0; 1]) {
                    Ok(1) => break,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::yield_now(),
                    other => panic!("expected pending TLS request, got {other:?}"),
                }
            }
        }
        // B must serve A while B's own outbound call still awaits A.
        at_b.serve_one_paired_shared(&b, Generation(7), pin(A))
            .unwrap();
        assert_eq!(first.join().unwrap().unwrap(), Outcome::Value(0));
        at_a.serve_one_paired_shared(&a, Generation(3), pin(B))
            .unwrap();
        assert_eq!(second.join().unwrap().unwrap(), Outcome::Value(0));
    });
    assert_eq!(a_host.snapshot().unwrap().active, 0);
    assert_eq!(b_host.snapshot().unwrap().active, 0);
    assert!(matches!(
        ab.read_shared(&a, 98203),
        Err(ManagedError::DuplicateOriginal)
    ));
    assert!(matches!(
        ba.read_shared(&b, 98204),
        Err(ManagedError::DuplicateOriginal)
    ));
}

#[test]
fn shared_persistent_owner_anchors_connect_and_read_before_dispatch() {
    use rdc_connect_core::connection_manager::persistent::{
        ClaimAnchor, PersistentError, SharedPersistentConnectionManager,
    };
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    let a = Temp::new();
    let b = Temp::new();
    let external = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let mut anchor = FileClaimAnchor::provision_empty(&local, &external.0).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 98301, deadline);
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
        local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 98301, deadline);
    owner
        .connect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    assert_eq!(owner.checkpoint().unwrap().count, 1);
    {
        let (_, mut outbound) = owner.split();
        assert_eq!(outbound.read(B, 98302).unwrap(), Outcome::Value(0));
        assert!(matches!(
            outbound.read(B, 98302),
            Err(PersistentError::DuplicateOriginal)
        ));
    }
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 2);
    owner.shutdown();
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    worker.join().unwrap();
    let reopened = DurableCore::open(&a.0, A).unwrap();
    assert_eq!(reopened.outbound_checkpoint().unwrap(), checkpoint);
}

#[test]
fn shared_persistent_owner_overlaps_anchored_outbound_and_inbound() {
    use rdc_connect_core::connection_manager::persistent::{
        ClaimAnchor, PersistentError, SharedPersistentConnectionManager,
    };
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    use rdc_connect_core::managed_connection::ManagedConnection;
    use rdc_connect_transport_tls::NativeTlsConnector;
    use std::sync::Mutex;

    let da = Temp::new();
    let db = Temp::new();
    let external = Temp::new();
    let local = paired_store(&da, A, B, PairingCapability::ReadFixture, Generation(3));
    let mut remote = paired_store(&db, B, A, PairingCapability::ReadFixture, Generation(7));
    let a_approved = authority_binding(&local, B);
    let b_approved = authority_binding(&remote, A);
    let mut anchor = FileClaimAnchor::provision_empty(&local, &external.0).unwrap();
    let mut owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
        local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let deadline = Instant::now() + BUDGET;

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let a_host = managed_tls_resource_host();
    let b_host = managed_tls_resource_host();
    let b_inbound_host = b_host.clone();
    let b_server = thread::spawn(move || {
        let socket = accept_before(listener, deadline).unwrap();
        let pending = socket.try_clone().unwrap();
        let raw = accept_authenticated(
            DeadlineStream::from_tcp(socket, deadline),
            identity("server"),
            roots("ca"),
            b_approved,
        )
        .unwrap();
        let (transport, channel, _, _) = raw.into_parts();
        let mut stream =
            SessionStream::establish(transport, Role::Responder, channel, &offer(B, 98401))
                .unwrap();
        stream.bind_inbound_admission(b_inbound_host, [22;32], [43;32], 1, managed_tls_resource_demand(), deadline).unwrap();
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        (stream, pending, remote)
    });
    let (mut ledger, selected, settings) = managed_selection(endpoint, 98401, deadline);
    owner
        .connect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    owner.bind_read_admission(B, a_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let (mut at_b, b_socket, remote) = b_server.join().unwrap();
    let remote = Mutex::new(remote);

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let (mut ba, (mut at_a, a_socket)) = thread::scope(|scope| {
        let (inbound, _) = owner.split();
        let a_inbound_host = a_host.clone();
        let server = scope.spawn(move || {
            let socket = accept_before(listener, deadline).unwrap();
            let pending = socket.try_clone().unwrap();
            let raw = accept_authenticated(
                DeadlineStream::from_tcp(socket, deadline),
                identity("client"),
                roots("ca"),
                a_approved,
            )
            .unwrap();
            let (transport, channel, _, _) = raw.into_parts();
            let mut stream =
                SessionStream::establish(transport, Role::Responder, channel, &offer(A, 98402))
                    .unwrap();
            stream.bind_inbound_admission(a_inbound_host, [11;32], [44;32], 1, managed_tls_resource_demand(), deadline).unwrap();
            inbound
                .serve_one(&mut stream, Generation(3), pin(B))
                .unwrap();
            (stream, pending)
        });
        let (mut ledger, selected, settings) =
            directional_selection(endpoint, 98402, deadline, B, A, Generation(7));
        let mut ba = ManagedConnection::connect(
            &mut ledger,
            selected,
            settings,
            &remote.lock().unwrap(),
            4,
            |permit, token, spec, limit| {
                NativeTlsConnector::new(identity("server"), roots("ca"), server_name("localhost"))
                    .connect(permit, token, spec, limit)
            },
        )
        .unwrap();
        ba.bind_read_admission(b_host.clone(), [11;32], [44;32], 1, managed_tls_resource_demand()).unwrap();
        (ba, server.join().unwrap())
    });

    thread::scope(|scope| {
        let (inbound, mut outbound) = owner.split();
        let (finished, completed) = mpsc::sync_channel(1);
        let other = scope.spawn(|| ba.read_shared(&remote, 98404));
        let remote = &remote;
        let responder = scope.spawn(move || {
            for socket in [&a_socket, &b_socket] {
                socket
                    .set_read_timeout(Some(
                        deadline.checked_duration_since(Instant::now()).unwrap(),
                    ))
                    .unwrap();
                loop {
                    assert!(Instant::now() < deadline);
                    match socket.peek(&mut [0; 1]) {
                        Ok(1) => break,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::yield_now(),
                        other => panic!("expected pending TLS request, got {other:?}"),
                    }
                }
            }
            at_b.serve_one_paired_shared(remote, Generation(7), pin(A))
                .unwrap();
            completed
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            inbound.serve_one(&mut at_a, Generation(3), pin(B)).unwrap();
        });
        let result = outbound.read(B, 98403);
        finished.send(()).unwrap();
        assert_eq!(result.unwrap(), Outcome::Value(0));
        assert_eq!(other.join().unwrap().unwrap(), Outcome::Value(0));
        responder.join().unwrap();
        assert!(matches!(
            outbound.read(B, 98403),
            Err(PersistentError::DuplicateOriginal)
        ));
    });
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 2);
    owner.shutdown();
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    let reopened = DurableCore::open(&da.0, A).unwrap();
    assert_eq!(reopened.outbound_checkpoint().unwrap(), checkpoint);
}

#[test]
fn shared_persistent_owner_reconnect_requires_fresh_anchored_original() {
    use rdc_connect_core::connection_manager::persistent::{
        ClaimAnchor, PersistentError, SharedPersistentConnectionManager,
    };
    use rdc_connect_core::connection_manager::ManagerStatus;
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::ReadFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ep1 = first.local_addr().unwrap();
    let ep2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 98501, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut stream = managed_tls_server(second, &mut remote, 98502, deadline);
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
        local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 98501, deadline);
    owner
        .connect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    assert_eq!(owner.route_changed(B), ManagerStatus::RouteChanged);
    let (mut ledger, selected, settings) = managed_selection(ep2, 98501, deadline);
    assert!(matches!(
        owner.reconnect_setup(&mut ledger, selected, settings, |_, _, _, _| {
            panic!("replay must not dispatch")
        }),
        Err(PersistentError::DuplicateOriginal)
    ));
    let (mut ledger, selected, settings) = managed_selection(ep2, 98502, deadline);
    owner
        .reconnect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [44;32], 2, managed_tls_resource_demand()).unwrap();
    {
        let (_, mut outbound) = owner.split();
        assert_eq!(outbound.read(B, 98503).unwrap(), Outcome::Value(0));
    }
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 3);
    owner.shutdown();
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    server.join().unwrap();
}

#[test]
fn shared_persistent_owner_group_reserves_only_active_reads() {
    use rdc_connect_core::connection_manager::persistent::{
        ClaimAnchor, GroupRead, GroupReadOutcome, SharedPersistentConnectionManager,
    };
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    use std::sync::atomic::AtomicBool;
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::ReadFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 98601, deadline);
        for _ in 0..3 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
        local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 98601, deadline);
    owner
        .connect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let active = AtomicBool::new(false);
    let cancelled = AtomicBool::new(true);
    {
        let (_, mut out) = owner.split();
        let (session, digest) = out.binding(B).unwrap();
        let report = out
            .read_group(
                B,
                session,
                digest,
                &[
                    GroupRead {
                        original: 98602,
                        deadline,
                        cancelled: &active,
                    },
                    GroupRead {
                        original: 98603,
                        deadline,
                        cancelled: &cancelled,
                    },
                    GroupRead {
                        original: 98604,
                        deadline: Instant::now(),
                        cancelled: &active,
                    },
                    GroupRead {
                        original: 98605,
                        deadline,
                        cancelled: &active,
                    },
                ],
            )
            .unwrap();
        assert!(report.reservation_error.is_none());
        assert!(matches!(
            report.results[0].outcome,
            GroupReadOutcome::Completed(Outcome::Value(0))
        ));
        assert!(matches!(
            report.results[1].outcome,
            GroupReadOutcome::CancelledBeforeReservation
        ));
        assert!(matches!(
            report.results[2].outcome,
            GroupReadOutcome::ExpiredBeforeReservation
        ));
        assert!(matches!(
            report.results[3].outcome,
            GroupReadOutcome::Completed(Outcome::Value(0))
        ));
    }
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 3);
    owner.shutdown();
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    server.join().unwrap();
}

#[test]
fn shared_queued_owner_preserves_history_across_scopes_and_invalidates_route() {
    use rdc_connect_core::connection_manager::persistent::{
        scheduled::{QueuedReadBatch, ReadQueueConfig},
        ClaimAnchor, GroupReadOutcome, SharedPersistentConnectionManager,
        SharedQueuedConnectionManager,
    };
    use rdc_connect_core::connection_manager::read_admission::DiscardReason;
    use rdc_connect_core::connection_manager::ManagerStatus;
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::ReadFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let server = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 98701, deadline);
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
        local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let mut owner = SharedQueuedConnectionManager::new(
        owner,
        ReadQueueConfig {
            pending: 4,
            per_target: 4,
            history: 8,
            group: 2,
        },
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 98701, deadline);
    owner
        .connect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    {
        let (_, mut out) = owner.split();
        out.enqueue(B, 98702, deadline).unwrap().cancel();
        out.enqueue(B, 98703, deadline).unwrap();
        assert_eq!(out.pending_count(), 2);
    }
    {
        let (_, mut out) = owner.split();
        let report = out.poll_reads();
        assert!(report.queue_error.is_none());
        assert_eq!(report.discarded.len(), 1);
        assert_eq!(report.discarded[0].original, 98702);
        assert_eq!(report.discarded[0].reason, DiscardReason::Cancelled);
        let Some(QueuedReadBatch::Executed(batch)) = report.batch else {
            panic!("missing executed read")
        };
        assert_eq!(batch.results.len(), 1);
        assert_eq!(batch.results[0].original, 98703);
        assert!(matches!(
            batch.results[0].outcome,
            GroupReadOutcome::Completed(Outcome::Value(0))
        ));
        assert!(out.enqueue(B, 98702, deadline).is_err());
        assert!(out.enqueue(B, 98703, deadline).is_err());
        out.enqueue(B, 98704, deadline).unwrap();
    }
    let change = owner.route_changed(B).unwrap();
    assert_eq!(change.status, ManagerStatus::RouteChanged);
    assert_eq!(change.discarded.len(), 1);
    assert_eq!(change.discarded[0].original, 98704);
    assert_eq!(change.discarded[0].reason, DiscardReason::ContextChanged);
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 2);
    let (mut ledger, selected, settings) = managed_selection(endpoint, 98704, deadline);
    assert!(owner
        .reconnect_setup(&mut ledger, selected, settings, |_, _, _, _| {
            panic!("cancelled original must not reconnect")
        })
        .is_err());
    assert!(owner.shutdown().is_empty());
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    server.join().unwrap();
}

#[test]
fn shared_queued_owner_automatically_recovers_one_fresh_route() {
    use rdc_connect_core::connection_manager::persistent::{
        scheduled::{ReadQueueConfig, ReconnectPoll},
        ClaimAnchor, SharedPersistentConnectionManager, SharedQueuedConnectionManager,
    };
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let local = paired_store(&a, A, B, PairingCapability::ReadFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ep1 = first.local_addr().unwrap();
    let ep2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 98801, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut stream = managed_tls_server(second, &mut remote, 98803, deadline);
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
        local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let mut owner = SharedQueuedConnectionManager::new_with_reconnect(
        owner,
        ReadQueueConfig {
            pending: 4,
            per_target: 4,
            history: 8,
            group: 2,
        },
        Duration::from_millis(10),
        Duration::ZERO,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 98801, deadline);
    owner
        .connect_setup(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    {
        let (_, mut out) = owner.split();
        out.enqueue(B, 98802, deadline).unwrap();
    }
    assert_eq!(owner.route_changed(B).unwrap().discarded.len(), 1);
    let due = owner
        .arm(B, Instant::now() + Duration::from_secs(4))
        .unwrap();
    assert!(owner
        .arm(B, Instant::now() + Duration::from_secs(4))
        .is_err());
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    let (poll, discarded) = owner
        .poll_reconnect(
            B,
            &mut ledger,
            |ledger, limit| {
                let (fresh, selected, settings) = managed_selection(ep2, 98803, limit);
                *ledger = fresh;
                Ok((selected, settings))
            },
            manager_connector,
        )
        .unwrap();
    assert_eq!(poll, ReconnectPoll::Connected);
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [44;32], 2, managed_tls_resource_demand()).unwrap();
    assert!(discarded.is_empty());
    let mut unexpected_selection = false;
    let (poll, _) = owner
        .poll_reconnect(
            B,
            &mut ledger,
            |ledger, limit| {
                unexpected_selection = true;
                let (fresh, selected, settings) = managed_selection(ep2, 98805, limit);
                *ledger = fresh;
                Ok((selected, settings))
            },
            manager_connector,
        )
        .unwrap();
    assert_eq!(poll, ReconnectPoll::Idle);
    assert!(!unexpected_selection);
    {
        let (_, mut out) = owner.split();
        assert!(out.enqueue(B, 98802, deadline).is_err());
        out.enqueue(B, 98804, deadline).unwrap();
        assert!(out.poll_reads().batch.is_some());
    }
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 3);
    owner.shutdown();
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    worker.join().unwrap();
}

#[test]
fn shared_queued_reconnect_negative_boundaries_never_dispatch_or_replay() {
    use rdc_connect_core::connection_manager::persistent::{
        scheduled::{ReadQueueConfig, ReconnectPoll},
        ClaimAnchor, SharedPersistentConnectionManager, SharedQueuedConnectionManager,
    };
    use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
    for case in 0..4 {
        let a = Temp::new();
        let b = Temp::new();
        let ext = Temp::new();
        let local = paired_store(&a, A, B, PairingCapability::ReadFixture, Generation(3));
        let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
        let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
        let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        second.set_nonblocking(true).unwrap();
        let ep1 = first.local_addr().unwrap();
        let ep2 = second.local_addr().unwrap();
        let original = 99001u128 + case * 10;
        let deadline = Instant::now() + BUDGET;
        let worker = thread::spawn(move || {
            let mut stream = managed_tls_server(first, &mut remote, original, deadline);
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
            assert!(stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .is_err());
            assert_eq!(remote.value().unwrap(), 0);
        });
        let owner = SharedPersistentConnectionManager::<TlsTransport>::new_file_anchored(
            local,
            A,
            1,
            8,
            4,
            &mut anchor,
        )
        .unwrap();
        let mut owner = SharedQueuedConnectionManager::new_with_reconnect(
            owner,
            ReadQueueConfig {
                pending: 4,
                per_target: 4,
                history: 8,
                group: 2,
            },
            Duration::from_millis(10),
            Duration::ZERO,
        )
        .unwrap();
        let (mut ledger, selected, settings) = managed_selection(ep1, original, deadline);
        owner
            .connect_setup(&mut ledger, selected, settings, manager_connector)
            .unwrap();
        let checkpoint = owner.checkpoint().unwrap();
        assert_eq!(checkpoint.count, 1);
        assert!(owner
            .arm(B, Instant::now() + Duration::from_secs(2))
            .is_err());
        owner.split().1.enqueue(B, original + 1, deadline).unwrap();
        let discarded = owner.route_changed(B).unwrap().discarded;
        assert_eq!(discarded.len(), 1);
        assert_eq!(discarded[0].original, original + 1);
        let limit = Instant::now()
            + if case == 1 {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(2)
            };
        let (stale_ledger, stale_selected, stale_settings) =
            managed_selection(ep2, original + 2, limit);
        let due = owner.arm(B, limit).unwrap();
        if case == 0 {
            assert!(owner.cancel_reconnect(B));
            assert!(!owner.cancel_reconnect(B));
        }
        let wait_until = if case == 1 { limit } else { due };
        thread::sleep(
            wait_until.saturating_duration_since(Instant::now()) + Duration::from_millis(2),
        );
        let prepared = Cell::new(0);
        let connected = Cell::new(0);
        let result = owner.poll_reconnect(
            B,
            &mut ledger,
            |ledger, limit| {
                prepared.set(prepared.get() + 1);
                if case == 2 {
                    *ledger = stale_ledger;
                    Ok((stale_selected, stale_settings))
                } else {
                    // Case 3 supplies the previously queued and discarded original.
                    let (fresh, selected, settings) = managed_selection(ep2, original + 1, limit);
                    *ledger = fresh;
                    Ok((selected, settings))
                }
            },
            |p, t, s, d| {
                connected.set(connected.get() + 1);
                manager_connector(p, t, s, d)
            },
        );
        match case {
            0 => assert!(matches!(result, Ok((ReconnectPoll::Idle, _)))),
            1 => assert!(matches!(result, Ok((ReconnectPoll::Expired, _)))),
            _ => assert!(result.is_err()),
        }
        assert_eq!(prepared.get(), if case < 2 { 0 } else { 1 });
        assert_eq!(connected.get(), 0);
        assert_eq!(owner.checkpoint().unwrap(), checkpoint);
        assert!(owner
            .arm(B, Instant::now() + Duration::from_secs(2))
            .is_err());
        let (poll, discarded) = owner
            .poll_reconnect(
                B,
                &mut ledger,
                |ledger, limit| {
                    prepared.set(prepared.get() + 1);
                    let (fresh, selected, settings) = managed_selection(ep2, original + 3, limit);
                    *ledger = fresh;
                    Ok((selected, settings))
                },
                manager_connector,
            )
            .unwrap();
        assert_eq!(poll, ReconnectPoll::Idle);
        assert!(discarded.is_empty());
        assert_eq!(prepared.get(), if case < 2 { 0 } else { 1 });
        assert!(matches!(second.accept(), Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        assert!(owner.shutdown().is_empty());
        drop(owner);
        assert_eq!(anchor.load(A).unwrap(), checkpoint);
        let reopened = DurableCore::open(&a.0, A).unwrap();
        assert_eq!(reopened.outbound_checkpoint().unwrap(), checkpoint);
        assert_eq!(reopened.outbound_claims().unwrap().len(), 1);
        worker.join().unwrap();
    }
}

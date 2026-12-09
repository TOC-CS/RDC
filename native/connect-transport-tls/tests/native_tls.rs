#![cfg(unix)]
use rdc_connect_core::deadline_io::DeadlineStream;
use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::durable::DurableCore;
use rdc_connect_core::wire::{encode, Kind};
use rdc_connect_core::{Capability, Outcome, PeerId};
use rdc_connect_transport_tls::{accept, connect, leaf_id, Identity, TlsError};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, ServerName},
    RootCertStore,
};
use std::{
    fs,
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    time::{Duration, Instant},
};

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
fn name(host: &'static str) -> ServerName<'static> {
    ServerName::try_from(host).unwrap()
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
fn pair() -> (DeadlineStream, DeadlineStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = TcpStream::connect_timeout(&listener.local_addr().unwrap(), Duration::from_secs(3))
        .unwrap();
    let (b, _) = listener.accept().unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    (
        DeadlineStream::from_tcp(a, deadline),
        DeadlineStream::from_tcp(b, deadline),
    )
}
fn store(dirname: &str, local: PeerId, peer: PeerId) -> DurableCore {
    use std::os::unix::fs::DirBuilderExt;
    let path = fs::canonicalize(fixture()).unwrap().join(dirname);
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let mut s = DurableCore::create(&path, local, 8).unwrap();
    assert!(s.enroll(peer).unwrap());
    assert!(s.grant(peer, Capability::ReadFixture).unwrap());
    assert!(s.grant(peer, Capability::WriteFixture).unwrap());
    s
}

#[test]
fn real_mtls_bidirectional_durable_operations_and_fresh_channel_recovery() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    assert_ne!(a, b);
    let (sa, sb) = pair();
    let (sa2, sb2) = pair();
    let mut local = store("durable-client", a, b);
    let remote = std::thread::spawn(move || {
        let mut durable = store("durable-server", b, a);
        let mut s = accept(sb, identity("server"), roots("ca"), a, profile(b)).unwrap();
        let first = s.session_id().unwrap();
        s.serve_one(&mut durable).unwrap();
        assert_eq!(durable.value().unwrap(), 42);
        assert_eq!(
            s.call(&encode(b, a, [3; 16], Kind::Write(29))).unwrap(),
            Outcome::Value(29)
        );
        s.close();
        let mut s = accept(sb2, identity("server"), roots("ca"), a, profile(b)).unwrap();
        let second = s.session_id().unwrap();
        assert_ne!(first, second);
        s.serve_one(&mut durable).unwrap();
        assert_eq!(durable.value().unwrap(), 42);
        s.serve_one(&mut durable).unwrap();
        assert_eq!(durable.value().unwrap(), 55);
        (first, second)
    });
    let mut s = connect(
        sa,
        identity("client"),
        roots("ca"),
        b,
        name("localhost"),
        profile(a),
    )
    .unwrap();
    let first = s.session_id().unwrap();
    assert_eq!(
        s.call(&encode(a, b, [1; 16], Kind::Write(42))).unwrap(),
        Outcome::Value(42)
    );
    s.serve_one(&mut local).unwrap();
    assert_eq!(local.value().unwrap(), 29);
    s.close();
    let mut s = connect(
        sa2,
        identity("client"),
        roots("ca"),
        b,
        name("localhost"),
        profile(a),
    )
    .unwrap();
    let second = s.session_id().unwrap();
    assert_ne!(first, second);
    assert_eq!(
        s.call(&encode(a, b, [1; 16], Kind::Recover)).unwrap(),
        Outcome::Value(42)
    );
    assert_eq!(
        s.call(&encode(a, b, [2; 16], Kind::Write(55))).unwrap(),
        Outcome::Value(55)
    );
    assert_eq!((first, second), remote.join().unwrap());
}

#[test]
fn server_leaf_pin_mismatch_refuses_core_session() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    let (sa, sb) = pair();
    let remote = std::thread::spawn(move || {
        accept(sb, identity("server"), roots("ca"), a, profile(b)).is_err()
    });
    assert!(matches!(
        connect(
            sa,
            identity("client"),
            roots("ca"),
            [99; 32],
            name("localhost"),
            profile(a)
        ),
        Err(TlsError::Pin)
    ));
    assert!(remote.join().unwrap());
}
#[test]
fn client_leaf_pin_mismatch_refuses_core_session() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    let (sa, sb) = pair();
    let remote = std::thread::spawn(move || {
        matches!(
            accept(sb, identity("server"), roots("ca"), [99; 32], profile(b)),
            Err(TlsError::Pin)
        )
    });
    assert!(connect(
        sa,
        identity("client"),
        roots("ca"),
        b,
        name("localhost"),
        profile(a)
    )
    .is_err());
    assert!(remote.join().unwrap());
}
#[test]
fn untrusted_server_chain_refuses_session() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    let (sa, sb) = pair();
    let remote = std::thread::spawn(move || {
        accept(sb, identity("server"), roots("ca"), a, profile(b)).is_err()
    });
    assert!(connect(
        sa,
        identity("client"),
        roots("other-ca"),
        b,
        name("localhost"),
        profile(a)
    )
    .is_err());
    assert!(remote.join().unwrap());
}
#[test]
fn untrusted_client_chain_refuses_session() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    let (sa, sb) = pair();
    let remote = std::thread::spawn(move || {
        accept(sb, identity("server"), roots("other-ca"), a, profile(b)).is_err()
    });
    assert!(connect(
        sa,
        identity("client"),
        roots("ca"),
        b,
        name("localhost"),
        profile(a)
    )
    .is_err());
    assert!(remote.join().unwrap());
}
#[test]
fn incorrect_dns_name_refuses_session_even_with_correct_leaf_pin() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    let (sa, sb) = pair();
    let remote = std::thread::spawn(move || {
        accept(sb, identity("server"), roots("ca"), a, profile(b)).is_err()
    });
    assert!(connect(
        sa,
        identity("client"),
        roots("ca"),
        b,
        name("wrong.invalid"),
        profile(a)
    )
    .is_err());
    assert!(remote.join().unwrap());
}
#[test]
fn local_identity_profile_mismatch_is_rejected_before_handshake() {
    let b = leaf_id(&cert("server"));
    let (sa, _sb) = pair();
    assert!(matches!(
        connect(
            sa,
            identity("client"),
            roots("ca"),
            b,
            name("localhost"),
            profile([99; 32])
        ),
        Err(TlsError::Input)
    ));
}

// Independent rejection tests: keep the raw client socket alive until the
// server has returned a genuine TLS protocol error, rather than an EOF.
fn rejected_raw_client(with_certificate: bool, alpn: &[u8]) {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    let (mut client_socket, server_socket) = pair();
    let server = std::thread::spawn(move || {
        accept(
            server_socket,
            identity("server"),
            roots("ca"),
            a,
            profile(b),
        )
    });

    #[allow(deprecated)]
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots("ca"));
    let mut config = if with_certificate {
        let local = identity("client");
        builder
            .with_client_auth_cert(local.chain, local.key)
            .unwrap()
    } else {
        builder.with_no_client_auth()
    };
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_early_data = false;
    config.alpn_protocols = vec![alpn.to_vec()];
    let mut client =
        rustls::ClientConnection::new(std::sync::Arc::new(config), name("localhost")).unwrap();

    // The client may locally finish TLS 1.3 before seeing a server alert.
    // The server must independently reject, with the client still connected.
    let _ = client.complete_io(&mut client_socket);
    let result = server.join().unwrap();
    assert!(
        matches!(result, Err(TlsError::Io(std::io::ErrorKind::InvalidData))),
        "expected TLS protocol rejection, not a timeout or disconnected peer"
    );
    drop(client_socket);
}

#[test]
fn server_rejects_client_without_certificate() {
    rejected_raw_client(false, b"rdc-connect-core/1");
}

#[test]
fn server_rejects_client_with_incompatible_alpn() {
    rejected_raw_client(true, b"incompatible-alpn");
}

#[test]
fn two_independent_authenticated_channels_execute_both_directions_simultaneously() {
    let a = leaf_id(&cert("client"));
    let b = leaf_id(&cert("server"));
    assert_ne!(a, b);

    // One independently authenticated channel per direction. Each endpoint
    // serves the inbound channel while issuing an operation on its outbound
    // channel, so neither direction waits for the other to finish.
    let (a_out_client, b_in_server) = pair();
    let (b_out_client, a_in_server) = pair();

    let b_inbound = std::thread::spawn(move || {
        let mut durable = store("duplex-b-inbound", b, a);
        let mut stream =
            accept(b_in_server, identity("server"), roots("ca"), a, profile(b)).unwrap();
        stream.serve_one(&mut durable).unwrap();
        assert_eq!(durable.value().unwrap(), 101);
        stream.session_id().unwrap()
    });

    let a_inbound = std::thread::spawn(move || {
        let mut durable = store("duplex-a-inbound", a, b);
        let mut stream =
            accept(a_in_server, identity("client"), roots("ca"), b, profile(a)).unwrap();
        stream.serve_one(&mut durable).unwrap();
        assert_eq!(durable.value().unwrap(), 202);
        stream.session_id().unwrap()
    });

    let a_outbound = connect(
        a_out_client,
        identity("client"),
        roots("ca"),
        b,
        name("localhost"),
        profile(a),
    )
    .unwrap();
    let b_outbound = connect(
        b_out_client,
        identity("server"),
        roots("ca"),
        a,
        name("localhost"),
        profile(b),
    )
    .unwrap();

    let a_call = std::thread::spawn(move || {
        let mut stream = a_outbound;
        stream.call(&encode(a, b, [201; 16], Kind::Write(101)))
    });
    let b_call = std::thread::spawn(move || {
        let mut stream = b_outbound;
        stream.call(&encode(b, a, [202; 16], Kind::Write(202)))
    });

    assert_eq!(a_call.join().unwrap().unwrap(), Outcome::Value(101));
    assert_eq!(b_call.join().unwrap().unwrap(), Outcome::Value(202));
    assert_ne!(a_inbound.join().unwrap(), [0; 32]);
    assert_ne!(b_inbound.join().unwrap(), [0; 32]);
}

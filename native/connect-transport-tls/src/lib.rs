use rdc_connect_core::deadline_io::DeadlineStream;
use rdc_connect_core::device_profile::{ConnectionMode, DeviceProfile};
use rdc_connect_core::offer_handshake::Role;
use rdc_connect_core::session_exchange::{ChannelContext, SessionOffer};
use rdc_connect_core::session_stream::{DeadlineIo, SessionStream, StreamError};
use rdc_connect_core::{PeerId, PROTOCOL};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{
    ClientConnection, HandshakeKind, ProtocolVersion, RootCertStore, ServerConnection, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::sync::Arc;

mod authenticated;
#[cfg(unix)]
mod native_connector;
pub use authenticated::{
    accept_authenticated, connect_authenticated, AuthenticatedTls, PairingBinding,
};
#[cfg(unix)]
pub use native_connector::{
    NativeConnectObservation, NativeConnectOutcome, NativeTlsConnector, NativeTlsFailure,
};

const ALPN: &[u8] = b"rdc-connect-core/1";
const EXPORTER_LABEL: &[u8] = b"EXPORTER-RDC-Connect-Core-v1";

pub struct Identity {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

pub fn leaf_id(cert: &CertificateDer<'_>) -> PeerId {
    let der: &[u8] = cert.as_ref();
    let digest = Sha256::digest(der);
    let mut id = [0u8; 32];
    id.copy_from_slice(&digest);
    id
}

#[derive(Debug)]
pub enum TlsError {
    Input,
    Configuration,
    Io(std::io::ErrorKind),
    Tls,
    Pin,
    Protocol,
    Random,
    Core(StreamError),
}

impl TlsError {
    fn from_io(error: io::Error) -> Self {
        TlsError::Io(error.kind())
    }
}

enum Inner {
    Client(Box<StreamOwned<ClientConnection, DeadlineStream>>),
    Server(Box<StreamOwned<ServerConnection, DeadlineStream>>),
}

pub struct TlsTransport {
    inner: Inner,
}

impl TlsTransport {
    fn check_socket_deadline(&mut self) -> io::Result<()> {
        match &mut self.inner {
            Inner::Client(stream) => stream.sock.check_deadline(),
            Inner::Server(stream) => stream.sock.check_deadline(),
        }
    }
}

impl Read for TlsTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check_socket_deadline()?;
        let result = match &mut self.inner {
            Inner::Client(stream) => stream.as_mut().read(buf),
            Inner::Server(stream) => stream.as_mut().read(buf),
        };
        self.check_socket_deadline()?;
        result
    }
}

impl Write for TlsTransport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check_socket_deadline()?;
        let result = match &mut self.inner {
            Inner::Client(stream) => stream.as_mut().write(buf),
            Inner::Server(stream) => stream.as_mut().write(buf),
        };
        self.check_socket_deadline()?;
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check_socket_deadline()?;
        let result = match &mut self.inner {
            Inner::Client(stream) => stream.as_mut().flush(),
            Inner::Server(stream) => stream.as_mut().flush(),
        };
        self.check_socket_deadline()?;
        result
    }
}

impl DeadlineIo for TlsTransport {
    fn check_deadline(&mut self) -> io::Result<()> {
        self.check_socket_deadline()
    }
    fn supports_operation_deadline(&self) -> bool {
        true
    }
    fn begin_operation(&mut self, deadline: std::time::Instant) -> io::Result<()> {
        match &mut self.inner {
            Inner::Client(stream) => stream.sock.begin_operation(deadline),
            Inner::Server(stream) => stream.sock.begin_operation(deadline),
        }
    }
    fn finish_operation(&mut self) -> io::Result<()> {
        match &mut self.inner {
            Inner::Client(stream) => stream.sock.finish_operation(),
            Inner::Server(stream) => stream.sock.finish_operation(),
        }
    }
}

fn preflight(
    identity: &Identity,
    roots: &RootCertStore,
    expected_peer: PeerId,
    profile: &DeviceProfile,
) -> Result<PeerId, TlsError> {
    let leaf = identity.chain.first().ok_or(TlsError::Input)?;
    if roots.is_empty() {
        return Err(TlsError::Input);
    }

    let own_id = leaf_id(leaf);
    if expected_peer == [0u8; 32] || expected_peer == own_id {
        return Err(TlsError::Input);
    }
    if !matches!(&profile.mode, ConnectionMode::NativePeer) {
        return Err(TlsError::Input);
    }
    if profile.transport_peer != own_id || profile.target != own_id {
        return Err(TlsError::Input);
    }
    profile.validate(own_id).map_err(|_| TlsError::Input)?;
    Ok(own_id)
}

fn drive_client(conn: &mut ClientConnection, socket: &mut DeadlineStream) -> Result<(), TlsError> {
    socket.check_deadline().map_err(TlsError::from_io)?;
    let result = conn.complete_io(socket);
    let deadline = socket.check_deadline();
    result.map_err(TlsError::from_io)?;
    deadline.map_err(TlsError::from_io)?;
    if conn.is_handshaking() {
        Err(TlsError::Tls)
    } else {
        Ok(())
    }
}

fn drive_server(conn: &mut ServerConnection, socket: &mut DeadlineStream) -> Result<(), TlsError> {
    socket.check_deadline().map_err(TlsError::from_io)?;
    let result = conn.complete_io(socket);
    let deadline = socket.check_deadline();
    result.map_err(TlsError::from_io)?;
    deadline.map_err(TlsError::from_io)?;
    if conn.is_handshaking() {
        Err(TlsError::Tls)
    } else {
        Ok(())
    }
}

fn check_tls_state(
    version: Option<ProtocolVersion>,
    handshake: Option<HandshakeKind>,
    alpn: Option<&[u8]>,
) -> Result<(), TlsError> {
    if version != Some(ProtocolVersion::TLSv1_3) {
        return Err(TlsError::Tls);
    }
    if !matches!(
        handshake,
        Some(HandshakeKind::Full) | Some(HandshakeKind::FullWithHelloRetryRequest)
    ) {
        return Err(TlsError::Tls);
    }
    if alpn != Some(ALPN) {
        return Err(TlsError::Tls);
    }
    Ok(())
}

fn check_peer(certs: &[CertificateDer<'_>], expected_peer: PeerId) -> Result<PeerId, TlsError> {
    let leaf = certs.first().ok_or(TlsError::Pin)?;
    let peer_id = leaf_id(leaf);
    if peer_id != expected_peer {
        return Err(TlsError::Pin);
    }
    Ok(peer_id)
}

fn client_binding(conn: &mut ClientConnection) -> Result<[u8; 32], TlsError> {
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, EXPORTER_LABEL, Some(&[]))
        .map_err(|_| TlsError::Tls)?;
    if binding.iter().all(|&byte| byte == 0) {
        return Err(TlsError::Protocol);
    }
    Ok(binding)
}

fn server_binding(conn: &mut ServerConnection) -> Result<[u8; 32], TlsError> {
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, EXPORTER_LABEL, Some(&[]))
        .map_err(|_| TlsError::Tls)?;
    if binding.iter().all(|&byte| byte == 0) {
        return Err(TlsError::Protocol);
    }
    Ok(binding)
}

fn fresh_nonce(provider: &rustls::crypto::CryptoProvider) -> Result<[u8; 32], TlsError> {
    let mut nonce = [0u8; 32];
    provider
        .secure_random
        .fill(&mut nonce)
        .map_err(|_| TlsError::Random)?;
    if nonce.iter().all(|&byte| byte == 0) {
        return Err(TlsError::Random);
    }
    Ok(nonce)
}

fn make_channel(
    own_id: PeerId,
    peer_id: PeerId,
    client: bool,
    binding: [u8; 32],
) -> ChannelContext {
    let (initiator, responder) = if client {
        (own_id, peer_id)
    } else {
        (peer_id, own_id)
    };
    ChannelContext {
        initiator,
        responder,
        initiator_target: initiator,
        responder_target: responder,
        binding,
    }
}

// This isolated compatibility candidate deliberately qualifies classical TLS 1.3.
// rustls 0.23.48 deprecates ring because it lacks post-quantum algorithms.
// Retain ring for this gate only; production provider selection is separate.
#[allow(deprecated)]
fn classical_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn connect(
    socket: DeadlineStream,
    identity: Identity,
    roots: RootCertStore,
    expected_peer: PeerId,
    server_name: ServerName<'static>,
    profile: DeviceProfile,
) -> Result<SessionStream<TlsTransport>, TlsError> {
    let own_hash = preflight(&identity, &roots, expected_peer, &profile)?;
    let binding = PairingBinding::from_trusted_pairing(
        own_hash,
        expected_peer,
        rdc_connect_core::pairing::LeafPin(own_hash),
        rdc_connect_core::pairing::LeafPin(expected_peer),
    )?;
    let authenticated = connect_authenticated(socket, identity, roots, binding, server_name)?;
    let nonce = fresh_nonce(classical_provider().as_ref())?;
    let (transport, channel, _, _) = authenticated.into_parts();
    let offer = SessionOffer {
        protocol: PROTOCOL,
        nonce,
        profile,
    };
    SessionStream::establish(transport, Role::Initiator, channel, &offer).map_err(TlsError::Core)
}

pub fn accept(
    socket: DeadlineStream,
    identity: Identity,
    roots: RootCertStore,
    expected_peer: PeerId,
    profile: DeviceProfile,
) -> Result<SessionStream<TlsTransport>, TlsError> {
    let own_hash = preflight(&identity, &roots, expected_peer, &profile)?;
    let binding = PairingBinding::from_trusted_pairing(
        own_hash,
        expected_peer,
        rdc_connect_core::pairing::LeafPin(own_hash),
        rdc_connect_core::pairing::LeafPin(expected_peer),
    )?;
    let authenticated = accept_authenticated(socket, identity, roots, binding)?;
    let nonce = fresh_nonce(classical_provider().as_ref())?;
    let (transport, channel, _, _) = authenticated.into_parts();
    let offer = SessionOffer {
        protocol: PROTOCOL,
        nonce,
        profile,
    };
    SessionStream::establish(transport, Role::Responder, channel, &offer).map_err(TlsError::Core)
}

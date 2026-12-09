use super::{
    check_peer, check_tls_state, classical_provider, client_binding, drive_client, drive_server,
    leaf_id, make_channel, server_binding, Arc, ChannelContext, ClientConnection, DeadlineStream,
    Identity, Inner, PeerId, RootCertStore, ServerConnection, ServerName, StreamOwned, TlsError,
    TlsTransport, ALPN,
};
use rdc_connect_core::pairing::LeafPin;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PairingBinding {
    local_peer: PeerId,
    remote_peer: PeerId,
    local_pin: LeafPin,
    remote_pin: LeafPin,
}

impl PairingBinding {
    pub fn from_trusted_pairing(
        local_peer: PeerId,
        remote_peer: PeerId,
        local_pin: LeafPin,
        remote_pin: LeafPin,
    ) -> Result<Self, TlsError> {
        let binding = Self {
            local_peer,
            remote_peer,
            local_pin,
            remote_pin,
        };
        binding.validate()?;
        Ok(binding)
    }

    pub fn local_peer(&self) -> PeerId {
        self.local_peer
    }

    pub fn remote_peer(&self) -> PeerId {
        self.remote_peer
    }

    pub fn local_pin(&self) -> LeafPin {
        self.local_pin
    }

    pub fn remote_pin(&self) -> LeafPin {
        self.remote_pin
    }

    fn validate(&self) -> Result<(), TlsError> {
        if is_zero(&self.local_peer)
            || is_zero(&self.remote_peer)
            || self.local_peer == self.remote_peer
            || is_zero(&self.local_pin.0)
            || is_zero(&self.remote_pin.0)
            || self.local_pin == self.remote_pin
        {
            return Err(TlsError::Input);
        }
        Ok(())
    }
}

pub struct AuthenticatedTls {
    transport: TlsTransport,
    channel: ChannelContext,
    local_pin: LeafPin,
    remote_pin: LeafPin,
}

impl AuthenticatedTls {
    pub fn channel(&self) -> ChannelContext {
        self.channel
    }

    pub fn local_pin(&self) -> LeafPin {
        self.local_pin
    }

    pub fn remote_pin(&self) -> LeafPin {
        self.remote_pin
    }

    pub fn into_parts(self) -> (TlsTransport, ChannelContext, LeafPin, LeafPin) {
        (
            self.transport,
            self.channel,
            self.local_pin,
            self.remote_pin,
        )
    }
}

impl std::fmt::Debug for AuthenticatedTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthenticatedTls(<redacted>)")
    }
}

fn is_zero(bytes: &[u8; 32]) -> bool {
    bytes.iter().all(|byte| *byte == 0)
}

fn validate_raw_inputs(
    identity: &Identity,
    roots: &RootCertStore,
    binding: &PairingBinding,
) -> Result<LeafPin, TlsError> {
    binding.validate()?;
    if roots.is_empty() || identity.chain.is_empty() {
        return Err(TlsError::Input);
    }

    let local_pin = LeafPin(leaf_id(&identity.chain[0]));
    if local_pin != binding.local_pin {
        return Err(TlsError::Pin);
    }
    Ok(local_pin)
}

fn finish_authenticated(
    mut transport: TlsTransport,
    channel: ChannelContext,
    local_pin: LeafPin,
    remote_pin: LeafPin,
) -> Result<AuthenticatedTls, TlsError> {
    transport
        .check_socket_deadline()
        .map_err(TlsError::from_io)?;
    Ok(AuthenticatedTls {
        transport,
        channel,
        local_pin,
        remote_pin,
    })
}

pub fn connect_authenticated(
    socket: DeadlineStream,
    identity: Identity,
    roots: RootCertStore,
    binding: PairingBinding,
    server_name: ServerName<'static>,
) -> Result<AuthenticatedTls, TlsError> {
    let local_pin = validate_raw_inputs(&identity, &roots, &binding)?;
    let mut socket = socket;
    let provider = classical_provider();

    let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| TlsError::Configuration)?
        .with_root_certificates(roots)
        .with_client_auth_cert(identity.chain, identity.key)
        .map_err(|_| TlsError::Configuration)?;
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_early_data = false;
    config.alpn_protocols = vec![ALPN.to_vec()];

    let mut conn = ClientConnection::new(Arc::new(config), server_name)
        .map_err(|_| TlsError::Configuration)?;
    drive_client(&mut conn, &mut socket)?;
    check_tls_state(
        conn.protocol_version(),
        conn.handshake_kind(),
        conn.alpn_protocol(),
    )?;

    let remote_pin = {
        let certs = conn.peer_certificates().ok_or(TlsError::Pin)?;
        LeafPin(check_peer(certs, binding.remote_pin.0)?)
    };
    let exporter = client_binding(&mut conn)?;
    let channel = make_channel(binding.local_peer(), binding.remote_peer(), true, exporter);
    let transport = TlsTransport {
        inner: Inner::Client(Box::new(StreamOwned::new(conn, socket))),
    };

    finish_authenticated(transport, channel, local_pin, remote_pin)
}

pub fn accept_authenticated(
    socket: DeadlineStream,
    identity: Identity,
    roots: RootCertStore,
    binding: PairingBinding,
) -> Result<AuthenticatedTls, TlsError> {
    let local_pin = validate_raw_inputs(&identity, &roots, &binding)?;
    let mut socket = socket;
    let provider = classical_provider();

    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    )
    .build()
    .map_err(|_| TlsError::Configuration)?;
    let mut config = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| TlsError::Configuration)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(identity.chain, identity.key)
        .map_err(|_| TlsError::Configuration)?;
    config.max_early_data_size = 0;
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    config.alpn_protocols = vec![ALPN.to_vec()];

    let mut conn = ServerConnection::new(Arc::new(config)).map_err(|_| TlsError::Configuration)?;
    drive_server(&mut conn, &mut socket)?;
    check_tls_state(
        conn.protocol_version(),
        conn.handshake_kind(),
        conn.alpn_protocol(),
    )?;

    let remote_pin = {
        let certs = conn.peer_certificates().ok_or(TlsError::Pin)?;
        LeafPin(check_peer(certs, binding.remote_pin.0)?)
    };
    let exporter = server_binding(&mut conn)?;
    let channel = make_channel(binding.local_peer(), binding.remote_peer(), false, exporter);
    let transport = TlsTransport {
        inner: Inner::Server(Box::new(StreamOwned::new(conn, socket))),
    };

    finish_authenticated(transport, channel, local_pin, remote_pin)
}

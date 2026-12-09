//! Disposable native-peer qualification fixture. No production device effects,
//! system trust changes, or arbitrary request execution. Link-local use requires
//! separately reviewed endpoint identities and coordinated authorization.
#[cfg(unix)]
mod unix {
    use rdc_connect_core::{
        deadline_io::DeadlineStream,
        device_profile::{
            CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
        },
        durable::DurableCore,
        session_stream::SessionStream,
        wire::{encode, Kind},
        Capability, Outcome, PeerId,
    };
    use rdc_connect_transport_tls::{accept, connect, leaf_id, Identity, TlsTransport};
    use rustls::{
        pki_types::{CertificateDer, PrivateKeyDer, ServerName},
        RootCertStore,
    };
    use std::{
        fs::{self, File},
        io::{self, Read, Write},
        net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        thread,
        time::{Duration, Instant},
    };

    type Result<T> = std::result::Result<T, &'static str>;
    type Session = SessionStream<TlsTransport>;
    const MAX_FILE: u64 = 65_536;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Role {
        Listen,
        Dial,
    }
    impl Role {
        fn parse(s: &str) -> Result<Self> {
            match s {
                "listen" => Ok(Self::Listen),
                "dial" => Ok(Self::Dial),
                _ => Err("role"),
            }
        }
        fn label(self) -> &'static str {
            match self {
                Self::Listen => "listen",
                Self::Dial => "dial",
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
        First,
        Reopen,
    }
    impl Phase {
        fn parse(s: &str) -> Result<Self> {
            match s {
                "first" => Ok(Self::First),
                "reopen" => Ok(Self::Reopen),
                _ => Err("phase"),
            }
        }
        fn label(self) -> &'static str {
            match self {
                Self::First => "first",
                Self::Reopen => "reopen",
            }
        }
    }

    struct Args {
        role: Role,
        phase: Phase,
        root: PathBuf,
        local: SocketAddr,
        peer: SocketAddr,
        own_id: PeerId,
        peer_id: PeerId,
        server_name: ServerName<'static>,
    }

    fn decode_pin(s: &str) -> Result<PeerId> {
        if s.len() != 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("pin-format");
        }
        let mut pin = [0u8; 32];
        for (i, byte) in pin.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| "pin-format")?;
        }
        if pin == [0; 32] {
            return Err("pin-zero");
        }
        Ok(pin)
    }

    fn hex(id: &[u8; 32]) -> String {
        id.iter().map(|v| format!("{v:02x}")).collect()
    }

    fn is_loopback(a: SocketAddr) -> bool {
        match a {
            SocketAddr::V4(v) => *v.ip() == Ipv4Addr::LOCALHOST,
            SocketAddr::V6(v) => {
                *v.ip() == Ipv6Addr::LOCALHOST && v.scope_id() == 0 && v.flowinfo() == 0
            }
        }
    }

    fn scope(a: SocketAddr) -> Option<u32> {
        match a {
            SocketAddr::V6(v)
                if v.ip().is_unicast_link_local() && v.scope_id() > 0 && v.flowinfo() == 0 =>
            {
                Some(v.scope_id())
            }
            _ => None,
        }
    }

    fn same_address(a: SocketAddr, b: SocketAddr) -> bool {
        match (a, b) {
            (SocketAddr::V4(a), SocketAddr::V4(b)) => a.ip() == b.ip(),
            (SocketAddr::V6(a), SocketAddr::V6(b)) => {
                a.ip() == b.ip()
                    && a.scope_id() == b.scope_id()
                    && a.flowinfo() == 0
                    && b.flowinfo() == 0
            }
            _ => false,
        }
    }

    impl Args {
        fn parse() -> Result<Self> {
            let args: Vec<String> = std::env::args_os()
                .map(|s| s.into_string().map_err(|_| "argument-encoding"))
                .collect::<Result<_>>()?;
            if args.len() != 10 {
                return Err("argument-count");
            }
            let role = Role::parse(&args[1])?;
            let phase = Phase::parse(&args[2])?;
            let root = PathBuf::from(&args[3]);
            let local: SocketAddr = args[4].parse().map_err(|_| "local-address")?;
            let peer: SocketAddr = args[5].parse().map_err(|_| "peer-address")?;
            let policy = args[9].as_str();
            if !matches!(policy, "loopback" | "reviewed-link-local") {
                return Err("policy");
            }
            let allowed =
                (is_loopback(local) && is_loopback(peer) && local.is_ipv4() == peer.is_ipv4())
                    || (policy == "reviewed-link-local"
                        && scope(local).is_some()
                        && scope(local) == scope(peer));
            if !allowed {
                return Err("address-policy");
            }
            if local.port() != 0
                || (role == Role::Listen && peer.port() != 0)
                || (role == Role::Dial && peer.port() == 0)
            {
                return Err("port-policy");
            }
            let own_id = decode_pin(&args[6])?;
            let peer_id = decode_pin(&args[7])?;
            if own_id == peer_id {
                return Err("same-identity");
            }
            let server_name = ServerName::try_from(args[8].clone()).map_err(|_| "server-name")?;
            Ok(Self {
                role,
                phase,
                root,
                local,
                peer,
                own_id,
                peer_id,
                server_name,
            })
        }
    }

    fn private_dir(path: &Path, owner: Option<u32>) -> Result<u32> {
        if !path.is_absolute() || fs::canonicalize(path).map_err(|_| "directory-path")? != path {
            return Err("directory-path");
        }
        let m = fs::symlink_metadata(path).map_err(|_| "directory-metadata")?;
        if !m.is_dir() || m.mode() & 0o7777 != 0o700 || owner.is_some_and(|id| id != m.uid()) {
            return Err("directory-policy");
        }
        Ok(m.uid())
    }

    fn private_file(path: &Path, owner: u32) -> Result<Vec<u8>> {
        let m = fs::symlink_metadata(path).map_err(|_| "file-metadata")?;
        if !m.is_file()
            || m.uid() != owner
            || m.mode() & 0o7777 != 0o600
            || m.nlink() != 1
            || m.len() == 0
            || m.len() > MAX_FILE
        {
            return Err("file-policy");
        }
        let file = File::open(path).map_err(|_| "file-open")?;
        let opened = file.metadata().map_err(|_| "file-metadata")?;
        if !opened.is_file()
            || opened.dev() != m.dev()
            || opened.ino() != m.ino()
            || opened.uid() != owner
            || opened.mode() & 0o7777 != 0o600
            || opened.nlink() != 1
            || opened.len() != m.len()
        {
            return Err("file-changed");
        }
        let mut out = Vec::new();
        file.take(MAX_FILE + 1)
            .read_to_end(&mut out)
            .map_err(|_| "file-read")?;
        if out.len() as u64 != m.len() {
            return Err("file-size");
        }
        Ok(out)
    }

    fn identity(args: &Args, uid: u32) -> Result<(Identity, RootCertStore)> {
        let local = CertificateDer::from(private_file(&args.root.join("local.der"), uid)?);
        if leaf_id(&local) != args.own_id {
            return Err("own-pin");
        }
        let key = PrivateKeyDer::try_from(private_file(&args.root.join("local.key.der"), uid)?)
            .map_err(|_| "private-key")?;
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(private_file(
                &args.root.join("peer-ca.der"),
                uid,
            )?))
            .map_err(|_| "peer-anchor")?;
        Ok((
            Identity {
                chain: vec![local],
                key,
            },
            roots,
        ))
    }

    fn store(args: &Args, uid: u32) -> Result<DurableCore> {
        let dir = args.root.join("store");
        private_dir(&dir, Some(uid))?;
        let mut state = match args.phase {
            Phase::First => {
                if fs::read_dir(&dir)
                    .map_err(|_| "store-read")?
                    .next()
                    .is_some()
                {
                    return Err("store-not-empty");
                }
                DurableCore::create(&dir, args.own_id, 8).map_err(|_| "store-create")?
            }
            Phase::Reopen => DurableCore::open(&dir, args.own_id).map_err(|_| "store-open")?,
        };
        if args.phase == Phase::First
            && (!state.enroll(args.peer_id).map_err(|_| "fixture-enroll")?
                || !state
                    .grant(args.peer_id, Capability::ReadFixture)
                    .map_err(|_| "fixture-grant")?
                || !state
                    .grant(args.peer_id, Capability::WriteFixture)
                    .map_err(|_| "fixture-grant")?)
        {
            return Err("fixture-grant");
        }
        let expected = match (args.phase, args.role) {
            (Phase::First, _) => 0,
            (Phase::Reopen, Role::Listen) => 42,
            (Phase::Reopen, Role::Dial) => 29,
        };
        check_value(&state, expected)?;
        Ok(state)
    }

    fn profile(id: PeerId) -> DeviceProfile {
        DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: id,
            target: id,
            mode: ConnectionMode::NativePeer,
            os_family: std::env::consts::OS.into(),
            os_version: "fixture".into(),
            architecture: std::env::consts::ARCH.into(),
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

    fn line(s: &str) -> Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{s}").map_err(|_| "output")?;
        out.flush().map_err(|_| "output")
    }

    fn socket(args: &Args, started: Instant) -> Result<TcpStream> {
        let (stream, expected_local) = match args.role {
            Role::Listen => {
                let listener = TcpListener::bind(args.local).map_err(|_| "bind")?;
                let bound = listener.local_addr().map_err(|_| "bind-address")?;
                if !same_address(bound, args.local) || bound.port() == 0 {
                    return Err("bind-address");
                }
                listener.set_nonblocking(true).map_err(|_| "accept-mode")?;
                line(&format!(
                    "{{\"event\":\"ready\",\"phase\":\"{}\",\"local_addr\":\"{}\"}}",
                    args.phase.label(),
                    bound
                ))?;
                let deadline = started + Duration::from_secs(8);
                let s = loop {
                    if Instant::now() >= deadline {
                        return Err("accept-deadline");
                    }
                    match listener.accept() {
                        Ok((s, observed)) => {
                            if !same_address(observed, args.peer) || observed.port() == 0 {
                                return Err("accept-source");
                            }
                            break s;
                        }
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                || e.kind() == io::ErrorKind::Interrupted =>
                        {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(_) => return Err("accept"),
                    }
                };
                (s, bound)
            }
            Role::Dial => (
                TcpStream::connect_timeout(&args.peer, Duration::from_secs(5))
                    .map_err(|_| "connect")?,
                args.local,
            ),
        };
        let local = stream.local_addr().map_err(|_| "observed-local")?;
        let peer = stream.peer_addr().map_err(|_| "observed-peer")?;
        if !same_address(local, expected_local)
            || local.port() == 0
            || (args.role == Role::Listen && local.port() != expected_local.port())
            || !same_address(peer, args.peer)
            || peer.port() == 0
            || (args.role == Role::Dial && peer.port() != args.peer.port())
        {
            return Err("observed-address-policy");
        }
        stream.set_nonblocking(false).map_err(|_| "stream-mode")?;
        Ok(stream)
    }

    fn check_value(store: &DurableCore, value: u64) -> Result<()> {
        if store.value().map_err(|_| "store-value")? != value {
            return Err("unexpected-store-value");
        }
        Ok(())
    }

    fn call(s: &mut Session, args: &Args, id: u8, kind: Kind, value: u64) -> Result<()> {
        if s.call(&encode(args.own_id, args.peer_id, [id; 16], kind))
            .map_err(|_| "call")?
            != Outcome::Value(value)
        {
            return Err("unexpected-call-outcome");
        }
        Ok(())
    }

    fn serve(s: &mut Session, store: &mut DurableCore, value: u64) -> Result<()> {
        s.serve_one(store).map_err(|_| "serve")?;
        check_value(store, value)
    }

    pub fn run() -> Result<()> {
        let args = Args::parse()?;
        let uid = private_dir(&args.root, None)?;
        let (identity, roots) = identity(&args, uid)?;
        let mut store = store(&args, uid)?;
        let started = Instant::now();
        let stream = socket(&args, started)?;
        let stream = DeadlineStream::from_tcp(stream, started + Duration::from_secs(12));
        let mut session = match args.role {
            Role::Listen => accept(stream, identity, roots, args.peer_id, profile(args.own_id)),
            Role::Dial => connect(
                stream,
                identity,
                roots,
                args.peer_id,
                args.server_name.clone(),
                profile(args.own_id),
            ),
        }
        .map_err(|_| "tls-session")?;
        let id = session.session_id().map_err(|_| "session-id")?;
        match (args.role, args.phase) {
            (Role::Listen, Phase::First) => {
                serve(&mut session, &mut store, 42)?;
                call(&mut session, &args, 2, Kind::Write(29), 29)?;
            }
            (Role::Dial, Phase::First) => {
                call(&mut session, &args, 1, Kind::Write(42), 42)?;
                serve(&mut session, &mut store, 29)?;
            }
            (Role::Listen, Phase::Reopen) => {
                serve(&mut session, &mut store, 55)?;
                serve(&mut session, &mut store, 55)?;
                call(&mut session, &args, 4, Kind::Write(31), 31)?;
                call(&mut session, &args, 2, Kind::Recover, 29)?;
            }
            (Role::Dial, Phase::Reopen) => {
                call(&mut session, &args, 3, Kind::Write(55), 55)?;
                call(&mut session, &args, 1, Kind::Recover, 42)?;
                serve(&mut session, &mut store, 31)?;
                serve(&mut session, &mut store, 31)?;
            }
        }
        let value = store.value().map_err(|_| "final-value")?;
        session.close();
        line(&format!("{{\"event\":\"complete\",\"role\":\"{}\",\"phase\":\"{}\",\"session_id\":\"{}\",\"local_id\":\"{}\",\"peer_id\":\"{}\",\"final_value\":{}}}",
            args.role.label(),args.phase.label(),hex(&id),hex(&args.own_id),hex(&args.peer_id),value))
    }
}
#[cfg(unix)]
fn main() {
    if let Err(stage) = unix::run() {
        eprintln!("peer-fixture failed: {stage}");
        std::process::exit(1);
    }
}
#[cfg(not(unix))]
fn main() {
    eprintln!("peer-fixture requires Unix");
    std::process::exit(1);
}

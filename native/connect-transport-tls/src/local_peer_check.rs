#[cfg(unix)]
#[path = "collect.rs"]
mod collect;
// Loopback readiness and an independent, explicitly approved one-file export.
#[cfg(unix)]
pub(crate) mod unix {
    use rdc_connect_core::{
        deadline_io::DeadlineStream,
        device_profile::{
            CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
        },
        durable::approved_export::ExportStore,
        session_stream::export::{ApprovedExport, CAPABILITY, INTERRUPTED, RESUME_CAPABILITY},
        PeerId,
    };
    use rdc_connect_transport_tls::{accept, connect, leaf_id, Identity};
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
        operation: Option<ApprovedExport>,
        receipt_only: bool,
        automatic: bool,
        split: bool,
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

    fn hex(id: &[u8]) -> String {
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

    pub(super) fn scoped_pair(local: SocketAddr, peer: SocketAddr) -> bool {
        matches!((local,peer),(SocketAddr::V6(a),SocketAddr::V6(b))
            if a.ip().is_unicast_link_local() && b.ip().is_unicast_link_local()
            && a.ip()!=b.ip() && a.scope_id()!=0 && a.scope_id()==b.scope_id()
            && a.flowinfo()==0 && b.flowinfo()==0)
    }

    impl Args {
        fn parse(args: &[String], export: bool) -> Result<Self> {
            let flag = args.get(11).map(String::as_str);
            let receipt_only = flag == Some("--receipt-only");
            let split = flag == Some("--resume-after-receipt");
            let automatic = split || flag == Some("--auto-recover");
            if args.len()
                != if export {
                    11 + usize::from(receipt_only || automatic)
                } else {
                    9
                }
            {
                return Err("argument-count");
            }
            let role = Role::parse(&args[0])?;
            if (receipt_only || split) && role != Role::Dial {
                return Err("receipt-role");
            }
            let operation = if export {
                let recover = match args[1].as_str() {
                    "read" => false,
                    "recover" => true,
                    _ => return Err("mode"),
                };
                let original = u128::from_str_radix(&args[9], 16).map_err(|_| "original")?;
                if original == 0 || format!("{original:032x}") != args[9] {
                    return Err("original");
                }
                Some(ApprovedExport {
                    original,
                    digest: decode_pin(&args[10])?,
                    recover,
                })
            } else {
                None
            };
            if automatic && operation.is_none_or(|op| op.recover) {
                return Err("automatic-read-only");
            }
            let phase = match operation {
                Some(op) if op.recover => Phase::Reopen,
                Some(_) => Phase::First,
                None => Phase::parse(&args[1])?,
            };
            let root = PathBuf::from(&args[2]);
            let local: SocketAddr = args[3].parse().map_err(|_| "local-address")?;
            let peer: SocketAddr = args[4].parse().map_err(|_| "peer-address")?;
            let policy = args[8].as_str();
            let allowed = policy == "loopback"
                && is_loopback(local)
                && is_loopback(peer)
                && local.is_ipv4() == peer.is_ipv4();
            if !(allowed || (export && policy == "reviewed-link-local" && scoped_pair(local, peer)))
            {
                return Err("address-policy");
            }
            if local.port() != 0
                || (role == Role::Listen && peer.port() != 0)
                || (role == Role::Dial && peer.port() == 0)
            {
                return Err("port-policy");
            }
            let own_id = decode_pin(&args[5])?;
            let peer_id = decode_pin(&args[6])?;
            if own_id == peer_id {
                return Err("same-identity");
            }
            let server_name = ServerName::try_from(args[7].clone()).map_err(|_| "server-name")?;
            Ok(Self {
                operation,
                receipt_only,
                automatic,
                split,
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

    fn profile(id: PeerId) -> DeviceProfile {
        DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: id,
            target: id,
            mode: ConnectionMode::NativePeer,
            os_family: std::env::consts::OS.into(),
            os_version: "unspecified".into(),
            architecture: std::env::consts::ARCH.into(),
            device_family: "desktop".into(),
            adapter_id: None,
            capabilities: vec![CapabilityProfile {
                id: "rdc.session.readiness".into(),
                version: 1,
                support: Support::Qualified,
            }],
        }
    }

    fn line(s: &str) -> Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{s}").map_err(|_| "output")?;
        out.flush().map_err(|_| "output")
    }

    fn socket(
        args: &Args,
        started: Instant,
        bound_listener: Option<&TcpListener>,
        retry: bool,
    ) -> Result<TcpStream> {
        let (stream, expected_local) = match args.role {
            Role::Listen => {
                let listener = bound_listener.ok_or("listener")?;
                let bound = listener.local_addr().map_err(|_| "bind-address")?;
                if !same_address(bound, args.local) || bound.port() == 0 {
                    return Err("bind-address");
                }
                listener.set_nonblocking(true).map_err(|_| "accept-mode")?;
                if !retry {
                    line(&format!(
                        "{{\"event\":\"ready\",\"phase\":\"{}\",\"local_addr\":\"{}\"}}",
                        args.phase.label(),
                        bound
                    ))?;
                }
                let deadline = started
                    + Duration::from_secs(if retry {
                        12
                    } else if args.operation.is_some() && !is_loopback(args.local) {
                        90
                    } else {
                        8
                    });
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

    pub fn initialize(root: &str, own: &str) -> Result<()> {
        let root = Path::new(root);
        ExportStore::provision(root, decode_pin(own)?)?;
        line(r#"{"event":"initialized"}"#)
    }

    // Recover only already selected originals. No listener, discovery, initial
    // read or fallback dispatch is available through the group interface.
    pub fn recover_group(argv: &[String]) -> Result<()> {
        const WIDTH: usize = 9;
        if !(2..=4).contains(&(argv.len() / WIDTH)) || argv.len() % WIDTH != 0 {
            return Err("expected two through four recovery tuples");
        }
        let mut requests = Vec::new();
        let mut peers = std::collections::HashSet::new();
        let mut originals = std::collections::HashSet::new();
        for tuple in argv.chunks_exact(WIDTH) {
            let mut values = vec!["dial".to_owned(), "recover".to_owned()];
            values.extend_from_slice(tuple);
            let args = Args::parse(&values, true)?;
            let op = args.operation.ok_or("missing original")?;
            if !peers.insert(args.peer_id) || !originals.insert(op.original) {
                return Err("duplicate peer or original");
            }
            requests.push(args);
        }
        let replies = super::collect::collect(&requests, |args| {
            let mut reply = None;
            run_parsed(args, |s| {
                if reply.is_some() {
                    return Err("duplicate response");
                }
                reply = Some(s.to_owned());
                Ok(())
            })?;
            reply.ok_or("missing result")
        })?;
        let mut complete = true;
        for (args, result) in requests.iter().zip(replies) {
            let peer = hex(&args.peer_id);
            let op = args.operation.ok_or("missing original")?;
            match result {
                Ok(body) => {
                    let fields = body.strip_prefix('{').ok_or("invalid result")?;
                    line(&format!("{{\"peer_id\":\"{peer}\",{fields}"))?;
                }
                Err(_) => {
                    complete = false;
                    line(&format!("{{\"event\":\"unresolved\",\"peer_id\":\"{peer}\",\"operation\":\"{:032x}\",\"sha256\":\"{}\"}}",op.original,hex(&op.digest)))?;
                }
            }
        }
        if complete {
            Ok(())
        } else {
            Err("one or more originals unresolved")
        }
    }

    pub fn run(argv: &[String], export: bool) -> Result<()> {
        run_parsed(&Args::parse(argv, export)?, line)
    }
    fn run_parsed(args: &Args, mut emit: impl FnMut(&str) -> Result<()>) -> Result<()> {
        let uid = private_dir(&args.root, None)?;

        let mut store = if args.operation.is_some() && args.role == Role::Listen {
            Some(ExportStore::open(&args.root, args.own_id)?)
        } else {
            None
        };
        let mut listener = if args.role == Role::Listen {
            Some(TcpListener::bind(args.local).map_err(|_| "bind")?)
        } else {
            None
        };
        let mut previous = None;
        loop {
            let retry = previous.is_some();
            let (identity, roots) = identity(args, uid)?;
            let mut offered = profile(args.own_id);
            if args.operation.is_some() {
                offered.capabilities[0].id = if args.automatic {
                    RESUME_CAPABILITY
                } else {
                    CAPABILITY
                }
                .into();
            }
            let started = Instant::now();
            let stream = socket(args, started, listener.as_ref(), retry)?;
            if !args.automatic || retry {
                drop(listener.take());
            }
            let base = if args.operation.is_some() {
                Instant::now()
            } else {
                started
            };
            let stream = DeadlineStream::from_tcp(stream, base + Duration::from_secs(12));
            let mut session = match args.role {
                Role::Listen => accept(stream, identity, roots, args.peer_id, offered),
                Role::Dial => connect(
                    stream,
                    identity,
                    roots,
                    args.peer_id,
                    args.server_name.clone(),
                    offered,
                ),
            }
            .map_err(|_| "tls-session")?;
            let id = session.session_id().map_err(|_| "session-id")?;
            if previous == Some(id) {
                return Err("reused-session");
            }
            if let Some(mut op) = args.operation {
                if retry {
                    op.recover = true;
                }
                let mode = if op.recover { "recover" } else { "read" };
                let mut report = |event: &str, size: usize, body: Option<&[u8]>| {
                    let extra = body
                        .map(|b| format!(",\"data_hex\":\"{}\"", hex(b)))
                        .unwrap_or_default();
                    emit(&format!("{{\"event\":\"{event}\",\"mode\":\"{mode}\",\"operation\":\"{:032x}\",\"session_id\":\"{}\",\"sha256\":\"{}\",\"size\":{size}{extra}}}",op.original,hex(&id),hex(&op.digest)))
                };
                let can_resume = args.automatic && !retry;
                match args.role {
                    Role::Listen => {
                        let mut committed = false;
                        let result =
                            session.serve_export(op, store.as_mut().ok_or("store")?, |size| {
                                report("committed", size, None)?;
                                committed = true;
                                Ok(())
                            });
                        if !(can_resume && committed && result == Err("delivery")) {
                            return result;
                        }
                    }
                    Role::Dial => {
                        let split = args.split && !retry;
                        match session.fetch_export(op, args.receipt_only || split) {
                            Ok((_, None)) if split => {}
                            Err(INTERRUPTED) if can_resume => {}
                            Ok((size, data)) => {
                                return report(
                                    if data.is_some() {
                                        "complete"
                                    } else {
                                        "receipt"
                                    },
                                    size,
                                    data.as_deref(),
                                )
                            }
                            Err(reason) => return Err(reason),
                        }
                    }
                }
                // A single new TLS session may only retrieve the confirmed original.
                previous = Some(id);
                continue;
            }
            session.close();
            return emit(&format!("{{\"event\":\"complete\",\"role\":\"{}\",\"phase\":\"{}\",\"session_id\":\"{}\",\"local_id\":\"{}\",\"peer_id\":\"{}\"}}",
            args.role.label(),args.phase.label(),hex(&id),hex(&args.own_id),hex(&args.peer_id)));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::unix::scoped_pair;
    #[test]
    fn exact_distinct_link_local_pair_on_one_local_interface() {
        let a = "[fe80::1%3]:0".parse().unwrap();
        for (other, allowed) in [
            ("[fe80::2%3]:2", true),
            ("[fe80::2%4]:2", false),
            ("[fe80::2]:2", false),
            ("[fe80::1%3]:2", false),
            ("[::1]:2", false),
            ("[2001:db8::1%3]:2", false),
            ("0.0.0.0:0", false),
        ] {
            assert_eq!(scoped_pair(a, other.parse().unwrap()), allowed);
        }
    }
}

use super::*;
use crate::deadline_io::DeadlineStream;
use crate::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use crate::offer_handshake::{self, Role};
use crate::runtime_admission::*;
use crate::session_exchange::{ChannelContext, Direction, SessionOffer, REQUEST_LEN};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

const A: PeerId = [11; 32];
const B: PeerId = [22; 32];

pub(crate) struct CountIo {
    inner: DeadlineStream,
    writes: Arc<AtomicUsize>,
}
impl Read for CountIo {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.inner.read(b)
    }
}
impl Write for CountIo {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(b)?;
        self.writes.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
impl DeadlineIo for CountIo {
    fn check_deadline(&mut self) -> io::Result<()> {
        self.inner.check_deadline()
    }
}
fn offer(peer: PeerId, n: u8) -> SessionOffer {
    SessionOffer {
        protocol: crate::PROTOCOL,
        nonce: [n; 32],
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
            capabilities: vec![CapabilityProfile {
                id: "rdc.fixture.read".into(),
                version: 1,
                support: Support::Qualified,
            }],
        },
    }
}
pub(crate) fn setup(
    outcome: Option<Outcome>,
) -> (
    ManagedConnection<CountIo>,
    Arc<AtomicUsize>,
    thread::JoinHandle<usize>,
) {
    let (a, b) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let channel = ChannelContext {
        initiator: A,
        responder: B,
        initiator_target: A,
        responder_target: B,
        binding: [3; 32],
    };
    let server = thread::spawn(move || {
        let mut s = DeadlineStream::from_unix(b, deadline);
        let exchange =
            offer_handshake::exchange(&mut s, Role::Responder, channel, &offer(B, 4)).unwrap();
        let mut req = [0u8; REQUEST_LEN];
        if s.read_exact(&mut req).is_err() {
            return 0;
        }
        let inner = exchange
            .session()
            .decode_request(Direction::InitiatorToResponder, &req)
            .unwrap();
        assert_eq!(inner, wire::encode(A, B, 7u128.to_be_bytes(), Kind::Read));
        if let Some(o) = outcome {
            let response = exchange
                .session()
                .encode_response(Direction::InitiatorToResponder, &req, o)
                .unwrap();
            s.write_all(&response).unwrap();
        }
        1
    });
    let writes = Arc::new(AtomicUsize::new(0));
    let stream = SessionStream::establish(
        CountIo {
            inner: DeadlineStream::from_unix(a, deadline),
            writes: writes.clone(),
        },
        Role::Initiator,
        channel,
        &offer(A, 5),
    )
    .unwrap();
    let session_id = stream.session_id().unwrap();
    writes.store(0, Ordering::Relaxed);
    (
        ManagedConnection {
            stream: Some(stream),
            peer_id: A,
            target_id: B,
            authority_generation: 1,
            original_id: 1,
            local_pin: LeafPin([1; 32]),
            remote_pin: LeafPin([2; 32]),
            protocol: crate::PROTOCOL,
            deadline,
            authority_digest: AuthorityRecordDigest([3; 32]),
            session_id,
            history_capacity: 8,
            claimed: BTreeSet::from([1]),
            retired: None,
            read_admission: None,
        },
        writes,
        server,
    )
}
pub(crate) fn host(valid: bool) -> Arc<HostAdmission> {
    let r = Resources {
        work_units: 4,
        buffered_bytes: 4096,
        expensive_ops: 4,
    };
    let cfg = AdmissionConfig {
        max_entries: 8,
        max_targets: 4,
        max_sessions: 4,
        per_target_capacity: r,
        host_capacity: r,
        hub_capacity: r,
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30),
        max_operation_lifetime: Duration::from_secs(30),
        busy_retry_after: Duration::from_millis(10),
        max_retry_after: Duration::from_millis(80),
    };
    let h = HostAdmission::shared(cfg).unwrap();
    let now = Instant::now();
    if valid {
        h.update_telemetry(
            TelemetrySample::calibrated(
                1,
                now + Duration::from_secs(30),
                r,
                r,
                MeasuredCpu::from_per_mille(100),
                None,
            ),
            now,
        )
        .unwrap();
    }
    h
}
fn bind(c: &mut ManagedConnection<CountIo>, h: Arc<HostAdmission>) {
    c.bind_read_admission(
        h,
        [42; 32],
        [43; 32],
        1,
        WorkDemand {
            local: Resources {
                work_units: 1,
                buffered_bytes: 512,
                expensive_ops: 1,
            },
            hub: Resources::default(),
            class: WorkClass {
                id: 1,
                mode: WorkMode::Expensive,
            },
        },
    )
    .unwrap()
}
#[test]
fn denied_read_performs_zero_transport_writes() {
    let (mut c, w, s) = setup(Some(Outcome::Value(9)));
    let h = host(false);
    bind(&mut c, h.clone());
    assert!(matches!(
        c.read_validated(7, None, |_| None),
        Err(ManagedError::Admission(AdmissionError::TelemetryRequired))
    ));
    assert_eq!(w.load(Ordering::Relaxed), 0);
    assert!(c.claimed.contains(&7));
    assert_eq!(h.snapshot().unwrap().active, 0);
    drop(c);
    assert_eq!(s.join().unwrap(), 0);
}
#[test]
fn admitted_read_writes_one_frame_then_releases() {
    let (mut c, w, s) = setup(Some(Outcome::Value(9)));
    let h = host(true);
    bind(&mut c, h.clone());
    assert_eq!(
        c.read_validated(7, None, |_| None).unwrap(),
        Outcome::Value(9)
    );
    assert_eq!(w.load(Ordering::Relaxed), REQUEST_LEN);
    assert_eq!(h.snapshot().unwrap().active, 0);
    assert_eq!(s.join().unwrap(), 1);
}
#[test]
fn failed_transport_retains_reservation() {
    let (mut c, w, s) = setup(None);
    let h = host(true);
    bind(&mut c, h.clone());
    assert!(matches!(
        c.read_validated(7, None, |_| None),
        Err(ManagedError::Stream(_))
    ));
    assert_eq!(w.load(Ordering::Relaxed), REQUEST_LEN);
    assert_eq!(h.snapshot().unwrap().uncertain, 1);
    assert_eq!(s.join().unwrap(), 1);
}

#[test]
fn unbound_managed_read_must_never_write() {
    let (mut c, w, s) = setup(Some(Outcome::Value(9)));
    let result = c.read_validated(7, None, |_| None);
    let bytes = w.load(Ordering::Relaxed);
    drop(c);
    let frames = s.join().unwrap();
    assert_eq!(bytes, 0, "unbound managed connection transmitted a request");
    assert_eq!(frames, 0);
    assert!(result.is_err());
}

#[test]
fn same_physical_device_shared_owner_denies_second_expensive_read() {
    let (mut c, w, s) = setup(Some(Outcome::Value(9)));
    let h = host(true);
    let now = Instant::now();
    let target =
        AuthenticatedTarget::from_authenticated_parts([42; 32], [99; 32], [71; 32], [72; 32], 1)
            .unwrap();
    let op = OriginalOperation::from_authenticated_parts([8; 16], [9; 32]).unwrap();
    let binding = WorkBinding::new(target, op, now + Duration::from_secs(20));
    let demand = WorkDemand {
        local: Resources {
            work_units: 1,
            buffered_bytes: 512,
            expensive_ops: 1,
        },
        hub: Resources::default(),
        class: WorkClass {
            id: 1,
            mode: WorkMode::Expensive,
        },
    };
    let grant = match h.try_admit(binding, demand, now).unwrap() {
        Admission::Admitted(g) => g,
        _ => panic!("expected admission"),
    };
    bind(&mut c, h.clone());
    let result = c.read_validated(7, None, |_| None);
    assert!(matches!(
        result,
        Err(ManagedError::Admission(AdmissionError::Busy(_)))
    ));
    assert_eq!(w.load(Ordering::Relaxed), 0);
    assert_eq!(h.snapshot().unwrap().active, 1);
    grant
        .settle(Settlement::NotStarted, Instant::now())
        .unwrap();
    drop(c);
    assert_eq!(s.join().unwrap(), 0);
}

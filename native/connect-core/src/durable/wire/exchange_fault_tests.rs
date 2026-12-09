use super::*;
use crate::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use crate::durable::{Failpoint, FAILPOINT};
use crate::wire::{encode, Kind};
use crate::{Capability, PeerId, PROTOCOL};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const A: PeerId = [11; 32];
const B: PeerId = [12; 32];
static COUNT: AtomicU64 = AtomicU64::new(0);

struct Temp(PathBuf, u64, u64);
impl Temp {
    fn new() -> Self {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        for _ in 0..256 {
            let path = base.join(format!(
                "rdc-composition-fault-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let m = fs::symlink_metadata(&path).unwrap();
                    return Self(path, m.dev(), m.ino());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("private fixture directory: {e}"),
            }
        }
        panic!("no unique fixture directory");
    }
    fn snapshot(&self) -> Vec<u8> {
        fs::read(self.0.join("state")).unwrap()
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
fn profile(peer: PeerId) -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: peer,
        target: peer,
        mode: ConnectionMode::NativePeer,
        os_family: "fixture".into(),
        os_version: "1".into(),
        architecture: "portable".into(),
        device_family: "synthetic".into(),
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
fn open(s: &mut DurableCore, salt: u8) -> DurableSessionExchange {
    DurableSessionExchange::open(
        s,
        ChannelContext {
            initiator: A,
            responder: B,
            initiator_target: A,
            responder_target: B,
            binding: [salt; 32],
        },
        &SessionOffer {
            protocol: PROTOCOL,
            nonce: [salt + 40; 32],
            profile: profile(A),
        },
        &SessionOffer {
            protocol: PROTOCOL,
            nonce: [salt + 80; 32],
            profile: profile(B),
        },
        Direction::InitiatorToResponder,
    )
    .unwrap()
}
fn call(x: &DurableSessionExchange, s: &mut DurableCore, kind: Kind) -> Outcome {
    let request = x
        .session()
        .encode_request(
            Direction::InitiatorToResponder,
            &encode(A, B, [1; 16], kind),
        )
        .unwrap();
    let response = x.handle(s, &request).unwrap();
    x.session()
        .decode_response(Direction::InitiatorToResponder, &request, &response)
        .unwrap()
}
fn reservation_failure(
    point: Failpoint,
    expected_error: StoreError,
    expected_recovery: Outcome,
    grant: bool,
) {
    FAILPOINT.with(|slot| slot.set(None));
    let d = Temp::new();
    let mut s = DurableCore::create(&d.0, B, 8).unwrap();
    assert!(s.enroll(A).unwrap());
    if grant {
        assert!(s.grant(A, Capability::WriteFixture).unwrap());
    }
    let x = open(&mut s, 1);
    let request = x
        .session()
        .encode_request(
            Direction::InitiatorToResponder,
            &encode(A, B, [1; 16], Kind::Write(42)),
        )
        .unwrap();
    let before = d.snapshot();
    FAILPOINT.with(|slot| slot.set(Some(point)));
    assert_eq!(
        x.handle(&mut s, &request),
        Err(DurableExchangeError::Store(expected_error))
    );
    assert_eq!(s.value(), Err(StoreError::Poisoned));
    if point == Failpoint::BeforePublish {
        assert_eq!(d.snapshot(), before);
    } else {
        assert_ne!(d.snapshot(), before);
    }
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    if !grant {
        assert!(s.grant(A, Capability::WriteFixture).unwrap());
    }
    let fresh = open(&mut s, 2);
    let reopened = d.snapshot();
    assert_eq!(call(&fresh, &mut s, Kind::Recover), expected_recovery);
    assert_eq!(s.value().unwrap(), 0);
    if expected_recovery != Outcome::Unknown {
        assert_eq!(call(&fresh, &mut s, Kind::Write(42)), expected_recovery);
        assert_eq!(call(&fresh, &mut s, Kind::Recover), expected_recovery);
    }
    assert_eq!(d.snapshot(), reopened);
}
#[test]
fn before_reservation_publication_returns_io_without_fabricating_unknown_response() {
    reservation_failure(
        Failpoint::BeforePublish,
        StoreError::Io,
        Outcome::Unknown,
        true,
    );
}
#[test]
fn after_reservation_publication_returns_error_then_recovers_actual_uncertainty() {
    reservation_failure(
        Failpoint::AfterPublish,
        StoreError::Uncertain,
        Outcome::Uncertain,
        true,
    );
}
#[test]
fn failed_denial_publication_is_error_then_remains_denied_after_later_grant() {
    reservation_failure(
        Failpoint::AfterPublish,
        StoreError::Uncertain,
        Outcome::Denied,
        false,
    );
}

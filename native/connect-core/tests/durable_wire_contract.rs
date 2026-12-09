#![cfg(unix)]
//! Independent acceptance tests for the synthetic durable wire boundary.
use rdc_connect_core::durable::{
    wire::{DurableWireError, DurableWireSession},
    DurableCore, StoreError,
};
use rdc_connect_core::wire::{encode, Kind, WireError, FRAME_LEN};
use rdc_connect_core::{Action, Capability, Outcome, Request, Start, PROTOCOL};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const C: [u8; 32] = [3; 32];
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Temp(PathBuf, u64, u64);
impl Temp {
    fn new() -> Self {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        for _ in 0..256 {
            let p = base.join(format!(
                "rdc-durable-wire-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => {
                    let m = fs::symlink_metadata(&p).unwrap();
                    return Self(p, m.dev(), m.ino());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("private fixture directory: {e}"),
            }
        }
        panic!("no unique fixture directory");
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
fn id(n: u8) -> [u8; 16] {
    [n; 16]
}
fn op(n: u8, kind: Kind) -> [u8; FRAME_LEN] {
    encode(A, B, id(n), kind)
}
fn setup(dir: &Temp, capacity: usize) -> DurableCore {
    let mut s = DurableCore::create(&dir.0, B, capacity).unwrap();
    assert!(s.enroll(A).unwrap());
    assert!(s.grant(A, Capability::ReadFixture).unwrap());
    assert!(s.grant(A, Capability::WriteFixture).unwrap());
    s
}
fn session(s: &mut DurableCore) -> DurableWireSession {
    DurableWireSession::open(s, A, B, PROTOCOL)
        .unwrap()
        .unwrap()
}

#[test]
fn target_binding_and_no_automatic_enrollment() {
    let d = Temp::new();
    let mut s = setup(&d, 8);
    assert!(matches!(
        DurableWireSession::open(&mut s, C, B, PROTOCOL),
        Ok(Err(Outcome::Denied))
    ));
    assert!(matches!(
        DurableWireSession::open(&mut s, A, A, PROTOCOL),
        Ok(Err(Outcome::Denied))
    ));
    for _ in 0..65 {
        assert!(matches!(
            DurableWireSession::open(&mut s, A, C, PROTOCOL),
            Ok(Err(Outcome::Denied))
        ));
    }
    assert!(matches!(
        DurableWireSession::open(&mut s, A, B, PROTOCOL + 1),
        Ok(Err(Outcome::Unsupported))
    ));
    assert!(session(&mut s).close(&mut s).unwrap());
}
#[test]
fn persisted_receipt_and_denial_survive_reopen_without_repeating_effect() {
    let d = Temp::new();
    let mut s = setup(&d, 8);
    let w = session(&mut s);
    let first = op(1, Kind::Write(7));
    assert_eq!(w.handle(&mut s, &first), Ok(Outcome::Value(7)));
    assert_eq!(
        w.handle(&mut s, &op(2, Kind::Write(19))),
        Ok(Outcome::Value(19))
    );
    assert!(s.revoke(A, Capability::WriteFixture).unwrap());
    let denied = op(3, Kind::Write(99));
    assert_eq!(w.handle(&mut s, &denied), Ok(Outcome::Denied));
    assert!(w.close(&mut s).unwrap());
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    let w = session(&mut s);
    assert_eq!(w.handle(&mut s, &op(1, Kind::Recover)), Ok(Outcome::Denied));
    assert!(s.grant(A, Capability::WriteFixture).unwrap());
    assert_eq!(
        w.handle(&mut s, &op(1, Kind::Recover)),
        Ok(Outcome::Value(7))
    );
    assert_eq!(w.handle(&mut s, &first), Ok(Outcome::Value(7)));
    assert_eq!(w.handle(&mut s, &denied), Ok(Outcome::Denied));
    assert_eq!(
        w.handle(&mut s, &op(1, Kind::Write(101))),
        Ok(Outcome::Conflict)
    );
    assert_eq!(s.value().unwrap(), 19);
    assert_eq!(
        w.handle(&mut s, &op(4, Kind::Write(55))),
        Ok(Outcome::Value(55))
    );
}
#[test]
fn pending_reservation_never_dispatches_again_after_reopen() {
    let d = Temp::new();
    let mut s = setup(&d, 8);
    let frame = op(1, Kind::Write(42));
    let mut digest = [0; 32];
    digest.copy_from_slice(&frame[96..]);
    let raw = s.open_authenticated(A, PROTOCOL).unwrap().unwrap();
    let request = Request {
        id: id(1),
        action: Action::Write(42),
        digest,
    };
    assert!(matches!(s.begin(raw, request).unwrap(), Start::Dispatch(_)));
    drop(s);
    let mut s = DurableCore::open(&d.0, B).unwrap();
    let w = session(&mut s);
    assert_eq!(
        w.handle(&mut s, &op(1, Kind::Recover)),
        Ok(Outcome::Uncertain)
    );
    assert_eq!(w.handle(&mut s, &frame), Ok(Outcome::Uncertain));
    assert_eq!(s.value().unwrap(), 0);
}
#[test]
fn malformed_frames_never_enter_durable_journal() {
    let d = Temp::new();
    let mut s = setup(&d, 1);
    let w = session(&mut s);
    let before = fs::read(d.0.join("state")).unwrap();
    let frame = op(1, Kind::Write(77));
    let mut corrupt = frame;
    corrupt[95] ^= 1;
    assert_eq!(
        w.handle(&mut s, &frame[..127]),
        Err(DurableWireError::Wire(WireError::Length))
    );
    assert_eq!(
        w.handle(&mut s, &corrupt),
        Err(DurableWireError::Wire(WireError::Digest))
    );
    assert_eq!(
        w.handle(&mut s, &encode(C, B, id(1), Kind::Write(77))),
        Err(DurableWireError::Wire(WireError::Sender))
    );
    assert_eq!(
        w.handle(&mut s, &encode(A, C, id(1), Kind::Write(77))),
        Err(DurableWireError::Wire(WireError::Target))
    );
    assert_eq!(
        w.handle(&mut s, &op(1, Kind::Recover)),
        Ok(Outcome::Unknown)
    );
    assert_eq!(before, fs::read(d.0.join("state")).unwrap());
    assert_eq!(w.handle(&mut s, &frame), Ok(Outcome::Value(77)));
    assert_eq!(w.handle(&mut s, &op(2, Kind::Write(8))), Ok(Outcome::Full));
}
#[test]
fn replaced_store_never_falls_back_to_in_memory_success() {
    let d = Temp::new();
    let mut s = setup(&d, 8);
    let w = session(&mut s);
    assert_eq!(
        w.handle(&mut s, &op(1, Kind::Write(7))),
        Ok(Outcome::Value(7))
    );
    fs::write(d.0.join("state"), b"malformed synthetic fixture").unwrap();
    assert!(matches!(
        w.handle(&mut s, &op(1, Kind::Recover)),
        Err(DurableWireError::Store(_))
    ));
    assert_eq!(
        w.handle(&mut s, &op(2, Kind::Write(99))),
        Err(DurableWireError::Store(StoreError::Poisoned))
    );
    assert_eq!(s.value(), Err(StoreError::Poisoned));
    assert!(w.close(&mut s).is_err());
}
#[test]
fn stale_or_wrong_target_session_cannot_mutate_another_store() {
    let d = Temp::new();
    let other = Temp::new();
    let mut s = setup(&d, 8);
    let w = session(&mut s);
    let mut t = DurableCore::create(&other.0, C, 8).unwrap();
    assert!(t.enroll(A).unwrap());
    assert!(t.grant(A, Capability::WriteFixture).unwrap());
    assert_eq!(
        w.handle(&mut t, &op(1, Kind::Write(99))),
        Err(DurableWireError::Wire(WireError::Closed))
    );
    assert_eq!(t.value().unwrap(), 0);
    drop(s);
    let mut reopened = DurableCore::open(&d.0, B).unwrap();
    assert_eq!(
        w.handle(&mut reopened, &op(1, Kind::Write(99))),
        Ok(Outcome::Closed)
    );
    assert_eq!(reopened.value().unwrap(), 0);
}

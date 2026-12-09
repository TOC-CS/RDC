#![cfg(unix)]
//! Independent disposable durable-store acceptance.
use rdc_connect_core::durable::{DurableCore, StoreError};
use rdc_connect_core::{Action, Capability, Outcome, Request, Session, Start, PROTOCOL};
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const C: [u8; 32] = [3; 32];
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!("rdc-durable-fixture-{}-{n}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("private fixture directory: {e}"),
            }
        }
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn req(n: u8, action: Action) -> Request {
    Request {
        id: [n; 16],
        action,
        digest: [n.wrapping_add(30); 32],
    }
}
fn session(c: &mut DurableCore, peer: [u8; 32]) -> Session {
    c.open_authenticated(peer, PROTOCOL).unwrap().unwrap()
}
fn run(c: &mut DurableCore, s: Session, r: Request) -> Outcome {
    match c.begin(s, r).unwrap() {
        Start::Known(o) => o,
        Start::Dispatch(d) => c.complete(d).unwrap(),
    }
}
fn setup(dir: &Path, capacity: usize) -> (DurableCore, Session) {
    let mut c = DurableCore::create(dir, A, capacity).unwrap();
    assert!(c.enroll(B).unwrap());
    assert!(c.grant(B, Capability::ReadFixture).unwrap());
    let s = session(&mut c, B);
    (c, s)
}

#[test]
fn restart_retains_exact_denial_value_and_uncertain_reservation() {
    let f = Fixture::new();
    let (mut c, old) = setup(f.path(), 12);
    let denied = req(1, Action::Write(99));
    assert_eq!(run(&mut c, old, denied), Outcome::Denied);
    assert!(c.grant(B, Capability::WriteFixture).unwrap());
    let done = req(2, Action::Write(42));
    assert_eq!(run(&mut c, old, done), Outcome::Value(42));
    let pending = req(3, Action::Write(123));
    let abandoned = match c.begin(old, pending).unwrap() {
        Start::Dispatch(d) => d,
        _ => panic!("reservation expected"),
    };
    drop(c);
    let mut c = DurableCore::open(f.path(), A).unwrap();
    assert_eq!(c.recover(old, done.id).unwrap(), Outcome::Closed);
    let s = session(&mut c, B);
    assert_eq!(c.recover(s, denied.id).unwrap(), Outcome::Denied);
    assert_eq!(c.recover(s, done.id).unwrap(), Outcome::Value(42));
    assert_eq!(c.recover(s, pending.id).unwrap(), Outcome::Uncertain);
    assert!(matches!(
        c.begin(s, pending).unwrap(),
        Start::Known(Outcome::Uncertain)
    ));
    assert!(matches!(
        c.begin(s, req(2, Action::Write(13))).unwrap(),
        Start::Known(Outcome::Conflict)
    ));
    assert!(matches!(
        c.complete(abandoned).unwrap(),
        Outcome::Uncertain | Outcome::Closed
    ));
    assert_eq!(run(&mut c, s, denied), Outcome::Denied);
    assert_eq!(c.value().unwrap(), 42);
    assert_eq!(run(&mut c, s, req(4, Action::Write(7))), Outcome::Value(7));
    drop(c);
    let mut c = DurableCore::open(f.path(), A).unwrap();
    let s = session(&mut c, B);
    assert_eq!(c.value().unwrap(), 7);
    assert_eq!(c.recover(s, done.id).unwrap(), Outcome::Value(42));
    assert_eq!(c.recover(s, pending.id).unwrap(), Outcome::Uncertain);
}

#[test]
fn persisted_revocation_is_not_undone_by_regrant_or_restart() {
    let f = Fixture::new();
    let (mut c, s) = setup(f.path(), 8);
    assert!(c.enroll(C).unwrap());
    assert!(c.grant(B, Capability::WriteFixture).unwrap());
    let pending = req(1, Action::Write(99));
    assert!(matches!(c.begin(s, pending).unwrap(), Start::Dispatch(_)));
    assert!(c.revoke(B, Capability::WriteFixture).unwrap());
    drop(c);
    let mut c = DurableCore::open(f.path(), A).unwrap();
    let s = session(&mut c, B);
    assert_eq!(c.recover(s, pending.id).unwrap(), Outcome::Denied);
    let other = session(&mut c, C);
    assert_eq!(c.recover(other, pending.id).unwrap(), Outcome::Unknown);
    assert!(c.grant(B, Capability::WriteFixture).unwrap());
    assert_eq!(run(&mut c, s, pending), Outcome::Denied);
    assert_eq!(c.value().unwrap(), 0);
    drop(c);
    let mut c = DurableCore::open(f.path(), A).unwrap();
    let s = session(&mut c, B);
    assert_eq!(run(&mut c, s, pending), Outcome::Denied);
    assert_eq!(c.value().unwrap(), 0);
}

#[test]
fn second_writer_is_denied_and_lock_releases_on_drop() {
    let f = Fixture::new();
    let (c, _) = setup(f.path(), 8);
    assert!(matches!(
        DurableCore::open(f.path(), A),
        Err(StoreError::Busy)
    ));
    assert!(DurableCore::create(f.path(), A, 8).is_err());
    drop(c);
    assert!(DurableCore::open(f.path(), A).is_ok());
}

#[test]
fn opening_missing_or_wrong_target_never_resets_store() {
    let f = Fixture::new();
    assert!(DurableCore::open(f.path(), A).is_err());
    assert_eq!(fs::read_dir(f.path()).unwrap().count(), 0);
    let (mut c, s) = setup(f.path(), 8);
    assert!(c.grant(B, Capability::WriteFixture).unwrap());
    assert_eq!(run(&mut c, s, req(1, Action::Write(8))), Outcome::Value(8));
    drop(c);
    assert!(DurableCore::open(f.path(), C).is_err());
    let c = DurableCore::open(f.path(), A).unwrap();
    assert_eq!(c.value().unwrap(), 8);
}

#[test]
fn retained_capacity_is_not_reset_by_reopen() {
    let f = Fixture::new();
    let (mut c, s) = setup(f.path(), 1);
    let pending = req(1, Action::Read);
    assert!(matches!(c.begin(s, pending).unwrap(), Start::Dispatch(_)));
    drop(c);
    let mut c = DurableCore::open(f.path(), A).unwrap();
    let s = session(&mut c, B);
    assert_eq!(c.recover(s, pending.id).unwrap(), Outcome::Uncertain);
    assert!(matches!(
        c.begin(s, req(2, Action::Read)).unwrap(),
        Start::Known(Outcome::Full)
    ));
}

#[test]
fn nonprivate_or_symlink_directory_is_rejected() {
    let f = Fixture::new();
    let child = f.path().join("store");
    DirBuilder::new().mode(0o700).create(&child).unwrap();
    fs::set_permissions(&child, Permissions::from_mode(0o755)).unwrap();
    assert!(DurableCore::create(&child, A, 8).is_err());
    fs::set_permissions(&child, Permissions::from_mode(0o700)).unwrap();
    let alias = f.path().join("alias");
    symlink(&child, &alias).unwrap();
    assert!(DurableCore::create(&alias, A, 8).is_err());
    let c = DurableCore::create(&child, A, 8).unwrap();
    drop(c);
    assert!(DurableCore::open(&alias, A).is_err());
    assert!(DurableCore::open(&child, A).is_ok());
}

fn snapshot_file(dir: &Path) -> PathBuf {
    let matches: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let meta = fs::symlink_metadata(p).unwrap();
            meta.is_file() && fs::read(p).unwrap().starts_with(b"RDCCSNP1")
        })
        .collect();
    assert_eq!(matches.len(), 1, "exact fixture snapshot expected");
    matches.into_iter().next().unwrap()
}

#[test]
fn malformed_snapshot_fails_closed_without_reset() {
    let f = Fixture::new();
    let (c, _) = setup(f.path(), 8);
    drop(c);
    let path = snapshot_file(f.path());
    let original = fs::read(&path).unwrap();
    let corrupted = &original[..original.len() - 1];
    fs::write(&path, corrupted).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    assert_eq!(fs::read(&path).unwrap(), corrupted);
}

#[test]
fn oversized_snapshot_is_rejected_before_use() {
    let f = Fixture::new();
    let (c, _) = setup(f.path(), 8);
    drop(c);
    let path = snapshot_file(f.path());
    let oversized = vec![0u8; 512 * 1024 + 1];
    fs::write(&path, &oversized).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    assert_eq!(fs::read(&path).unwrap(), oversized);
}

#[test]
fn snapshot_link_and_mode_are_not_silently_accepted() {
    let f = Fixture::new();
    let (c, _) = setup(f.path(), 8);
    drop(c);
    let path = snapshot_file(f.path());
    let original = fs::read(&path).unwrap();
    let elsewhere = f.path().join("fixture-other");
    fs::rename(&path, &elsewhere).unwrap();
    symlink(&elsewhere, &path).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    assert_eq!(fs::read(&elsewhere).unwrap(), original);
    fs::remove_file(&path).unwrap();
    fs::rename(&elsewhere, &path).unwrap();
    fs::hard_link(&path, &elsewhere).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    fs::remove_file(&elsewhere).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
    assert!(DurableCore::open(f.path(), A).is_ok());
}

#[test]
fn external_fixture_replacement_is_detected_and_instance_poisoned() {
    let f = Fixture::new();
    let (mut c, s) = setup(f.path(), 8);
    let path = snapshot_file(f.path());
    let mut changed = fs::read(&path).unwrap();
    // Deliberate modification of our own synthetic store, outside the supported
    // single-writer protocol. Change the value without modifying its shape.
    changed[40..48].copy_from_slice(&10u64.to_le_bytes());
    fs::write(&path, &changed).unwrap();
    assert!(c.grant(B, Capability::WriteFixture).is_err());
    assert!(matches!(c.value(), Err(StoreError::Poisoned)));
    assert!(matches!(
        c.begin(s, req(4, Action::Read)),
        Err(StoreError::Poisoned)
    ));
    assert_eq!(fs::read(&path).unwrap(), changed);
}

#[test]
fn denied_digest_is_bound_after_reopen() {
    let f = Fixture::new();
    let (mut c, s) = setup(f.path(), 8);
    let denied = req(1, Action::Write(99));
    assert_eq!(run(&mut c, s, denied), Outcome::Denied);
    assert!(c.grant(B, Capability::WriteFixture).unwrap());
    drop(c);
    let mut c = DurableCore::open(f.path(), A).unwrap();
    let s = session(&mut c, B);
    let mut conflict = denied;
    conflict.digest = [9; 32];
    assert!(matches!(
        c.begin(s, conflict).unwrap(),
        Start::Known(Outcome::Conflict)
    ));
    assert_eq!(c.recover(s, denied.id).unwrap(), Outcome::Denied);
    assert_eq!(c.value().unwrap(), 0);
}

#[test]
fn read_only_recovery_rejects_replaced_snapshot() {
    let f = Fixture::new();
    let (mut c, s) = setup(f.path(), 8);
    let original = req(1, Action::Read);
    assert_eq!(run(&mut c, s, original), Outcome::Value(0));
    let path = snapshot_file(f.path());
    let mut changed = fs::read(&path).unwrap();
    changed[40..48].copy_from_slice(&10u64.to_le_bytes());
    fs::write(&path, &changed).unwrap();
    assert!(matches!(
        c.recover(s, original.id),
        Err(StoreError::Poisoned)
    ));
    assert!(matches!(c.value(), Err(StoreError::Poisoned)));
    assert_eq!(fs::read(&path).unwrap(), changed);
}

#[test]
fn lock_link_and_mode_are_not_silently_accepted() {
    let f = Fixture::new();
    let (c, _) = setup(f.path(), 8);
    drop(c);
    let path = f.path().join("lock");
    let original = fs::read(&path).unwrap();
    let state = snapshot_file(f.path());
    let retained = fs::read(&state).unwrap();
    let elsewhere = f.path().join("fixture-other-lock");
    fs::rename(&path, &elsewhere).unwrap();
    symlink(&elsewhere, &path).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    assert_eq!(fs::read(&elsewhere).unwrap(), original);
    fs::remove_file(&path).unwrap();
    fs::rename(&elsewhere, &path).unwrap();
    fs::hard_link(&path, &elsewhere).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    fs::remove_file(&elsewhere).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    assert!(DurableCore::open(f.path(), A).is_err());
    fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(&state).unwrap(), retained);
    assert!(DurableCore::open(f.path(), A).is_ok());
}

#[test]
fn replacement_of_held_fixture_lock_poisons_existing_instance() {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let f = Fixture::new();
    let (c, s) = setup(f.path(), 8);
    let lock = f.path().join("lock");
    let saved = f.path().join("fixture-owned-old-lock");
    let retained = fs::read(snapshot_file(f.path())).unwrap();
    // Simulate a same-owner change outside the supported writer protocol.
    // This tests detection, not protection from a malicious same-uid process.
    fs::rename(&lock, &saved).unwrap();
    let replacement = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&lock)
        .unwrap();
    drop(replacement);
    assert!(c.value().is_err());
    assert_eq!(c.recover(s, [1; 16]), Err(StoreError::Poisoned));
    fs::remove_file(&lock).unwrap();
    fs::rename(&saved, &lock).unwrap();
    assert_eq!(c.value(), Err(StoreError::Poisoned));
    assert_eq!(fs::read(snapshot_file(f.path())).unwrap(), retained);
    drop(c);
    assert!(DurableCore::open(f.path(), A).is_ok());
}

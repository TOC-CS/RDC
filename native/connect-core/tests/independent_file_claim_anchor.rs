#![cfg(unix)]
use rdc_connect_core::connection_manager::persistent::{
    AnchorError, ClaimAnchor, GroupClaimAnchor,
};
use rdc_connect_core::durable::{claim_anchor::FileClaimAnchor, DurableCore};
use rdc_connect_core::outbound_claims::ClaimCheckpoint;
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const A: [u8; 32] = [21; 32];
const B: [u8; 32] = [22; 32];
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!("rdc-anchor-native-{}-{n}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture directory: {e}"),
            }
        }
    }
    fn path(&self) -> &Path {
        &self.0
    }
    fn child(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        DirBuilder::new().mode(0o700).create(&p).unwrap();
        p
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn cp(count: u32, byte: u8) -> ClaimCheckpoint {
    ClaimCheckpoint {
        count,
        digest: [byte; 32],
    }
}

#[test]
fn explicit_provision_and_reopen_preserve_exact_checkpoint() {
    let core = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 8).unwrap();
    assert!(FileClaimAnchor::open(&store, external.path()).is_err());
    let mut anchor = FileClaimAnchor::provision_empty(&store, external.path()).unwrap();
    assert_eq!(anchor.load(A).unwrap(), ClaimCheckpoint::empty(A));
    assert!(anchor.load(B).is_err());
    let initial = ClaimCheckpoint::empty(A);
    anchor.compare_and_advance(A, initial, cp(1, 8)).unwrap();
    assert_eq!(anchor.load(A).unwrap(), cp(1, 8));
    assert_eq!(
        fs::metadata(external.path().join("state")).unwrap().len(),
        108
    );
    assert_eq!(
        fs::metadata(external.path().join("state"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
    assert!(FileClaimAnchor::open(&store, external.path()).is_err());
    drop(anchor);
    assert!(FileClaimAnchor::provision_empty(&store, external.path()).is_err());
    let mut reopened = FileClaimAnchor::open(&store, external.path()).unwrap();
    assert_eq!(reopened.load(A).unwrap(), cp(1, 8));
    reopened.matches_store(&store).unwrap();
}

#[test]
fn rejects_invalid_or_stale_advances_without_modification() {
    let core = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 8).unwrap();
    let mut anchor = FileClaimAnchor::provision_empty(&store, external.path()).unwrap();
    let initial = ClaimCheckpoint::empty(A);
    let before = fs::read(external.path().join("state")).unwrap();
    assert!(anchor.compare_and_advance(A, initial, cp(2, 8)).is_err());
    assert!(anchor.compare_and_advance(A, initial, cp(1, 0)).is_err());
    assert!(anchor.compare_and_advance(B, initial, cp(1, 8)).is_err());
    assert!(anchor.compare_and_advance(A, cp(0, 8), cp(1, 8)).is_err());
    assert_eq!(fs::read(external.path().join("state")).unwrap(), before);
    anchor.compare_and_advance(A, initial, cp(1, 8)).unwrap();
    let before = fs::read(external.path().join("state")).unwrap();
    assert!(matches!(
        anchor.compare_and_advance(A, initial, cp(1, 9)),
        Err(AnchorError::Conflict)
    ));
    assert_eq!(fs::read(external.path().join("state")).unwrap(), before);
    assert_eq!(anchor.load(A).unwrap(), cp(1, 8));
}

#[test]
fn refuses_alias_nested_nonprivate_and_wrong_owner_domains() {
    let parent = Fixture::new();
    let core = parent.child("core");
    let external = parent.child("external");
    let other = parent.child("other");
    let store = DurableCore::create(&core, A, 8).unwrap();
    let other_store = DurableCore::create(&other, B, 8).unwrap();
    let nested = core.join("nested");
    DirBuilder::new().mode(0o700).create(&nested).unwrap();
    assert!(FileClaimAnchor::provision_empty(&store, &core).is_err());
    assert!(FileClaimAnchor::provision_empty(&store, parent.path()).is_err());
    assert!(FileClaimAnchor::provision_empty(&store, &nested).is_err());
    let alias = parent.path().join("alias");
    symlink(&external, &alias).unwrap();
    assert!(FileClaimAnchor::provision_empty(&store, &alias).is_err());
    fs::set_permissions(&external, Permissions::from_mode(0o755)).unwrap();
    assert!(FileClaimAnchor::provision_empty(&store, &external).is_err());
    fs::set_permissions(&external, Permissions::from_mode(0o700)).unwrap();
    let mut anchor = FileClaimAnchor::provision_empty(&store, &external).unwrap();
    assert!(anchor.matches_store(&other_store).is_err());
    drop(anchor);
    assert!(FileClaimAnchor::open(&other_store, &external).is_err());
    let same_owner = parent.child("same-owner");
    let same_owner_store = DurableCore::create(&same_owner, A, 8).unwrap();
    let mut anchor = FileClaimAnchor::open(&store, &external).unwrap();
    assert!(anchor.matches_store(&same_owner_store).is_err());
}

#[test]
fn tamper_latches_and_reopen_rejects_corruption_and_hardlinks() {
    let core = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 8).unwrap();
    let mut anchor = FileClaimAnchor::provision_empty(&store, external.path()).unwrap();
    let p = external.path().join("state");
    let before = fs::read(&p).unwrap();
    let mut bad = before.clone();
    bad[45] ^= 1;
    fs::write(&p, &bad).unwrap();
    assert!(anchor.load(A).is_err());
    fs::write(&p, &before).unwrap();
    assert!(anchor.load(A).is_err());
    assert!(anchor
        .compare_and_advance(A, ClaimCheckpoint::empty(A), cp(1, 8))
        .is_err());
    drop(anchor);
    fs::write(&p, &bad).unwrap();
    assert!(FileClaimAnchor::open(&store, external.path()).is_err());
    fs::write(&p, &before).unwrap();
    let link = external.path().join("link");
    fs::hard_link(&p, &link).unwrap();
    assert!(FileClaimAnchor::open(&store, external.path()).is_err());
    fs::remove_file(link).unwrap();
    fs::set_permissions(&p, Permissions::from_mode(0o644)).unwrap();
    assert!(FileClaimAnchor::open(&store, external.path()).is_err());
    fs::set_permissions(&p, Permissions::from_mode(0o600)).unwrap();
    assert!(FileClaimAnchor::open(&store, external.path()).is_ok());
}

#[test]
fn child_checkpoint_writer() {
    let Some(core) = std::env::var_os("RDC_ANCHOR_CHILD_CORE") else {
        return;
    };
    let external = std::env::var_os("RDC_ANCHOR_CHILD_EXTERNAL").unwrap();
    let store = DurableCore::open(Path::new(&core), A).unwrap();
    if std::env::var_os("RDC_ANCHOR_CHILD_BLOCKED").is_some() {
        assert!(FileClaimAnchor::open(&store, Path::new(&external)).is_err());
        return;
    }
    let mut anchor = FileClaimAnchor::open(&store, Path::new(&external)).unwrap();
    if std::env::var_os("RDC_ANCHOR_CHILD_GROUP").is_some() {
        anchor
            .compare_and_advance_group(A, ClaimCheckpoint::empty(A), cp(16, 9), 16)
            .unwrap();
    } else {
        anchor
            .compare_and_advance(A, ClaimCheckpoint::empty(A), cp(1, 9))
            .unwrap();
    }
    // Actual abrupt exit after durable acknowledgement, bypass destructors.
    std::process::exit(0);
}

#[test]
fn actual_child_exit_preserves_anchor_and_refuses_stale_expected() {
    let core = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 8).unwrap();
    drop(FileClaimAnchor::provision_empty(&store, external.path()).unwrap());
    drop(store);
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_checkpoint_writer"])
        .env("RDC_ANCHOR_CHILD_CORE", core.path())
        .env("RDC_ANCHOR_CHILD_EXTERNAL", external.path())
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    let store = DurableCore::open(core.path(), A).unwrap();
    let mut anchor = FileClaimAnchor::open(&store, external.path()).unwrap();
    assert_eq!(anchor.load(A).unwrap(), cp(1, 9));
    assert!(matches!(
        anchor.compare_and_advance(A, ClaimCheckpoint::empty(A), cp(1, 10)),
        Err(AnchorError::Conflict)
    ));
}

#[test]
fn actual_competing_process_cannot_open_held_anchor() {
    let core = Fixture::new();
    let alternative = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 8).unwrap();
    drop(DurableCore::create(alternative.path(), A, 8).unwrap());
    let mut anchor = FileClaimAnchor::provision_empty(&store, external.path()).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_checkpoint_writer"])
        .env("RDC_ANCHOR_CHILD_CORE", alternative.path())
        .env("RDC_ANCHOR_CHILD_EXTERNAL", external.path())
        .env("RDC_ANCHOR_CHILD_BLOCKED", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(anchor.load(A).unwrap(), ClaimCheckpoint::empty(A));
}

#[test]
fn missing_state_or_replaced_lock_never_auto_repairs() {
    let core = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 8).unwrap();
    let mut anchor = FileClaimAnchor::provision_empty(&store, external.path()).unwrap();
    let lock = external.path().join("lock");
    fs::rename(&lock, external.path().join("old-lock")).unwrap();
    let replacement = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&lock)
        .unwrap();
    replacement
        .set_permissions(Permissions::from_mode(0o600))
        .unwrap();
    assert!(anchor.load(A).is_err());
    drop(anchor);
    fs::remove_file(external.path().join("state")).unwrap();
    assert!(FileClaimAnchor::open(&store, external.path()).is_err());
    assert!(FileClaimAnchor::provision_empty(&store, external.path()).is_err());
    assert!(!external.path().join("state").exists());
}

#[test]
fn actual_group_child_exit_preserves_atomic_record_and_rejects_stale_writer() {
    let core = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 32).unwrap();
    drop(FileClaimAnchor::provision_empty(&store, external.path()).unwrap());
    drop(store);
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_checkpoint_writer"])
        .env("RDC_ANCHOR_CHILD_CORE", core.path())
        .env("RDC_ANCHOR_CHILD_EXTERNAL", external.path())
        .env("RDC_ANCHOR_CHILD_GROUP", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    let store = DurableCore::open(core.path(), A).unwrap();
    let mut anchor = FileClaimAnchor::open(&store, external.path()).unwrap();
    assert_eq!(anchor.load(A).unwrap(), cp(16, 9));
    let before = fs::read(external.path().join("state")).unwrap();
    assert_eq!(
        anchor.compare_and_advance_group(A, ClaimCheckpoint::empty(A), cp(16, 10), 16),
        Err(AnchorError::Conflict)
    );
    assert_eq!(fs::read(external.path().join("state")).unwrap(), before);
    anchor
        .compare_and_advance(A, cp(16, 9), cp(17, 11))
        .unwrap();
    assert_eq!(anchor.load(A).unwrap(), cp(17, 11));
}

#[test]
fn actual_group_writer_excluded_while_owner_holds_lock() {
    let core = Fixture::new();
    let alternative = Fixture::new();
    let external = Fixture::new();
    let store = DurableCore::create(core.path(), A, 32).unwrap();
    drop(DurableCore::create(alternative.path(), A, 32).unwrap());
    let mut anchor = FileClaimAnchor::provision_empty(&store, external.path()).unwrap();
    let before = fs::read(external.path().join("state")).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_checkpoint_writer"])
        .env("RDC_ANCHOR_CHILD_CORE", alternative.path())
        .env("RDC_ANCHOR_CHILD_EXTERNAL", external.path())
        .env("RDC_ANCHOR_CHILD_GROUP", "1")
        .env("RDC_ANCHOR_CHILD_BLOCKED", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(fs::read(external.path().join("state")).unwrap(), before);
    anchor
        .compare_and_advance_group(A, ClaimCheckpoint::empty(A), cp(16, 9), 16)
        .unwrap();
    assert_eq!(anchor.load(A).unwrap(), cp(16, 9));
}

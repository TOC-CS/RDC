#![cfg(unix)]
//! Subprocess crash and native inheritance qualification in a dedicated
//! executable. Ordinary parallel Core unit tests never launch this child.
#[cfg(target_os = "macos")]
use rdc_connect_core::durable::StoreError;
use rdc_connect_core::{
    durable::fixture_receipts::{
        mirrored::{MirrorError, MirroredJournal},
        Error, Journal, Receipt,
    },
    PeerId,
};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(1);
const OWNER: PeerId = [1; 32];
const BIND: [u8; 32] = [2; 32];
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "rdc-mirror-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        for name in ["primary", "witness"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(root.join(name))
                .unwrap();
        }
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn provision(root: &Path) -> MirroredJournal {
    MirroredJournal::new(
        Journal::provision(&root.join("primary"), OWNER, 8).unwrap(),
        Journal::provision(&root.join("witness"), OWNER, 8).unwrap(),
    )
    .unwrap()
}
fn reopen(root: &Path) -> Result<MirroredJournal, MirrorError> {
    MirroredJournal::new(
        Journal::open(&root.join("primary"), OWNER)?,
        Journal::open(&root.join("witness"), OWNER)?,
    )
}

// Explicit single-test diagnostic. Child performs only async-signal-safe
// libc calls. No production or actual device effects.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "explicit native lock inheritance diagnostic"]
fn mirrored_inherited_lock_distinguishes_busy_from_divergence() {
    let t = Temp::new();
    drop(provision(&t.0));
    let mut primary = Journal::open(&t.0.join("primary"), OWNER).unwrap();
    primary.reserve(1, BIND).unwrap();
    let mut pipe = [0; 2];
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            libc::close(pipe[1]);
            libc::alarm(5);
            let mut byte = 0u8;
            let count = libc::read(pipe[0], (&mut byte as *mut u8).cast(), 1);
            libc::_exit(if count == 1 { 0 } else { 1 });
        }
    }
    if pid < 0 {
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }
        panic!("fork failed");
    }
    unsafe {
        libc::close(pipe[0]);
    }
    drop(primary);
    let during = reopen(&t.0);
    let byte = 1u8;
    let sent = unsafe { libc::write(pipe[1], (&byte as *const u8).cast(), 1) };
    unsafe {
        libc::close(pipe[1]);
    }
    let mut status = 0;
    let reaped = unsafe { libc::waitpid(pid, &mut status, 0) };
    assert_eq!(sent, 1);
    assert_eq!(reaped, pid);
    assert_eq!(status, 0);
    match during {
        Err(MirrorError::Journal(Error::Store(StoreError::Busy))) => {
            println!("FC5_INHERITED_LOCK_WOULD_BLOCK");
        }
        Err(error) => panic!("expected inherited lock Busy, got {error:?}"),
        Ok(_) => panic!("lock incorrectly admitted while inherited"),
    }
    match reopen(&t.0) {
        Err(MirrorError::Diverged) => println!("FC5_AFTER_CHILD_EXIT_DIVERGENCE"),
        Err(error) => panic!("expected divergence after child exit, got {error:?}"),
        Ok(_) => panic!("divergent histories reopened"),
    }
}

// Spawn only this exact ignored fixture test in a new test process.
// Exit deliberately without destructors after a synced disposable effect.
#[test]
#[ignore = "child process fixture only"]
fn mirror_child_abrupt_exit() {
    let Some(root) = std::env::var_os("RDC_MIRROR_TEST_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let mut pair = reopen(&root).unwrap();
    pair.reserve(1, BIND).unwrap();
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join("effect"))
        .unwrap();
    f.write_all(b"one fixture effect").unwrap();
    f.sync_all().unwrap();
    fs::File::open(&root).unwrap().sync_all().unwrap();
    if std::env::var_os("RDC_MIRROR_TEST_CONFIRMED").is_some() {
        pair.finish(1, BIND, Receipt::Confirmed(42)).unwrap();
    }
    std::process::exit(73);
}
#[test]
fn mirrored_abrupt_process_exit_preserves_pending_and_confirmed() {
    for confirmed in [false, true] {
        let t = Temp::new();
        drop(provision(&t.0));
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "mirror_child_abrupt_exit",
                "--ignored",
                "--test-threads=1",
            ])
            .env("RDC_MIRROR_TEST_ROOT", &t.0)
            .env_remove("RDC_MIRROR_TEST_CONFIRMED");
        if confirmed {
            command.env("RDC_MIRROR_TEST_CONFIRMED", "1");
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(73), "{:?}", output);
        assert_eq!(fs::read(t.0.join("effect")).unwrap(), b"one fixture effect");
        let mut pair = reopen(&t.0).unwrap();
        let expected = if confirmed {
            Receipt::Confirmed(42)
        } else {
            Receipt::Pending
        };
        assert_eq!(pair.receipt(1).unwrap().unwrap().receipt, expected);
        assert_eq!(
            pair.reserve(1, BIND),
            Err(MirrorError::Journal(Error::Duplicate))
        );
        if confirmed {
            pair.reserve(2, BIND).unwrap();
            pair.finish(2, BIND, Receipt::Confirmed(43)).unwrap();
        } else {
            assert_eq!(
                pair.finish(1, BIND, Receipt::Confirmed(42)),
                Err(MirrorError::Journal(Error::NotPending))
            );
            assert_eq!(
                pair.reserve(2, BIND),
                Err(MirrorError::Journal(Error::Unresolved))
            );
        }
    }
}

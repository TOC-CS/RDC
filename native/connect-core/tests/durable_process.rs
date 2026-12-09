#![cfg(unix)]
//! Actual process restart gate for a private disposable synthetic fixture.
use rdc_connect_core::durable::{DurableCore, StoreError};
use rdc_connect_core::{Action, Capability, Outcome, Request, Start, PROTOCOL};
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
fn req(id: u8, value: u64) -> Request {
    Request {
        id: [id; 16],
        action: Action::Write(value),
        digest: [id; 32],
    }
}
fn run(c: &mut DurableCore, s: rdc_connect_core::Session, r: Request) -> Outcome {
    match c.begin(s, r).unwrap() {
        Start::Known(o) => o,
        Start::Dispatch(d) => c.complete(d).unwrap(),
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        for i in 0..1000 {
            let path = parent.join(format!("rdc-process-fixture-{}-{i}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture directory: {e}"),
            }
        }
        panic!("no unique fixture path")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn fixture_child_entry() {
    // Ordinary test discovery cannot launch the fixture action.
    let Ok(mode) = std::env::var("RDC_DURABLE_TEST_CHILD") else {
        return;
    };
    let path = PathBuf::from(std::env::var_os("RDC_DURABLE_TEST_DIR").unwrap());
    assert!(path.is_absolute());
    assert_eq!(path.canonicalize().unwrap(), path);
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("rdc-process-fixture-"));
    assert_eq!(
        path.parent().unwrap(),
        std::env::temp_dir().canonicalize().unwrap()
    );
    let mut c = DurableCore::open(&path, A).unwrap();
    let s = c.open_authenticated(B, PROTOCOL).unwrap().unwrap();
    match mode.as_str() {
        "pending" => assert!(matches!(
            c.begin(s, req(1, 41)).unwrap(),
            Start::Dispatch(_)
        )),
        "completed" => assert_eq!(run(&mut c, s, req(2, 42)), Outcome::Value(42)),
        _ => panic!("unexpected fixture phase"),
    }
    println!("RDC_FIXTURE_COMMITTED_{mode}");
    io::stdout().flush().unwrap();
    // Parent owns the Child handle and terminates it after the exact handshake.
    // This block also keeps the exclusive file lock alive.
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    drop(c);
}

fn child_at_barrier(path: &Path, mode: &str) -> OwnedChild {
    let mut child = OwnedChild(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "fixture_child_entry",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("RDC_DURABLE_TEST_CHILD", mode)
            .env("RDC_DURABLE_TEST_DIR", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let output = child.0.stdout.take().unwrap();
    let marker = format!("RDC_FIXTURE_COMMITTED_{mode}");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            match line {
                Ok(l) if l.trim() == marker || l.trim().ends_with(&format!("... {marker}")) => {
                    let _ = tx.send(true);
                    return;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = tx.send(false);
    });
    assert!(rx.recv_timeout(Duration::from_secs(20)).unwrap());
    child
}
fn terminate(mut child: OwnedChild) {
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
}

#[test]
fn actual_child_death_preserves_reservation_and_completed_receipt() {
    let f = Fixture::new();
    let mut c = DurableCore::create(&f.0, A, 8).unwrap();
    assert!(c.enroll(B).unwrap());
    assert!(c.grant(B, Capability::WriteFixture).unwrap());
    drop(c);

    let pending = child_at_barrier(&f.0, "pending");
    assert!(matches!(DurableCore::open(&f.0, A), Err(StoreError::Busy)));
    terminate(pending);
    let mut c = DurableCore::open(&f.0, A).unwrap();
    let s = c.open_authenticated(B, PROTOCOL).unwrap().unwrap();
    assert_eq!(c.recover(s, req(1, 41).id).unwrap(), Outcome::Uncertain);
    assert!(matches!(
        c.begin(s, req(1, 41)).unwrap(),
        Start::Known(Outcome::Uncertain)
    ));
    assert_eq!(c.value().unwrap(), 0);
    drop(c);

    let completed = child_at_barrier(&f.0, "completed");
    assert!(matches!(DurableCore::open(&f.0, A), Err(StoreError::Busy)));
    terminate(completed);
    let mut c = DurableCore::open(&f.0, A).unwrap();
    let s = c.open_authenticated(B, PROTOCOL).unwrap().unwrap();
    assert_eq!(c.value().unwrap(), 42);
    assert_eq!(c.recover(s, req(2, 42).id).unwrap(), Outcome::Value(42));
    assert!(matches!(
        c.begin(s, req(2, 42)).unwrap(),
        Start::Known(Outcome::Value(42))
    ));
    assert!(matches!(
        c.begin(s, req(2, 999)).unwrap(),
        Start::Known(Outcome::Conflict)
    ));
    assert_eq!(run(&mut c, s, req(3, 7)), Outcome::Value(7));
    assert_eq!(c.recover(s, req(2, 42).id).unwrap(), Outcome::Value(42));
    assert_eq!(c.recover(s, req(1, 41).id).unwrap(), Outcome::Uncertain);
    assert_eq!(c.value().unwrap(), 7);
}

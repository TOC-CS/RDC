mod db;
mod group;
mod guarded;
mod input;
mod port;

use rdc_terminal_capture::durable::DurablePort;
use rdc_terminal_capture::durable::{Completion, Execution, Gate, Receipt};
use std::env;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();

    if args.len() == 1 && args[0].as_os_str() == OsStr::new("--group-anchor") {
        group::anchor()?;
        return Ok(());
    }
    if !(2..=3).contains(&args.len()) {
        return Err("usage: STATE_DIR JOB_UUID [NOTICE_FD]".into());
    }

    if let Some(raw_fd) = args.get(2) {
        let fd = raw_fd.to_str().ok_or("invalid notice fd")?.parse::<i32>()?;
        if fd < 3 {
            return Err("invalid notice fd".into());
        }
        set_cloexec(fd)?;
    }

    let state_dir = PathBuf::from(args[0].as_os_str());
    let uuid = args[1].to_str().ok_or("job uuid must be UTF-8")?;

    // SAFETY: getuid takes no arguments.
    let uid = unsafe { libc::getuid() };
    secure_path(&state_dir, true, uid)?;
    secure_path(&state_dir.join("jobs"), true, uid)?;
    secure_path(&state_dir.join("rdc.sqlite3"), false, uid)?;

    let standby = uuid == "--standby" && args.len() == 2;
    let mut assigned = String::new();
    let mut prepared = None;
    let mut standby_db = None;
    let uuid = if standby {
        let metadata = std::fs::symlink_metadata(state_dir.join("rdc.sqlite3"))?;
        let identity = (metadata.dev(), metadata.ino());
        standby_db = Some((db::open(&state_dir)?, identity));
        prepared = Some(group::Group::start()?);
        io::stdout().write_all(b"R")?;
        io::stdout().flush()?;
        io::stdin().take(37).read_to_string(&mut assigned)?;
        if assigned.is_empty() {
            return Ok(());
        }
        assigned.as_str()
    } else {
        uuid
    };
    if !valid_uuid(uuid) {
        return Err("invalid job uuid".into());
    }
    if standby {
        let log = OpenOptions::new()
            .append(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(state_dir.join("jobs").join(format!("{uuid}.worker.log")))?;
        let meta = log.metadata()?;
        if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
            return Err("unsafe job log".into());
        }
        // SAFETY: log remains open during duplication onto the standard error descriptor.
        if unsafe { libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    let (tx, rx) = mpsc::channel();
    let (claim_conn, standby_identity) = match standby_db {
        Some((conn, identity)) => (conn, Some(identity)),
        None => (db::open(&state_dir)?, None),
    };
    if let Some((dev, ino)) = standby_identity {
        let metadata = std::fs::symlink_metadata(state_dir.join("rdc.sqlite3"))?;
        if (metadata.dev(), metadata.ino()) != (dev, ino) {
            return Err("database changed after standby preopen".into());
        }
    }
    let (mut db, fence, claim) = match db::claim(claim_conn, uuid, tx)? {
        Some(claimed) => claimed,
        None => return Ok(()),
    };

    let (mut file, group, command) =
        match prepare(&state_dir, uuid, &claim.argv, &claim.cwd, prepared) {
            Ok(parts) => parts,
            Err(error) => {
                db.interrupt(&fence, "setup failed");
                return Err(error);
            }
        };

    let mut guarded = guarded::Guarded { db: &mut db, group };
    let executed = rdc_terminal_capture::durable::execute_claimed(
        &mut guarded,
        &fence,
        command,
        rdc_terminal_capture::lifecycle::RunOptions {
            timeout: claim.timeout,
            drain_grace: Duration::from_millis(250),
            reap_grace: Duration::from_secs(2),
            max_retained: claim.limit,
        },
        rx,
        &AtomicBool::new(false),
        &mut file,
    );
    drop(guarded);

    match executed {
        Execution::Finalized(_) | Execution::FinalizedBeforeDispatch(_) => {
            // SQLite is authoritative. A lost hint must never change the outcome.
            if standby {
                let mut stdout = io::stdout().lock();
                let _ = stdout.write_all(b"D").and_then(|_| stdout.flush());
            }
            Ok(())
        }
        Execution::NotStarted(Gate::Cancelled) => {
            let completion = Completion::BeforeDispatch(
                rdc_terminal_capture::lifecycle::PreDispatchError::CancelledBeforeStart,
            );
            let receipt = DurablePort::finish(&mut db, &fence, completion);
            if matches!(receipt, Receipt::Applied) {
                Ok(())
            } else {
                db.interrupt(&fence, "cancellation completion was not applied");
                Err("cancellation completion was not applied".into())
            }
        }
        Execution::Recovery { outcome, .. } => {
            if let Some(mut outcome) = outcome {
                if let Some(mut child) = outcome.unresolved_child.take() {
                    for _ in 0..200 {
                        match child.try_wait() {
                            Ok(Some(_)) | Err(_) => break,
                            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                        }
                    }
                }
            }
            db.interrupt(&fence, "recovery outcome uncertain");
            Ok(())
        }
        _ => {
            db.interrupt(&fence, "execution outcome uncertain");
            Ok(())
        }
    }
}

fn prepare(
    state_dir: &Path,
    uuid: &str,
    argv: &[String],
    cwd: &Path,
    prepared: Option<group::Group>,
) -> Result<(File, group::Group, Command), Box<dyn Error>> {
    let program = argv.first().ok_or("empty argv")?;
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(state_dir.join("jobs").join(format!("{uuid}.output")))?;
    let group = match prepared {
        Some(g) => g,
        None => group::Group::start()?,
    };
    let mut command = Command::new(program.as_str());
    command.args(argv.iter().skip(1)).current_dir(cwd);
    command.process_group(group.id() as i32);
    Ok((file, group, command))
}

fn set_cloexec(fd: i32) -> io::Result<()> {
    // SAFETY: F_GETFD and F_SETFD take an integer descriptor and no pointers.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn secure_path(path: &Path, directory: bool, uid: u32) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let kind = metadata.file_type();
    let valid_kind = if directory {
        kind.is_dir()
    } else {
        kind.is_file()
    };
    if !valid_kind || kind.is_symlink() || metadata.uid() != uid || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe state path",
        ));
    }
    Ok(())
}

fn valid_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                matches!(byte, b'0'..=b'9' | b'a'..=b'f')
            }
        })
}

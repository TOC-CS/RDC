//! Fixed synthetic child for native lifecycle qualification. Never accepts a command.
#![forbid(unsafe_code)]
#[cfg(unix)]
mod fixture {
    use std::io::{self, Read, Write};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::Duration;

    pub fn run() -> io::Result<()> {
        let args: Vec<_> = std::env::args().collect();
        if args.len() != 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture mode required",
            ));
        }
        match args[1].as_str() {
            "merged" => {
                io::stdout().write_all(b"STDOUT\n")?;
                io::stdout().flush()?;
                io::stderr().write_all(b"STDERR\n")?;
                io::stderr().flush()?;
            }
            "echo-input" => {
                let mut input = Vec::new();
                io::stdin().take(262_145).read_to_end(&mut input)?;
                if input.len() > 262_144 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "fixture input too large",
                    ));
                }
                io::stdout().write_all(&input)?;
            }
            "blocked-input" => {
                // Never consume input. The supervisor must remain cancellable.
                thread::sleep(Duration::from_secs(2));
            }
            "long" => {
                io::stdout().write_all(b"STARTED\n")?;
                io::stdout().flush()?;
                thread::sleep(Duration::from_secs(2));
            }
            "nonzero" => {
                io::stderr().write_all(b"EXIT-7\n")?;
                std::process::exit(7);
            }
            "large" => {
                let block = [b'X'; 8192];
                let mut out = io::stdout().lock();
                for _ in 0..129 {
                    out.write_all(&block)?;
                }
                out.flush()?;
            }
            "eof-first" => {
                // Replace this same owned process, with output sockets closed.
                // No shell evaluation or arbitrary executable.
                use std::os::unix::process::CommandExt;
                return Err(Command::new("/bin/sleep")
                    .arg("0.15")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .exec());
            }
            "inherited-output" => {
                // Deliberately retain output in a short-lived synthetic descendant.
                // No group signaling or unsafe PID lookup.
                let _owned_fixture = Command::new("/bin/sleep")
                    .arg("0.4")
                    .stdin(Stdio::null())
                    .stdout(Stdio::inherit())
                    .stderr(Stdio::inherit())
                    .spawn()?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unknown fixture mode",
                ))
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    fixture::run()
}

#[cfg(not(unix))]
fn main() {
    std::process::exit(2);
}

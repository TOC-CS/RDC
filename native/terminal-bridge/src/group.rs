use std::io::{self, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStdin, Command, Stdio};

pub struct Group {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Group {
    pub fn start() -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--group-anchor")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take();
        stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("missing anchor pipe"))?
            .write_all(b"rdc-anchor-v1")?;
        let mut stdout = child.stdout.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "group anchor stdout unavailable")
        })?;
        let mut ready = [0u8; 1];
        if let Err(error) = stdout.read_exact(&mut ready) {
            drop(stdin);
            let _ = child.wait();
            return Err(error);
        }
        Ok(Self { child, stdin })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn close(&mut self) -> io::Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        if status.signal() == Some(libc::SIGKILL) {
            Ok(())
        } else {
            Err(io::Error::other("group anchor was not killed by SIGKILL"))
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub fn anchor() -> io::Result<()> {
    // Safety: getpid and getpgrp have no preconditions.
    let pid = unsafe { libc::getpid() };
    let pgrp = unsafe { libc::getpgrp() };
    if pid <= 1 || pgrp != pid {
        return Err(io::Error::other("invalid group anchor process group"));
    }

    // Only arm after the private parent handshake. A stray CLI invocation must be harmless.
    use std::io::IsTerminal;
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        return Err(io::Error::other("private pipes required"));
    }
    let mut hello = [0u8; 13];
    io::stdin().read_exact(&mut hello)?;
    if &hello != b"rdc-anchor-v1" {
        return Err(io::Error::other("invalid anchor handshake"));
    }
    let mut stdout = io::stdout();
    stdout.write_all(&[0])?;
    stdout.flush()?;

    let mut stdin = io::stdin();
    let mut buf = [0u8; 64];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }

    // Safety: PID 0 signals only this anchor's verified process group, including itself.
    if unsafe { libc::kill(0, libc::SIGKILL) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

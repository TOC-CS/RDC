//! Owned blocking socket transport with one absolute success deadline.
//!
//! This adapter does not authenticate or encrypt. Use a dedicated, exclusively
//! owned blocking socket (no aliases modifying its mode or timeouts). The
//! deadline is never extended by partial I/O or interrupted system calls.
//! Kernel scheduling and timeout granularity can delay return; a late result
//! is rejected. After any terminal I/O error or EOF, drop the adapter and
//! discard its protocol context. Bytes may already have been sent or consumed:
//! a failed operation is not evidence of zero remote effect.

use std::io::{self, Read, Write};
use std::net::TcpStream;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

enum Socket {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

/// A single deadline for an exclusively owned blocking socket.
///
/// The socket is deliberately not exposed. A failed stream cannot be reset or
/// unwrapped. An upper layer with buffered I/O must also check the deadline
/// after its complete protocol operation, before accepting success.
pub struct DeadlineStream {
    socket: Socket,
    deadline: Instant,
    operation_deadline: Option<Instant>,
    poisoned: bool,
}

impl DeadlineStream {
    /// Takes ownership of a connected, blocking TCP socket.
    pub fn from_tcp(socket: TcpStream, deadline: Instant) -> Self {
        Self {
            socket: Socket::Tcp(socket),
            deadline,
            operation_deadline: None,
            poisoned: false,
        }
    }

    /// Takes ownership of a connected, blocking Unix-domain socket.
    #[cfg(unix)]
    pub fn from_unix(socket: UnixStream, deadline: Instant) -> Self {
        Self {
            socket: Socket::Unix(socket),
            deadline,
            operation_deadline: None,
            poisoned: false,
        }
    }

    /// Returns whether an observed terminal failure has retired this stream.
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// Checks the same immutable deadline, including after buffered protocol I/O.
    pub fn check_deadline(&mut self) -> io::Result<()> {
        self.remaining().map(|_| ())
    }

    /// Temporarily cap all I/O by an additional absolute deadline.
    /// Nested operations are refused; a cap cannot renew the session.
    pub fn begin_operation(&mut self, deadline: Instant) -> io::Result<()> {
        self.check_deadline()?;
        if self.operation_deadline.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.operation_deadline = Some(deadline.min(self.deadline));
        self.check_deadline()
    }

    /// Clear the operation cap only on timely success. A timed-out or
    /// poisoned stream is irreversibly retired, never renewed.
    pub fn finish_operation(&mut self) -> io::Result<()> {
        if self.operation_deadline.is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.check_deadline()?;
        self.operation_deadline = None;
        Ok(())
    }

    fn remaining(&mut self) -> io::Result<Duration> {
        if self.poisoned {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let effective = self
            .operation_deadline
            .unwrap_or(self.deadline)
            .min(self.deadline);
        match effective.checked_duration_since(Instant::now()) {
            Some(remaining) if !remaining.is_zero() => Ok(remaining),
            _ => {
                self.poisoned = true;
                Err(io::ErrorKind::TimedOut.into())
            }
        }
    }

    fn arm(&mut self, reading: bool) -> io::Result<()> {
        let timeout = Some(self.remaining()?);
        let result = match &self.socket {
            Socket::Tcp(socket) => {
                if reading {
                    socket.set_read_timeout(timeout)
                } else {
                    socket.set_write_timeout(timeout)
                }
            }
            #[cfg(unix)]
            Socket::Unix(socket) => {
                if reading {
                    socket.set_read_timeout(timeout)
                } else {
                    socket.set_write_timeout(timeout)
                }
            }
        };
        if let Err(error) = result {
            self.poisoned = true;
            return Err(error);
        }
        self.check_deadline()
    }

    fn finish<T>(&mut self, result: io::Result<T>) -> io::Result<T> {
        // A system call may complete or make partial progress after the
        // deadline. Never report that late result as successful.
        self.check_deadline()?;
        match result {
            Ok(value) => Ok(value),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
            Err(error) => {
                self.poisoned = true;
                // Unix socket timeout commonly reports WouldBlock; this
                // adapter requires blocking sockets and treats it as terminal.
                if error.kind() == io::ErrorKind::WouldBlock {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Err(error)
                }
            }
        }
    }
}

impl Read for DeadlineStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check_deadline()?;
        if buf.is_empty() {
            return Ok(0);
        }
        self.arm(true)?;
        let result = match &mut self.socket {
            Socket::Tcp(socket) => socket.read(buf),
            #[cfg(unix)]
            Socket::Unix(socket) => socket.read(buf),
        };
        let count = self.finish(result)?;
        if count == 0 {
            self.poisoned = true;
        }
        Ok(count)
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check_deadline()?;
        if buf.is_empty() {
            return Ok(0);
        }
        self.arm(false)?;
        let result = match &mut self.socket {
            Socket::Tcp(socket) => socket.write(buf),
            #[cfg(unix)]
            Socket::Unix(socket) => socket.write(buf),
        };
        let count = self.finish(result)?;
        if count == 0 {
            self.poisoned = true;
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.arm(false)?;
        let result = match &mut self.socket {
            Socket::Tcp(socket) => socket.flush(),
            #[cfg(unix)]
            Socket::Unix(socket) => socket.flush(),
        };
        self.finish(result)
    }
}

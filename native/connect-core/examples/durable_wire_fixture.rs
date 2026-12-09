//! Disposable durable-wire fixture. No real device operations or network listener.
#[cfg(unix)]
mod fixture {
    use rdc_connect_core::durable::{
        wire::{DurableWireError, DurableWireSession},
        DurableCore, StoreError,
    };
    use rdc_connect_core::wire::FRAME_LEN;
    use rdc_connect_core::{Capability, Outcome, PeerId, PROTOCOL};
    use std::io::{self, Read, Write};
    use std::path::Path;

    fn error(e: StoreError) -> io::Error {
        io::Error::other(format!("fixture store: {e:?}"))
    }
    fn bad() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid fixture configuration")
    }
    fn peer(s: &str) -> Option<PeerId> {
        if s.len() != 64 || !s.is_ascii() {
            return None;
        }
        let mut out = [0; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
        }
        Some(out)
    }
    fn outcome(o: Outcome) -> (u8, u64) {
        match o {
            Outcome::Value(v) => (0, v),
            Outcome::Denied => (1, 0),
            Outcome::Conflict => (2, 0),
            Outcome::Uncertain => (3, 0),
            Outcome::Unknown => (4, 0),
            Outcome::Full => (5, 0),
            Outcome::Unsupported => (6, 0),
            Outcome::Closed => (7, 0),
        }
    }
    pub fn run() -> io::Result<()> {
        let args: Vec<String> = std::env::args().collect();
        if args.len() != 5 {
            return Err(bad());
        }
        let local = peer(&args[1]).ok_or_else(bad)?;
        let allowed = peer(&args[2]).ok_or_else(bad)?;
        let path = Path::new(&args[3]);
        let mut store = match args[4].as_str() {
            "create" => {
                let mut s = DurableCore::create(path, local, 16).map_err(error)?;
                if !s.enroll(allowed).map_err(error)?
                    || !s.grant(allowed, Capability::ReadFixture).map_err(error)?
                    || !s.grant(allowed, Capability::WriteFixture).map_err(error)?
                {
                    return Err(bad());
                }
                s
            }
            "open" => DurableCore::open(path, local).map_err(error)?,
            _ => return Err(bad()),
        };
        let mut session: Option<DurableWireSession> = None;
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        loop {
            let mut cmd = [0];
            if input.read(&mut cmd)? == 0 {
                break;
            }
            let reply = match cmd[0] {
                1 => {
                    let mut remote = [0; 32];
                    input.read_exact(&mut remote)?;
                    if session.is_some() {
                        (8, 0)
                    } else {
                        match DurableWireSession::open(&mut store, remote, local, PROTOCOL)
                            .map_err(error)?
                        {
                            Ok(w) => {
                                session = Some(w);
                                (0, 0)
                            }
                            Err(o) => outcome(o),
                        }
                    }
                }
                2 => {
                    let mut frame = [0; FRAME_LEN];
                    input.read_exact(&mut frame)?;
                    match session.as_ref() {
                        Some(w) => match w.handle(&mut store, &frame) {
                            Ok(o) => outcome(o),
                            Err(DurableWireError::Wire(_)) => (8, 0),
                            // A durable failure terminates the disposable child without a success reply.
                            Err(DurableWireError::Store(e)) => return Err(error(e)),
                        },
                        None => (7, 0),
                    }
                }
                3 => match session.take() {
                    Some(w) => {
                        if w.close(&mut store).map_err(error)? {
                            (0, 0)
                        } else {
                            (7, 0)
                        }
                    }
                    None => (7, 0),
                },
                // Fixture-local owner operations, never accepted as network commands.
                4 => (
                    u8::from(
                        !store
                            .revoke(allowed, Capability::WriteFixture)
                            .map_err(error)?,
                    ),
                    0,
                ),
                5 => (
                    u8::from(
                        !store
                            .grant(allowed, Capability::WriteFixture)
                            .map_err(error)?,
                    ),
                    0,
                ),
                6 => (0, store.value().map_err(error)?),
                _ => return Err(bad()),
            };
            output.write_all(&[reply.0])?;
            output.write_all(&reply.1.to_be_bytes())?;
            output.flush()?;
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
    eprintln!("Unix-only disposable fixture");
    std::process::exit(2);
}

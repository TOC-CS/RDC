//! Local test harness only. The caller is the fixture owner/TLS boundary.
//! No production socket, device command, enrollment UI, or persistence.
use rdc_connect_core::wire::{WireSession, FRAME_LEN};
use rdc_connect_core::{Capability, Core, Outcome, PeerId, PROTOCOL};
use std::io::{self, Read, Write};

fn peer(s: &str) -> Option<PeerId> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

fn result(outcome: Outcome) -> (u8, u64) {
    match outcome {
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

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "invalid fixture configuration");
    if args.len() != 3 {
        return Err(bad());
    }
    let local = peer(&args[1]).ok_or_else(bad)?;
    let allowed = peer(&args[2]).ok_or_else(bad)?;
    let mut core = Core::new(local, 16);
    if !core.enroll(allowed)
        || !core.grant(allowed, Capability::ReadFixture)
        || !core.grant(allowed, Capability::WriteFixture)
    {
        return Err(bad());
    }
    let mut session: Option<WireSession> = None;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut cmd = [0u8; 1];
        if input.read(&mut cmd)? == 0 {
            break;
        }
        let reply = match cmd[0] {
            1 => {
                let mut remote = [0u8; 32];
                input.read_exact(&mut remote)?;
                if session.is_some() {
                    (8, 0)
                } else {
                    match WireSession::open(&mut core, remote, local, PROTOCOL) {
                        Ok(s) => {
                            session = Some(s);
                            (0, 0)
                        }
                        Err(o) => result(o),
                    }
                }
            }
            2 => {
                let mut frame = [0u8; FRAME_LEN];
                input.read_exact(&mut frame)?;
                match session.as_ref() {
                    Some(s) => match s.handle(&mut core, &frame) {
                        Ok(o) => result(o),
                        Err(_) => (8, 0),
                    },
                    None => (7, 0),
                }
            }
            3 => match session.take() {
                Some(s) => {
                    if s.close(&mut core) {
                        (0, 0)
                    } else {
                        (7, 0)
                    }
                }
                _ => (7, 0),
            },
            // Explicit fixture-local owner operations; never accepted from the wire.
            4 => (u8::from(!core.revoke(allowed, Capability::WriteFixture)), 0),
            5 => (u8::from(!core.grant(allowed, Capability::WriteFixture)), 0),
            6 => (0, core.value()),
            _ => return Err(bad()),
        };
        output.write_all(&[reply.0])?;
        output.write_all(&reply.1.to_be_bytes())?;
        output.flush()?;
    }
    Ok(())
}

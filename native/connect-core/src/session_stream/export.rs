//! One approved export per mutually authenticated, dedicated Core session.
//! The trusted local caller supplies the exact tuple on BOTH ends. The remote
//! cannot choose a path, a new original, or a different action. No implicit
//! retry. Recovery on a fresh channel can only return previously committed bytes.
use super::{DeadlineIo, Role, SessionStream};
use crate::durable::approved_export::{ExportStore, MAX_BYTES};
use sha2::{Digest, Sha256};

/// Separate negotiation prevents mixing acknowledged and legacy transfers.
pub const RESUME_CAPABILITY: &str = "rdc.export.resume";
pub const INTERRUPTED: &str = "confirmed-delivery-interrupted";
pub const CAPABILITY: &str = "rdc.export.read";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy)]
pub struct ApprovedExport {
    pub original: u128,
    pub digest: [u8; 32],
    pub recover: bool,
}

impl ApprovedExport {
    // Fixed width, versioned, session-bound request. Only the durable
    // correlation deliberately survives a change of session.
    fn request(self, session: [u8; 32]) -> Result<[u8; 85]> {
        if self.original == 0 {
            return Err("original");
        }
        let mut b = [0; 85];
        b[..4].copy_from_slice(b"RDX1");
        b[4] = u8::from(self.recover);
        b[5..37].copy_from_slice(&session);
        b[37..53].copy_from_slice(&self.original.to_be_bytes());
        b[53..].copy_from_slice(&self.digest);
        Ok(b)
    }
}

fn send<S: DeadlineIo>(stream: &mut S, bytes: &[u8]) -> Result<()> {
    stream
        .check_deadline()
        .and_then(|_| stream.write_all(bytes))
        .and_then(|_| stream.flush())
        .and_then(|_| stream.check_deadline())
        .map_err(|_| "delivery")
}
fn receive<S: DeadlineIo>(stream: &mut S, bytes: &mut [u8]) -> Result<()> {
    stream
        .check_deadline()
        .and_then(|_| stream.read_exact(bytes))
        .and_then(|_| stream.check_deadline())
        .map_err(|_| "delivery")
}

impl<S: DeadlineIo> SessionStream<S> {
    fn export_stream(&mut self, role: Role) -> Result<(S, bool)> {
        let caps = self.exchange.session().capabilities();
        if self.role != role
            || self.serving_authority.is_some()
            || self.inbound_admission.is_some()
            || caps.len() != 1
            || !matches!(caps[0].id.as_str(), CAPABILITY | RESUME_CAPABILITY)
            || caps[0].version != 1
        {
            return Err("dedicated-export-required");
        }
        Ok((
            self.stream.take().ok_or("closed")?,
            caps[0].id == RESUME_CAPABILITY,
        ))
    }

    /// Local approval is valid for this invocation only. Drop the entire
    /// session on every exit. A lost delivery never rolls back the commit.
    pub fn serve_export(
        mut self,
        approval: ApprovedExport,
        store: &mut ExportStore,
        committed: impl FnOnce(usize) -> Result<()>,
    ) -> Result<()> {
        let expected = approval.request(self.exchange.session().id())?;
        let channel = self.exchange.channel();
        if channel.initiator != channel.initiator_target
            || channel.responder != channel.responder_target
        {
            return Err("direct-peers-required");
        }
        let (mut stream, acknowledge) = self.export_stream(Role::Responder)?;
        let mut observed = [0; 85];
        receive(&mut stream, &mut observed)?;
        if observed != expected {
            return Err("request-not-approved");
        }
        let bytes = store.resolve(
            channel.responder,
            channel.initiator,
            approval.original,
            approval.digest,
            approval.recover,
        )?;
        committed(bytes.len())?;
        let mut receipt = [0; 40];
        receipt[..4].copy_from_slice(b"RDC1");
        receipt[4..36].copy_from_slice(&Sha256::digest(expected));
        receipt[36..].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
        send(&mut stream, &receipt)?;
        let mut fetch = [0; 4];
        receive(&mut stream, &mut fetch)?;
        if &fetch != b"GET1" {
            return Err("invalid-fetch");
        }
        send(&mut stream, &bytes)?;
        if acknowledge {
            let mut ack = [0; 4];
            receive(&mut stream, &mut ack)?;
            if &ack != b"ACK1" {
                return Err("invalid-ack");
            }
        }
        Ok(())
    }

    /// Receipt-only intentionally disconnects before the body. A receipt
    /// never counts as a delivered result.
    pub fn fetch_export(
        mut self,
        approval: ApprovedExport,
        receipt_only: bool,
    ) -> Result<(usize, Option<Vec<u8>>)> {
        let request = approval.request(self.exchange.session().id())?;
        let (mut stream, acknowledge) = self.export_stream(Role::Initiator)?;
        send(&mut stream, &request)?;
        let mut receipt = [0; 40];
        receive(&mut stream, &mut receipt)?;
        if &receipt[..4] != b"RDC1" || receipt[4..36] != Sha256::digest(request)[..] {
            return Err("receipt-mismatch");
        }
        let size = u32::from_be_bytes(receipt[36..].try_into().map_err(|_| "size")?) as usize;
        if size > MAX_BYTES {
            return Err("size");
        }
        if receipt_only {
            return Ok((size, None));
        }
        // The receipt has matched this request. Only a subsequent delivery
        // failure is eligible for a fresh recovery query.
        let interrupted = |_| if acknowledge { INTERRUPTED } else { "delivery" };
        send(&mut stream, b"GET1").map_err(interrupted)?;
        let mut data = vec![0; size];
        receive(&mut stream, &mut data).map_err(interrupted)?;
        if <[u8; 32]>::from(Sha256::digest(&data)) != approval.digest {
            return Err("result-digest");
        }
        if acknowledge {
            // The full result is already verified. Loss of the acknowledgement
            // must not discard it or trigger another operation.
            let _ = send(&mut stream, b"ACK1");
        }
        Ok((size, Some(data)))
    }
}

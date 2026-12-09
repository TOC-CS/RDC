use sha2::{Digest, Sha256};

use super::{Action, Core, OperationId, Outcome, PeerId, Request, Session, Start, PROTOCOL};

pub const FRAME_LEN: usize = 128;

const HEADER_LEN: usize = 96;
const DIGEST_LEN: usize = 32;
const MAGIC: [u8; 4] = *b"RDC1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Read,
    Write(u64),
    Recover,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireError {
    Length,
    Magic,
    Version,
    Kind,
    Reserved,
    Sender,
    Target,
    Id,
    Value,
    Digest,
    Closed,
}

pub fn encode(sender: PeerId, target: PeerId, id: OperationId, kind: Kind) -> [u8; FRAME_LEN] {
    let mut frame = [0u8; FRAME_LEN];

    frame[0..4].copy_from_slice(&MAGIC);
    frame[4..6].copy_from_slice(&PROTOCOL.to_be_bytes());

    let (kind_byte, value) = match kind {
        Kind::Read => (1, 0),
        Kind::Write(value) => (2, value),
        Kind::Recover => (3, 0),
    };
    frame[6] = kind_byte;
    // frame[7] is the zero reserved byte.

    frame[8..40].copy_from_slice(&sender);
    frame[40..72].copy_from_slice(&target);
    frame[72..88].copy_from_slice(&id);
    frame[88..96].copy_from_slice(&value.to_be_bytes());

    // This checksum detects corruption only; it does not authenticate the peer.
    let digest = Sha256::digest(&frame[..HEADER_LEN]);
    frame[HEADER_LEN..].copy_from_slice(&digest);
    frame
}

pub struct WireSession {
    session: Session,
    peer: PeerId,
    target: PeerId,
}

impl WireSession {
    pub fn open(
        core: &mut Core,
        authenticated_peer: PeerId,
        local_target: PeerId,
        protocol: u16,
    ) -> Result<Self, Outcome> {
        // Call only with the independently authenticated, explicitly enrolled
        // peer supplied by the TLS/platform adapter; this argument proves nothing.
        // Reject bad bindings before Core can consume session capacity.
        if local_target != core.id || authenticated_peer == local_target {
            return Err(Outcome::Denied);
        }

        // Core performs the protocol-1 handshake and binds its session to target.
        let session = core.open_authenticated(authenticated_peer, protocol)?;
        Ok(Self {
            session,
            peer: authenticated_peer,
            target: local_target,
        })
    }

    pub fn handle(&self, core: &mut Core, frame: &[u8]) -> Result<Outcome, WireError> {
        let decoded = decode(frame, self.peer, self.target)?;
        if core.id != self.target {
            return Err(WireError::Closed);
        }
        Ok(match decoded {
            Decoded::Recover(id) => core.recover(self.session, id),
            Decoded::Execute(request) => match core.begin(self.session, request) {
                Start::Dispatch(dispatch) => core.complete(dispatch),
                Start::Known(outcome) => outcome,
            },
        })
    }

    pub fn close(self, core: &mut Core) -> bool {
        core.close(self.session)
    }
}

pub(crate) enum Decoded {
    Execute(Request),
    Recover(OperationId),
}

// One parser shared by the in-memory and durable fixtures. Authentication
// remains the responsibility of the independently authenticated transport.
pub(crate) fn decode(
    frame: &[u8],
    authenticated_peer: PeerId,
    local_target: PeerId,
) -> Result<Decoded, WireError> {
    if frame.len() != FRAME_LEN {
        return Err(WireError::Length);
    }
    if frame[0..4] != MAGIC[..] {
        return Err(WireError::Magic);
    }

    let protocol = u16::from_be_bytes([frame[4], frame[5]]);
    if protocol != PROTOCOL {
        return Err(WireError::Version);
    }

    let kind_tag = frame[6];
    if kind_tag != 1 && kind_tag != 2 && kind_tag != 3 {
        return Err(WireError::Kind);
    }
    if frame[7] != 0 {
        return Err(WireError::Reserved);
    }

    let mut sender = [0u8; 32];
    sender.copy_from_slice(&frame[8..40]);
    if sender != authenticated_peer {
        return Err(WireError::Sender);
    }

    let mut target = [0u8; 32];
    target.copy_from_slice(&frame[40..72]);
    if target != local_target {
        return Err(WireError::Target);
    }

    let mut id = [0u8; 16];
    id.copy_from_slice(&frame[72..88]);
    if id == [0u8; 16] {
        return Err(WireError::Id);
    }

    let mut value_bytes = [0u8; 8];
    value_bytes.copy_from_slice(&frame[88..96]);
    let value = u64::from_be_bytes(value_bytes);
    if (kind_tag == 1 || kind_tag == 3) && value != 0 {
        return Err(WireError::Value);
    }

    let mut received_digest = [0u8; DIGEST_LEN];
    received_digest.copy_from_slice(&frame[HEADER_LEN..FRAME_LEN]);
    let computed_digest = Sha256::digest(&frame[..HEADER_LEN]);
    if computed_digest[..] != received_digest[..] {
        return Err(WireError::Digest);
    }

    match kind_tag {
        3 => Ok(Decoded::Recover(id)),
        1 | 2 => Ok(Decoded::Execute(Request {
            id,
            action: if kind_tag == 1 {
                Action::Read
            } else {
                Action::Write(value)
            },
            digest: received_digest,
        })),
        _ => Err(WireError::Kind),
    }
}

//! Durable outbound consumption metadata. A claim means an original is
//! permanently unavailable for redispatch, not that remote execution succeeded.
//! Checkpoints must be retained in trusted storage outside the snapshot to
//! detect restoration of an older, otherwise valid snapshot.
use crate::pairing::{AuthorityRecordDigest, Generation};
use crate::PeerId;
use sha2::{Digest, Sha256};

pub(crate) const MAX_OUTBOUND_CLAIMS: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimKind {
    Connect,
    Reconnect,
    Read,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutboundClaim {
    pub original_id: u128,
    pub target: PeerId,
    pub generation: Generation,
    pub authority_digest: AuthorityRecordDigest,
    pub kind: ClaimKind,
}

impl OutboundClaim {
    pub(crate) fn canonical_bytes(self) -> [u8; 89] {
        let mut bytes = [0u8; 89];
        bytes[..16].copy_from_slice(&self.original_id.to_be_bytes());
        bytes[16..48].copy_from_slice(&self.target);
        bytes[48..56].copy_from_slice(&self.generation.0.to_be_bytes());
        bytes[56..88].copy_from_slice(&self.authority_digest.0);
        bytes[88] = match self.kind {
            ClaimKind::Connect => 1,
            ClaimKind::Reconnect => 2,
            ClaimKind::Read => 3,
        };
        bytes
    }
}

/// Prefix checkpoint, meaningful only when supplied by an independently
/// trusted owner. A digest is corruption/rollback evidence, not authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClaimCheckpoint {
    pub count: u32,
    pub digest: [u8; 32],
}

impl ClaimCheckpoint {
    pub fn empty(local: PeerId) -> Self {
        Self::for_prefix(local, &[])
    }

    pub(crate) fn for_prefix(local: PeerId, records: &[OutboundClaim]) -> Self {
        let count = records.len() as u32;
        let mut hash = Sha256::new();
        hash.update(b"RDC-OUTBOUND-CLAIMS-PREFIX-v1\0");
        hash.update(local);
        hash.update(count.to_be_bytes());
        for claim in records {
            hash.update(claim.canonical_bytes());
        }
        Self {
            count,
            digest: hash.finalize().into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ClaimError {
    Invalid,
    Duplicate,
    Full,
    AuthorityChanged,
}

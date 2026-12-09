//! Version-two envelope around the unchanged fixture snapshot and pairing
//! metadata. Both are published by the existing single DurableCore transaction.
//! A checksum detects corruption; a trusted external generation floor is still
//! required when resuming authority after a process restart.

use super::{Core, PeerId, Reader, SnapshotError, MAX_PEERS, MAX_SNAPSHOT_BYTES};
use crate::pairing::{Capability as PairCapability, ClockEpoch, Generation, PairingContract};
use crate::Capability;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const MAGIC: [u8; 8] = *b"RDCCSNP2";
const CHECKSUM_LEN: usize = 32;
const HEADER_LEN: usize = 16;
const MAX_PAIRING_BYTES: usize = 65_536;

fn expected_grants(
    core: &Core,
    peer: PeerId,
    pairing: &PairingContract,
) -> Result<BTreeSet<Capability>, SnapshotError> {
    if peer == core.id || pairing.local_peer().0 != core.id {
        return Err(SnapshotError::InvalidPairing);
    }
    let mut grants = BTreeSet::new();
    if let Some(record) = pairing.local_committed_record() {
        if record.local_peer.0 != core.id
            || record.remote_peer.0 != peer
            || record.target.0 != core.id
        {
            return Err(SnapshotError::InvalidPairing);
        }
        for capability in PairCapability::ALL {
            if record.capabilities.contains(capability) {
                grants.insert(match capability {
                    PairCapability::ReadFixture => Capability::ReadFixture,
                    PairCapability::WriteFixture => Capability::WriteFixture,
                    _ => return Err(SnapshotError::InvalidPairing),
                });
            }
        }
    }
    if let Some(action) = pairing.pending_authority_action() {
        let record = match &action {
            crate::pairing::AuthorityAction::Install(action) => &action.record,
            crate::pairing::AuthorityAction::Revoke(action) => &action.expected_current,
        };
        if record.local_peer.0 != core.id
            || record.remote_peer.0 != peer
            || record.target.0 != core.id
        {
            return Err(SnapshotError::InvalidPairing);
        }
    }
    Ok(grants)
}

fn validate_grants(
    core: &Core,
    peer: PeerId,
    pairing: &PairingContract,
) -> Result<(), SnapshotError> {
    let expected = expected_grants(core, peer, pairing)?;
    if core.enrolled.get(&peer) != Some(&expected) {
        return Err(SnapshotError::InvalidPairing);
    }
    Ok(())
}

fn validate_operation_generations(core: &Core) -> Result<(), SnapshotError> {
    for ((peer, _), record) in &core.journal {
        if let Some(generation) = record.authority_generation {
            let pairing = core
                .pairings
                .get(peer)
                .ok_or(SnapshotError::InvalidPairing)?;
            if generation.0 == 0 || generation.0 > pairing.high_watermark().0 {
                return Err(SnapshotError::InvalidPairing);
            }
        }
    }
    Ok(())
}

pub(super) fn encode(core: &Core, fixture: Vec<u8>) -> Result<Vec<u8>, SnapshotError> {
    if core.pairings.is_empty() || core.pairings.len() > MAX_PEERS {
        return Err(SnapshotError::InvalidPairing);
    }
    validate_operation_generations(core)?;
    let mut out = Vec::with_capacity(fixture.len() + HEADER_LEN + CHECKSUM_LEN);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&(fixture.len() as u32).to_le_bytes());
    out.extend_from_slice(&(core.pairings.len() as u32).to_le_bytes());
    out.extend_from_slice(&fixture);
    out.extend_from_slice(&(core.journal.len() as u32).to_le_bytes());
    for record in core.journal.values() {
        match record.authority_generation {
            Some(generation) => {
                out.push(1);
                out.extend_from_slice(&generation.0.to_le_bytes());
            }
            None => {
                out.push(0);
                out.extend_from_slice(&0u64.to_le_bytes());
            }
        }
    }
    for (&peer, pairing) in &core.pairings {
        validate_grants(core, peer, pairing)?;
        let checkpoint = pairing
            .checkpoint()
            .map_err(|_| SnapshotError::InvalidPairing)?;
        if checkpoint.len() > MAX_PAIRING_BYTES {
            return Err(SnapshotError::TooLarge);
        }
        let added = 32 + 32 + 4 + checkpoint.len();
        if out.len().saturating_add(added).saturating_add(CHECKSUM_LEN) > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::TooLarge);
        }
        out.extend_from_slice(&peer);
        out.extend_from_slice(&pairing.clock_epoch().0);
        out.extend_from_slice(&(checkpoint.len() as u32).to_le_bytes());
        out.extend_from_slice(&checkpoint);
    }
    let digest = Sha256::digest(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

pub(super) fn decode(bytes: &[u8], expected_id: PeerId) -> Result<Core, SnapshotError> {
    if bytes.len() < HEADER_LEN + CHECKSUM_LEN {
        return Err(SnapshotError::Truncated);
    }
    let (body, checksum) = bytes.split_at(bytes.len() - CHECKSUM_LEN);
    if Sha256::digest(body).as_slice() != checksum {
        return Err(SnapshotError::InvalidPairing);
    }
    let mut reader = Reader {
        bytes: body,
        pos: 0,
    };
    if reader.take(MAGIC.len())? != MAGIC {
        return Err(SnapshotError::BadMagic);
    }
    let fixture_len = reader.u32()? as usize;
    let pairing_count = reader.u32()? as usize;
    if pairing_count == 0 || pairing_count > MAX_PEERS {
        return Err(SnapshotError::InvalidPairing);
    }
    let fixture = reader.take(fixture_len)?;
    // Never recurse into another v2 envelope.
    if !fixture.starts_with(&super::MAGIC) {
        return Err(SnapshotError::BadMagic);
    }
    let mut core = super::decode(fixture, expected_id)?;
    if reader.u32()? as usize != core.journal.len() {
        return Err(SnapshotError::InvalidPairing);
    }
    for record in core.journal.values_mut() {
        let tag = reader.u8()?;
        let generation = reader.u64()?;
        record.authority_generation = match (tag, generation) {
            (0, 0) => None,
            (1, value) if value > 0 => Some(Generation(value)),
            _ => return Err(SnapshotError::InvalidPairing),
        };
    }
    let mut pairings = BTreeMap::new();
    let mut previous_peer: Option<PeerId> = None;
    for _ in 0..pairing_count {
        let peer = reader.array()?;
        if previous_peer.is_some_and(|previous| previous >= peer) {
            return Err(SnapshotError::InvalidPairing);
        }
        previous_peer = Some(peer);
        let epoch = ClockEpoch(reader.array()?);
        let length = reader.u32()? as usize;
        if length == 0 || length > MAX_PAIRING_BYTES {
            return Err(SnapshotError::InvalidPairing);
        }
        let checkpoint = reader.take(length)?;
        let pairing = PairingContract::restore(
            checkpoint,
            crate::pairing::PeerId(expected_id),
            epoch,
            Generation(0),
        )
        .map_err(|_| SnapshotError::InvalidPairing)?;
        // Strict canonical encoding prevents an outer epoch from silently
        // resetting or discarding inner pending state during snapshot decoding.
        if pairing
            .checkpoint()
            .map_err(|_| SnapshotError::InvalidPairing)?
            != checkpoint
        {
            return Err(SnapshotError::InvalidPairing);
        }
        validate_grants(&core, peer, &pairing)?;
        pairings.insert(peer, pairing);
    }
    if reader.pos != body.len() {
        return Err(SnapshotError::TrailingData);
    }
    core.pairings = pairings;
    validate_operation_generations(&core)?;
    // Inspection remains possible. All session admission and execution requires
    // an explicit trusted clock epoch and per-peer generation floors.
    core.pairings_ready = false;
    Ok(core)
}

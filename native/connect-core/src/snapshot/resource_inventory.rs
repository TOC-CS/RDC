//! Version-four envelope around the existing canonical v1/v2/v3 snapshot.
//! Integrity checks are not rollback protection or complete host inventory proof.
use super::{Core, PeerId, SnapshotError, MAX_SNAPSHOT_BYTES};
use crate::resource_intent::IntentTable;
use sha2::{Digest, Sha256};

pub(super) const MAGIC: [u8; 8] = *b"RDCCSNP4";
const HEADER_LEN: usize = 48;
const CHECKSUM_LEN: usize = 32;

fn validate_scope(
    local: PeerId,
    scope: [u8; 32],
    table: &IntentTable,
) -> Result<(), SnapshotError> {
    if local == [0; 32]
        || scope == [0; 32]
        || table
            .records()
            .iter()
            .any(|r| r.store_scope != scope || r.target != local || r.peer == local)
    {
        return Err(SnapshotError::InvalidRecord);
    }
    Ok(())
}

fn checked_len(base_len: usize, intent_len: usize) -> Result<usize, SnapshotError> {
    HEADER_LEN
        .checked_add(base_len)
        .and_then(|n| n.checked_add(intent_len))
        .and_then(|n| n.checked_add(CHECKSUM_LEN))
        .filter(|n| *n <= MAX_SNAPSHOT_BYTES)
        .ok_or(SnapshotError::TooLarge)
}

fn valid_base(base: &[u8]) -> bool {
    base.starts_with(&super::MAGIC)
        || base.starts_with(&super::paired::MAGIC)
        || base.starts_with(&super::claims::MAGIC)
}

pub(super) fn encode(
    local: PeerId,
    scope: [u8; 32],
    table: &IntentTable,
    base: Vec<u8>,
) -> Result<Vec<u8>, SnapshotError> {
    validate_scope(local, scope, table)?;
    if !valid_base(&base) {
        return Err(SnapshotError::BadMagic);
    }
    let intents = table.encode().map_err(|_| SnapshotError::InvalidRecord)?;
    let total = checked_len(base.len(), intents.len())?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&(base.len() as u32).to_be_bytes());
    out.extend_from_slice(&(intents.len() as u32).to_be_bytes());
    out.extend_from_slice(&scope);
    out.extend_from_slice(&base);
    out.extend_from_slice(&intents);
    let checksum = Sha256::digest(&out);
    out.extend_from_slice(&checksum);
    Ok(out)
}

pub(super) fn decode(bytes: &[u8], expected_id: PeerId) -> Result<Core, SnapshotError> {
    if bytes.len() < HEADER_LEN {
        return Err(SnapshotError::Truncated);
    }
    if !bytes.starts_with(&MAGIC) {
        return Err(SnapshotError::BadMagic);
    }
    let base_len = u32::from_be_bytes(
        bytes[8..12]
            .try_into()
            .map_err(|_| SnapshotError::Truncated)?,
    ) as usize;
    let intent_len = u32::from_be_bytes(
        bytes[12..16]
            .try_into()
            .map_err(|_| SnapshotError::Truncated)?,
    ) as usize;
    let scope: [u8; 32] = bytes[16..48]
        .try_into()
        .map_err(|_| SnapshotError::Truncated)?;
    let total = checked_len(base_len, intent_len)?;
    if bytes.len() < total {
        return Err(SnapshotError::Truncated);
    }
    if bytes.len() > total {
        return Err(SnapshotError::TrailingData);
    }
    let end = total - CHECKSUM_LEN;
    if Sha256::digest(&bytes[..end])[..] != bytes[end..] {
        return Err(SnapshotError::InvalidRecord);
    }
    let base_end = HEADER_LEN + base_len;
    let base = &bytes[HEADER_LEN..base_end];
    // No recursive v4 envelopes. Existing v1/v2/v3 decoders retain their own guards.
    if !valid_base(base) {
        return Err(SnapshotError::BadMagic);
    }
    let table =
        IntentTable::decode(&bytes[base_end..end]).map_err(|_| SnapshotError::InvalidRecord)?;
    validate_scope(expected_id, scope, &table)?;
    let mut core = super::decode(base, expected_id)?;
    core.resource_intents = Some((scope, table));
    Ok(core)
}

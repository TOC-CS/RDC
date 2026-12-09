use super::{Core, PeerId, SnapshotError, MAX_SNAPSHOT_BYTES};
use crate::outbound_claims::{ClaimKind, OutboundClaim, MAX_OUTBOUND_CLAIMS};
use crate::pairing::{AuthorityRecordDigest, Generation};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(super) const MAGIC: [u8; 8] = *b"RDCCSNP3";

const HEADER_LEN: usize = 16;
const CHECKSUM_LEN: usize = 32;
const RECORD_LEN: usize = 89;
const MAX_BYTES: usize = MAX_SNAPSHOT_BYTES;
const MAX_CLAIMS: usize = MAX_OUTBOUND_CLAIMS;

pub(super) fn encode(core: &Core, base: Vec<u8>) -> Result<Vec<u8>, SnapshotError> {
    let count = core.outbound_claims.len();
    validate_count(count)?;
    validate_base_magic(&base)?;

    if base.len() > u32::MAX as usize {
        return Err(SnapshotError::TooLarge);
    }
    let total = envelope_len(base.len(), count)?;
    if total > MAX_BYTES {
        return Err(SnapshotError::TooLarge);
    }

    if is_zero_peer(&core.id) {
        return Err(SnapshotError::InvalidRecord);
    }
    validate_claims(core, &core.outbound_claims)?;

    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&(base.len() as u32).to_le_bytes());
    out.extend_from_slice(&(count as u32).to_le_bytes());
    out.extend_from_slice(&base);

    for claim in &core.outbound_claims {
        out.extend_from_slice(&claim.canonical_bytes());
    }

    let digest = Sha256::digest(out.as_slice());
    out.extend_from_slice(&digest[..]);
    Ok(out)
}

pub(super) fn decode(bytes: &[u8], expected_id: PeerId) -> Result<Core, SnapshotError> {
    if bytes.len() > MAX_BYTES {
        return Err(SnapshotError::TooLarge);
    }
    if bytes.len() < MAGIC.len() {
        return Err(SnapshotError::Truncated);
    }
    if !bytes.starts_with(&MAGIC) {
        return Err(SnapshotError::BadMagic);
    }
    if bytes.len() < HEADER_LEN {
        return Err(SnapshotError::Truncated);
    }

    let base_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let count = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    validate_count(count)?;

    let total = envelope_len(base_len, count)?;
    if total > MAX_BYTES {
        return Err(SnapshotError::TooLarge);
    }
    if bytes.len() < total {
        return Err(SnapshotError::Truncated);
    }
    if bytes.len() > total {
        return Err(SnapshotError::TrailingData);
    }

    let payload_end = total - CHECKSUM_LEN;
    verify_checksum(&bytes[..payload_end], &bytes[payload_end..])?;

    let base_end = HEADER_LEN + base_len;
    let base = &bytes[HEADER_LEN..base_end];

    // Checking the inner magic here also ensures the base decoder is never
    // recursively invoked on another v3 envelope.
    validate_base_magic(base)?;

    if is_zero_peer(&expected_id) {
        return Err(SnapshotError::InvalidRecord);
    }

    let mut core = super::decode(base, expected_id)?;
    if is_zero_peer(&core.id) || core.id != expected_id {
        return Err(SnapshotError::InvalidRecord);
    }

    let canonical = super::encode_base(&core)?;
    if canonical.as_slice() != base {
        return Err(SnapshotError::InvalidRecord);
    }

    let claims = parse_claims(&bytes[base_end..payload_end], count)?;
    validate_claims(&core, &claims)?;

    // Restore the consumed originals, never live sessions or authorization.
    core.outbound_claims = claims;

    Ok(core)
}

fn validate_count(count: usize) -> Result<(), SnapshotError> {
    if count == 0 || count > MAX_CLAIMS {
        Err(SnapshotError::InvalidHeader)
    } else {
        Ok(())
    }
}

// The current encoded snapshot has already passed canonical validation.
pub(super) fn can_append_claims(encoded_len: usize, has_claims: bool, count: usize) -> bool {
    if count == 0 || count > MAX_CLAIMS {
        return false;
    }
    let envelope = if has_claims {
        0
    } else {
        HEADER_LEN + CHECKSUM_LEN
    };
    count
        .checked_mul(RECORD_LEN)
        .and_then(|records| records.checked_add(envelope))
        .and_then(|added| encoded_len.checked_add(added))
        .is_some_and(|next| next <= MAX_BYTES)
}

fn envelope_len(base_len: usize, count: usize) -> Result<usize, SnapshotError> {
    let records_len = count
        .checked_mul(RECORD_LEN)
        .ok_or(SnapshotError::TooLarge)?;
    HEADER_LEN
        .checked_add(base_len)
        .and_then(|len| len.checked_add(records_len))
        .and_then(|len| len.checked_add(CHECKSUM_LEN))
        .ok_or(SnapshotError::TooLarge)
}

fn validate_base_magic(base: &[u8]) -> Result<(), SnapshotError> {
    if base.len() < MAGIC.len() {
        return Err(SnapshotError::Truncated);
    }

    if base.starts_with(&super::MAGIC) || base.starts_with(&super::paired::MAGIC) {
        Ok(())
    } else {
        Err(SnapshotError::BadMagic)
    }
}

fn verify_checksum(payload: &[u8], expected: &[u8]) -> Result<(), SnapshotError> {
    if expected.len() != CHECKSUM_LEN {
        return Err(SnapshotError::InvalidRecord);
    }

    let actual = Sha256::digest(payload);
    let mut difference = 0u8;
    for (left, right) in actual.iter().zip(expected.iter()) {
        difference |= *left ^ *right;
    }

    if difference == 0 {
        Ok(())
    } else {
        Err(SnapshotError::InvalidRecord)
    }
}

fn parse_claims(bytes: &[u8], count: usize) -> Result<Vec<OutboundClaim>, SnapshotError> {
    let expected_len = count
        .checked_mul(RECORD_LEN)
        .ok_or(SnapshotError::InvalidRecord)?;
    if bytes.len() != expected_len {
        return Err(SnapshotError::InvalidRecord);
    }

    let mut claims = Vec::with_capacity(count);
    for record in bytes.as_chunks::<RECORD_LEN>().0 {
        let mut original_id = [0u8; 16];
        original_id.copy_from_slice(&record[0..16]);

        let mut target = [0u8; 32];
        target.copy_from_slice(&record[16..48]);

        let mut generation = [0u8; 8];
        generation.copy_from_slice(&record[48..56]);

        let mut authority_digest = [0u8; 32];
        authority_digest.copy_from_slice(&record[56..88]);

        let kind = match record[88] {
            1 => ClaimKind::Connect,
            2 => ClaimKind::Reconnect,
            3 => ClaimKind::Read,
            _ => return Err(SnapshotError::InvalidRecord),
        };

        claims.push(OutboundClaim {
            original_id: u128::from_be_bytes(original_id),
            target,
            generation: Generation(u64::from_be_bytes(generation)),
            authority_digest: AuthorityRecordDigest(authority_digest),
            kind,
        });
    }

    Ok(claims)
}

fn validate_claims(core: &Core, claims: &[OutboundClaim]) -> Result<(), SnapshotError> {
    let mut original_ids = BTreeSet::new();

    for claim in claims {
        if claim.original_id == 0
            || is_zero_peer(&claim.target)
            || claim.generation.0 == 0
            || is_zero_peer(&claim.authority_digest.0)
            || claim.target == core.id
        {
            return Err(SnapshotError::InvalidRecord);
        }

        if !original_ids.insert(claim.original_id) {
            return Err(SnapshotError::InvalidRecord);
        }

        let pairing = core
            .pairings
            .get(&claim.target)
            .ok_or(SnapshotError::InvalidRecord)?;
        if claim.generation.0 > pairing.high_watermark().0 {
            return Err(SnapshotError::InvalidRecord);
        }
    }

    Ok(())
}

fn is_zero_peer(peer: &PeerId) -> bool {
    peer.iter().all(|&byte| byte == 0)
}

#[cfg(test)]
mod claim_capacity_tests {
    use super::*;

    #[test]
    fn first_claim_includes_new_envelope_overhead() {
        let added = HEADER_LEN + RECORD_LEN + CHECKSUM_LEN;
        assert!(can_append_claims(MAX_BYTES - added, false, 1));
        assert!(!can_append_claims(MAX_BYTES - added + 1, false, 1));
    }

    #[test]
    fn later_claim_includes_only_record_growth() {
        assert!(can_append_claims(MAX_BYTES - RECORD_LEN, true, 1));
        assert!(!can_append_claims(MAX_BYTES - RECORD_LEN + 1, true, 1));
    }

    #[test]
    fn full_group_growth_and_overflow_boundaries() {
        for has_claims in [false, true] {
            let added = 16 * RECORD_LEN
                + if has_claims {
                    0
                } else {
                    HEADER_LEN + CHECKSUM_LEN
                };
            assert!(can_append_claims(MAX_BYTES - added, has_claims, 16));
            assert!(!can_append_claims(MAX_BYTES - added + 1, has_claims, 16));
            assert!(!can_append_claims(0, has_claims, 0));
            assert!(!can_append_claims(0, has_claims, usize::MAX));
            assert!(!can_append_claims(usize::MAX, has_claims, 16));
        }
    }

    #[test]
    fn oversized_and_overflowing_encoded_lengths_refuse() {
        assert!(!can_append_claims(MAX_BYTES, false, 1));
        assert!(!can_append_claims(MAX_BYTES, true, 1));
        assert!(!can_append_claims(usize::MAX, false, 1));
        assert!(!can_append_claims(usize::MAX, true, 1));
    }
}

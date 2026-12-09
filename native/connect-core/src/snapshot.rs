use super::{
    Action, Capability, Core, OperationId, Outcome, PeerId, Record, Request, State, MAX_JOURNAL,
    MAX_PEERS,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

mod claims;
mod paired;
mod resource_inventory;

const MAGIC: [u8; 8] = *b"RDCCSNP1";
const MAX_SNAPSHOT_BYTES: usize = 512 * 1024;
const HEADER_LEN: usize = 60;
const PEER_LEN: usize = 33;
const RECORD_LEN: usize = 98;
const READ_GRANT: u8 = 0b01;
const WRITE_GRANT: u8 = 0b10;
const KNOWN_GRANTS: u8 = READ_GRANT | WRITE_GRANT;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    TooLarge,
    BadMagic,
    Truncated,
    TrailingData,
    InvalidHeader,
    InvalidPeer,
    InvalidRecord,
    InvalidState,
    InvalidPairing,
}

pub fn encode(core: &Core) -> Result<Vec<u8>, SnapshotError> {
    match &core.resource_intents {
        Some((scope, table)) => encode_with_resource_inventory(core, *scope, table),
        None => encode_without_resource_inventory(core),
    }
}

fn encode_without_resource_inventory(core: &Core) -> Result<Vec<u8>, SnapshotError> {
    let base = encode_base(core)?;
    if core.outbound_claims.is_empty() {
        Ok(base)
    } else {
        claims::encode(core, base)
    }
}

pub(crate) fn encode_with_resource_inventory(
    core: &Core,
    scope: [u8; 32],
    table: &crate::resource_intent::IntentTable,
) -> Result<Vec<u8>, SnapshotError> {
    resource_inventory::encode(
        core.id,
        scope,
        table,
        encode_without_resource_inventory(core)?,
    )
}

/// Preflight the entire additional claim group against the existing
/// canonical snapshot bytes, before mutating the live durable state.
pub(crate) fn outbound_claims_fit(encoded_len: usize, has_claims: bool, count: usize) -> bool {
    claims::can_append_claims(encoded_len, has_claims, count)
}

/// A journal insertion adds one fixed-width record and, in a paired
/// snapshot, its one-byte presence tag and eight-byte generation field.
/// An existing v3 claims envelope adds no extra framing for this insertion.
pub(crate) fn inbound_record_fits(encoded_len: usize, paired: bool) -> bool {
    let added = RECORD_LEN + if paired { 1 + size_of::<u64>() } else { 0 };
    encoded_len
        .checked_add(added)
        .is_some_and(|next| next <= MAX_SNAPSHOT_BYTES)
}

fn encode_base(core: &Core) -> Result<Vec<u8>, SnapshotError> {
    if core.capacity > MAX_JOURNAL {
        return Err(SnapshotError::InvalidHeader);
    }

    let peer_count = core.enrolled.len();
    let record_count = core.journal.len();
    if peer_count > MAX_PEERS || record_count > MAX_JOURNAL || record_count > core.capacity {
        return Err(SnapshotError::InvalidHeader);
    }
    if core.enrolled.contains_key(&core.id) {
        return Err(SnapshotError::InvalidPeer);
    }

    let len = HEADER_LEN + peer_count * PEER_LEN + record_count * RECORD_LEN;
    if len > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::TooLarge);
    }

    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&core.id);
    put_u64(&mut out, core.value);
    put_u32(&mut out, core.capacity as u32);
    put_u32(&mut out, peer_count as u32);
    put_u32(&mut out, record_count as u32);

    for (&peer, grants) in &core.enrolled {
        out.extend_from_slice(&peer);
        out.push(grant_mask(grants));
    }

    for (&(peer, operation_id), record) in &core.journal {
        if operation_id != record.request.id {
            return Err(SnapshotError::InvalidRecord);
        }
        let grants = core
            .enrolled
            .get(&peer)
            .ok_or(SnapshotError::InvalidRecord)?;
        let action = record.request.action;

        out.extend_from_slice(&peer);
        out.extend_from_slice(&operation_id);
        out.extend_from_slice(&record.request.digest);
        match action {
            Action::Read => {
                out.push(0);
                put_u64(&mut out, 0);
            }
            Action::Write(value) => {
                out.push(1);
                put_u64(&mut out, value);
            }
        }

        match record.state {
            State::Pending(_) => {
                if !grants.contains(&required_capability(action)) {
                    return Err(SnapshotError::InvalidState);
                }
                out.push(0);
                put_u64(&mut out, 0);
            }
            State::Final(Outcome::Denied) => {
                out.push(1);
                put_u64(&mut out, 0);
            }
            State::Final(Outcome::Value(result)) => {
                if let Action::Write(written) = action {
                    if result != written {
                        return Err(SnapshotError::InvalidState);
                    }
                }
                out.push(2);
                put_u64(&mut out, result);
            }
            State::Final(_) => return Err(SnapshotError::InvalidState),
        }
    }

    if core.pairings.is_empty() {
        Ok(out)
    } else {
        paired::encode(core, out)
    }
}

pub fn decode(bytes: &[u8], expected_id: PeerId) -> Result<Core, SnapshotError> {
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::TooLarge);
    }

    if bytes.starts_with(&resource_inventory::MAGIC) {
        return resource_inventory::decode(bytes, expected_id);
    }

    if bytes.starts_with(&claims::MAGIC) {
        return claims::decode(bytes, expected_id);
    }

    if bytes.starts_with(&paired::MAGIC) {
        return paired::decode(bytes, expected_id);
    }

    let mut reader = Reader { bytes, pos: 0 };
    if reader.take(MAGIC.len())? != &MAGIC[..] {
        return Err(SnapshotError::BadMagic);
    }

    let id: PeerId = reader.array()?;
    if id != expected_id {
        return Err(SnapshotError::InvalidHeader);
    }
    let value = reader.u64()?;
    let capacity = reader.u32()? as usize;
    let peer_count = reader.u32()? as usize;
    let record_count = reader.u32()? as usize;

    if capacity > MAX_JOURNAL
        || peer_count > MAX_PEERS
        || record_count > MAX_JOURNAL
        || record_count > capacity
    {
        return Err(SnapshotError::InvalidHeader);
    }

    let expected_len = HEADER_LEN + peer_count * PEER_LEN + record_count * RECORD_LEN;
    match bytes.len().cmp(&expected_len) {
        Ordering::Less => return Err(SnapshotError::Truncated),
        Ordering::Greater => return Err(SnapshotError::TrailingData),
        Ordering::Equal => {}
    }

    let mut enrolled = BTreeMap::new();
    for _ in 0..peer_count {
        let peer: PeerId = reader.array()?;
        if peer == expected_id {
            return Err(SnapshotError::InvalidPeer);
        }
        let mask = reader.u8()?;
        if mask & !KNOWN_GRANTS != 0 {
            return Err(SnapshotError::InvalidPeer);
        }

        let mut grants = BTreeSet::new();
        if mask & READ_GRANT != 0 {
            grants.insert(Capability::ReadFixture);
        }
        if mask & WRITE_GRANT != 0 {
            grants.insert(Capability::WriteFixture);
        }
        if enrolled.insert(peer, grants).is_some() {
            return Err(SnapshotError::InvalidPeer);
        }
    }

    let mut journal = BTreeMap::new();
    for _ in 0..record_count {
        let peer: PeerId = reader.array()?;
        let operation_id: OperationId = reader.array()?;
        let digest: [u8; 32] = reader.array()?;
        let action_tag = reader.u8()?;
        let action_value = reader.u64()?;
        let action = match action_tag {
            0 => {
                if action_value != 0 {
                    return Err(SnapshotError::InvalidRecord);
                }
                Action::Read
            }
            1 => Action::Write(action_value),
            _ => return Err(SnapshotError::InvalidRecord),
        };

        let state_tag = reader.u8()?;
        let result = reader.u64()?;
        let grants = enrolled.get(&peer).ok_or(SnapshotError::InvalidRecord)?;
        let state = match state_tag {
            0 => {
                if result != 0 {
                    return Err(SnapshotError::InvalidRecord);
                }
                if !grants.contains(&required_capability(action)) {
                    return Err(SnapshotError::InvalidState);
                }
                State::Pending(0)
            }
            1 => {
                if result != 0 {
                    return Err(SnapshotError::InvalidRecord);
                }
                State::Final(Outcome::Denied)
            }
            2 => {
                if let Action::Write(written) = action {
                    if result != written {
                        return Err(SnapshotError::InvalidState);
                    }
                }
                State::Final(Outcome::Value(result))
            }
            _ => return Err(SnapshotError::InvalidState),
        };

        let key = (peer, operation_id);
        if journal.contains_key(&key) {
            return Err(SnapshotError::InvalidRecord);
        }
        let request = Request {
            id: operation_id,
            action,
            digest,
        };
        journal.insert(
            key,
            Record {
                request,
                state,
                authority_generation: None,
            },
        );
    }

    if reader.pos != bytes.len() {
        return Err(SnapshotError::TrailingData);
    }

    Ok(Core {
        id: expected_id,
        value,
        capacity,
        enrolled,
        sessions: BTreeMap::new(),
        journal,
        pairings: BTreeMap::new(),
        pairings_ready: true,
        outbound_claims: Vec::new(),
        resource_intents: None,
    })
}

fn required_capability(action: Action) -> Capability {
    match action {
        Action::Read => Capability::ReadFixture,
        Action::Write(_) => Capability::WriteFixture,
    }
}

fn grant_mask(grants: &BTreeSet<Capability>) -> u8 {
    let mut mask = 0;
    if grants.contains(&Capability::ReadFixture) {
        mask |= READ_GRANT;
    }
    if grants.contains(&Capability::WriteFixture) {
        mask |= WRITE_GRANT;
    }
    mask
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], SnapshotError> {
        let end = self
            .pos
            .checked_add(count)
            .ok_or(SnapshotError::Truncated)?;
        if end > self.bytes.len() {
            return Err(SnapshotError::Truncated);
        }
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], SnapshotError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, SnapshotError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, SnapshotError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, SnapshotError> {
        Ok(u64::from_le_bytes(self.array()?))
    }
}

#[cfg(test)]
mod inbound_capacity_tests {
    use super::*;

    #[test]
    fn unpaired_journal_record_exact_byte_boundary() {
        assert!(inbound_record_fits(MAX_SNAPSHOT_BYTES - RECORD_LEN, false));
        assert!(!inbound_record_fits(
            MAX_SNAPSHOT_BYTES - RECORD_LEN + 1,
            false
        ));
    }

    #[test]
    fn paired_journal_record_exact_byte_boundary() {
        let growth = RECORD_LEN + 1 + size_of::<u64>();
        assert!(inbound_record_fits(MAX_SNAPSHOT_BYTES - growth, true));
        assert!(!inbound_record_fits(MAX_SNAPSHOT_BYTES - growth + 1, true));
    }

    #[test]
    fn excessive_snapshot_lengths_refuse_without_overflow() {
        for paired in [false, true] {
            assert!(!inbound_record_fits(MAX_SNAPSHOT_BYTES, paired));
            assert!(!inbound_record_fits(usize::MAX, paired));
        }
    }
}

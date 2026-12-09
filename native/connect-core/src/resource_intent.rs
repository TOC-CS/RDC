//! Bounded, canonical resource-intent metadata for future durable storage.
//! Decoding or constructing metadata is not authorization, delivery proof,
//! settlement evidence or rollback protection. The trusted owner must bind
//! store scope, restore all resource occupancy and verify terminal evidence.
use crate::runtime_admission::{Resources, WorkClass, WorkDemand, WorkMode, HARD_MAX_ENTRIES};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"RDCCRI01";
const HEADER_LEN: usize = 16;
const CHECKSUM_LEN: usize = 32;
pub const RECORD_LEN: usize = 340;
pub const MAX_INTENTS: usize = HARD_MAX_ENTRIES;
const MAX_ENCODED: usize = HEADER_LEN + MAX_INTENTS * RECORD_LEN + CHECKSUM_LEN;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntentError {
    InvalidIdentity,
    InvalidDemand,
    InvalidState,
    DuplicateOriginal,
    MixedStore,
    Capacity,
    Format,
    Checksum,
    NonCanonical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntentState {
    Prepared,
    ResponseWritten,
}

/// Expected startup snapshot checkpoint. A trusted external owner must
/// retain the latest checkpoint independently of snapshot rollback.
/// This nonsecret metadata is not proof of provenance, freshness or authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartupCheckpoint {
    pub store_scope: [u8; 32],
    pub local: [u8; 32],
    pub snapshot_digest: [u8; 32],
}

impl StartupCheckpoint {
    pub(crate) fn valid(&self) -> bool {
        self.store_scope != [0; 32] && self.local != [0; 32] && self.snapshot_digest != [0; 32]
    }
}

/// Store scope is a stable, trusted-owner-assigned identifier, not a file
/// inode or a claim that the underlying bytes are authoritative.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceIntent {
    pub store_scope: [u8; 32],
    pub physical_device: [u8; 32],
    pub peer: [u8; 32],
    pub target: [u8; 32],
    pub authority_generation: u64,
    pub route_id: [u8; 32],
    pub session_id: [u8; 32],
    pub route_generation: u64,
    pub original_id: [u8; 16],
    pub payload_digest: [u8; 32],
    pub demand: WorkDemand,
    pub state: IntentState,
    pub response_digest: [u8; 32],
}

impl ResourceIntent {
    fn validate(&self) -> Result<(), IntentError> {
        if [
            self.store_scope,
            self.physical_device,
            self.peer,
            self.target,
            self.route_id,
            self.session_id,
            self.payload_digest,
        ]
        .contains(&[0; 32])
            || self.original_id == [0; 16]
            || self.authority_generation == 0
            || self.route_generation == 0
        {
            return Err(IntentError::InvalidIdentity);
        }
        let d = self.demand;
        let total = Resources {
            work_units: d
                .local
                .work_units
                .checked_add(d.hub.work_units)
                .ok_or(IntentError::InvalidDemand)?,
            buffered_bytes: d
                .local
                .buffered_bytes
                .checked_add(d.hub.buffered_bytes)
                .ok_or(IntentError::InvalidDemand)?,
            expensive_ops: d
                .local
                .expensive_ops
                .checked_add(d.hub.expensive_ops)
                .ok_or(IntentError::InvalidDemand)?,
        };
        if total == Resources::default()
            || match d.class.mode {
                WorkMode::Ordinary | WorkMode::Exclusive => total.expensive_ops != 0,
                WorkMode::Expensive => total.expensive_ops != 1,
            }
        {
            return Err(IntentError::InvalidDemand);
        }
        if (self.state == IntentState::Prepared) != (self.response_digest == [0; 32]) {
            return Err(IntentError::InvalidState);
        }
        Ok(())
    }

    fn append(&self, out: &mut Vec<u8>) {
        let start = out.len();
        for field in [
            self.store_scope,
            self.physical_device,
            self.peer,
            self.target,
        ] {
            out.extend_from_slice(&field);
        }
        out.extend_from_slice(&self.authority_generation.to_be_bytes());
        out.extend_from_slice(&self.route_id);
        out.extend_from_slice(&self.session_id);
        out.extend_from_slice(&self.route_generation.to_be_bytes());
        out.extend_from_slice(&self.original_id);
        out.extend_from_slice(&self.payload_digest);
        out.extend_from_slice(&self.response_digest);
        for r in [self.demand.local, self.demand.hub] {
            for n in [r.work_units, r.buffered_bytes, r.expensive_ops] {
                out.extend_from_slice(&n.to_be_bytes());
            }
        }
        out.extend_from_slice(&self.demand.class.id.to_be_bytes());
        out.push(match self.demand.class.mode {
            WorkMode::Ordinary => 1,
            WorkMode::Exclusive => 2,
            WorkMode::Expensive => 3,
        });
        out.push(match self.state {
            IntentState::Prepared => 1,
            IntentState::ResponseWritten => 2,
        });
        debug_assert_eq!(out.len() - start, RECORD_LEN);
    }

    fn parse(bytes: &[u8]) -> Result<Self, IntentError> {
        let mut p = bytes;
        let store_scope = take(&mut p)?;
        let physical_device = take(&mut p)?;
        let peer = take(&mut p)?;
        let target = take(&mut p)?;
        let authority_generation = u64::from_be_bytes(take(&mut p)?);
        let route_id = take(&mut p)?;
        let session_id = take(&mut p)?;
        let route_generation = u64::from_be_bytes(take(&mut p)?);
        let original_id = take(&mut p)?;
        let payload_digest = take(&mut p)?;
        let response_digest = take(&mut p)?;
        let local = read_resources(&mut p)?;
        let hub = read_resources(&mut p)?;
        let id = u16::from_be_bytes(take(&mut p)?);
        let mode = match take::<1>(&mut p)?[0] {
            1 => WorkMode::Ordinary,
            2 => WorkMode::Exclusive,
            3 => WorkMode::Expensive,
            _ => return Err(IntentError::Format),
        };
        let state = match take::<1>(&mut p)?[0] {
            1 => IntentState::Prepared,
            2 => IntentState::ResponseWritten,
            _ => return Err(IntentError::Format),
        };
        if !p.is_empty() {
            return Err(IntentError::Format);
        }
        let item = Self {
            store_scope,
            physical_device,
            peer,
            target,
            authority_generation,
            route_id,
            session_id,
            route_generation,
            original_id,
            payload_digest,
            demand: WorkDemand {
                local,
                hub,
                class: WorkClass { id, mode },
            },
            state,
            response_digest,
        };
        item.validate()?;
        Ok(item)
    }
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], IntentError> {
    let value = bytes
        .get(..N)
        .ok_or(IntentError::Format)?
        .try_into()
        .map_err(|_| IntentError::Format)?;
    *bytes = &bytes[N..];
    Ok(value)
}
fn read_resources(bytes: &mut &[u8]) -> Result<Resources, IntentError> {
    Ok(Resources {
        work_units: u64::from_be_bytes(take(bytes)?),
        buffered_bytes: u64::from_be_bytes(take(bytes)?),
        expensive_ops: u64::from_be_bytes(take(bytes)?),
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntentTable {
    records: Vec<ResourceIntent>,
}

impl IntentTable {
    pub fn new(mut records: Vec<ResourceIntent>) -> Result<Self, IntentError> {
        if records.len() > MAX_INTENTS {
            return Err(IntentError::Capacity);
        }
        records.sort_unstable_by_key(|r| r.original_id);
        Self::validate(&records)?;
        Ok(Self { records })
    }

    pub fn records(&self) -> &[ResourceIntent] {
        &self.records
    }

    fn validate(records: &[ResourceIntent]) -> Result<(), IntentError> {
        if records.len() > MAX_INTENTS {
            return Err(IntentError::Capacity);
        }
        for record in records {
            record.validate()?;
            if record.store_scope != records[0].store_scope {
                return Err(IntentError::MixedStore);
            }
        }
        for pair in records.windows(2) {
            match pair[0].original_id.cmp(&pair[1].original_id) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => return Err(IntentError::DuplicateOriginal),
                std::cmp::Ordering::Greater => return Err(IntentError::NonCanonical),
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, IntentError> {
        Self::validate(&self.records)?;
        let mut out =
            Vec::with_capacity(HEADER_LEN + self.records.len() * RECORD_LEN + CHECKSUM_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(self.records.len() as u32).to_be_bytes());
        out.extend_from_slice(&[0; 4]);
        for r in &self.records {
            r.append(&mut out);
        }
        let digest = Sha256::digest(&out);
        out.extend_from_slice(&digest);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, IntentError> {
        if bytes.len() > MAX_ENCODED {
            return Err(IntentError::Capacity);
        }
        if bytes.len() < HEADER_LEN + CHECKSUM_LEN || !bytes.starts_with(MAGIC) {
            return Err(IntentError::Format);
        }
        let mut header = &bytes[8..HEADER_LEN];
        let count = u32::from_be_bytes(take(&mut header)?) as usize;
        if count > MAX_INTENTS {
            return Err(IntentError::Capacity);
        }
        if take::<4>(&mut header)? != [0; 4] {
            return Err(IntentError::Format);
        }
        let end = HEADER_LEN + count * RECORD_LEN;
        if bytes.len() != end + CHECKSUM_LEN {
            return Err(IntentError::Format);
        }
        if Sha256::digest(&bytes[..end])[..] != bytes[end..] {
            return Err(IntentError::Checksum);
        }
        let mut records = Vec::with_capacity(count);
        for chunk in bytes[HEADER_LEN..end].chunks_exact(RECORD_LEN) {
            records.push(ResourceIntent::parse(chunk)?);
        }
        // Never sort untrusted serialized input: reject noncanonical order.
        Self::validate(&records)?;
        Ok(Self { records })
    }
}

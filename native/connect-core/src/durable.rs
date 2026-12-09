pub mod approved_export;
pub mod claim_anchor;
pub mod fixture_receipts;
pub mod resource_anchor;
pub mod wire;

#[cfg(test)]
pub(crate) mod batch_storage_tests;

use super::{
    snapshot, Capability, Core, Dispatch, OperationId, Outcome, PeerId, Request, Session, Start,
};
use libc::{geteuid, O_NOFOLLOW, O_NONBLOCK};
use std::cell::Cell;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_SNAPSHOT_BYTES: usize = 512 * 1024;
const LOCK_NAME: &str = "lock";
const STATE_NAME: &str = "state";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Eq, PartialEq)]
pub enum StoreError {
    Invalid,
    Busy,
    Io,
    Uncertain,
    Poisoned,
}

/// Private evidence tied to the actual authorized store and final journal
/// value. A local transport write must succeed before consuming this proof.
pub(crate) struct ResourceCompletion {
    owner: crate::runtime_admission::DurableOwner,
    intent: crate::resource_intent::ResourceIntent,
    value: u64,
}

impl ResourceCompletion {
    pub(crate) fn intent(&self) -> &crate::resource_intent::ResourceIntent {
        &self.intent
    }
}

pub struct DurableCore {
    core: Core,
    dir: PathBuf,
    dir_file: File,
    dir_id: FileId,
    lock: File,
    lock_id: FileId,
    last: Vec<u8>,
    poisoned: Cell<bool>,
    resource_anchor: Option<resource_anchor::FileResourceAnchor>,
}

impl fmt::Debug for DurableCore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DurableCore")
            .field("poisoned", &self.poisoned.get())
            .finish()
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct FileId {
    dev: u64,
    ino: u64,
}

impl FileId {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
        }
    }
}

#[derive(Eq, PartialEq)]
struct FileStamp {
    id: FileId,
    mode: u32,
    uid: u32,
    nlink: u64,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl FileStamp {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            id: FileId::from_metadata(metadata),
            mode: metadata.mode() & 0o7777,
            uid: metadata.uid(),
            nlink: metadata.nlink(),
            len: metadata.len(),
            mtime: metadata.mtime(),
            mtime_nsec: metadata.mtime_nsec(),
            ctime: metadata.ctime(),
            ctime_nsec: metadata.ctime_nsec(),
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Eq, PartialEq)]
enum Failpoint {
    BeforePublish,
    AfterPublish,
}

#[cfg(test)]
std::thread_local! {
    static FAILPOINT: Cell<Option<Failpoint>> = const { Cell::new(None) };
}

#[cfg(test)]
fn failpoint_hit(point: Failpoint) -> bool {
    FAILPOINT.with(|slot| {
        if slot.get() == Some(point) {
            slot.set(None);
            true
        } else {
            false
        }
    })
}

fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and only reads process credentials.
    unsafe { geteuid() }
}

fn map_io(_: io::Error) -> StoreError {
    StoreError::Io
}

fn map_required_io(error: io::Error) -> StoreError {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => StoreError::Invalid,
        _ => StoreError::Io,
    }
}

fn check_directory_metadata(metadata: &fs::Metadata) -> Result<(), StoreError> {
    if !metadata.file_type().is_dir()
        || metadata.uid() != effective_uid()
        || metadata.mode() & 0o7777 != 0o700
    {
        Err(StoreError::Invalid)
    } else {
        Ok(())
    }
}

fn check_private_file_metadata(metadata: &fs::Metadata) -> Result<(), StoreError> {
    if !metadata.file_type().is_file()
        || metadata.uid() != effective_uid()
        || metadata.mode() & 0o7777 != 0o600
        || metadata.nlink() != 1
    {
        Err(StoreError::Invalid)
    } else {
        Ok(())
    }
}

fn open_directory(path: &Path, expected: Option<FileId>) -> Result<(File, FileId), StoreError> {
    if !path.is_absolute() {
        return Err(StoreError::Invalid);
    }
    let path_metadata = fs::symlink_metadata(path).map_err(map_required_io)?;
    check_directory_metadata(&path_metadata)?;
    let canonical = fs::canonicalize(path).map_err(map_required_io)?;
    if canonical.as_path() != path {
        return Err(StoreError::Invalid);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
        .map_err(map_required_io)?;
    let file_metadata = file.metadata().map_err(map_io)?;
    check_directory_metadata(&file_metadata)?;
    let id = FileId::from_metadata(&file_metadata);
    if id != FileId::from_metadata(&path_metadata) {
        return Err(StoreError::Invalid);
    }
    if expected.is_some_and(|expected| id != expected) {
        return Err(StoreError::Invalid);
    }
    Ok((file, id))
}

fn revalidate_directory(path: &Path, expected: FileId, held: &File) -> Result<(), StoreError> {
    let (_, id) = open_directory(path, Some(expected))?;
    if id != expected {
        return Err(StoreError::Invalid);
    }
    let held_metadata = held.metadata().map_err(map_io)?;
    check_directory_metadata(&held_metadata)?;
    if FileId::from_metadata(&held_metadata) != expected {
        return Err(StoreError::Invalid);
    }
    Ok(())
}

fn open_private_file(path: &Path, write: bool) -> Result<File, StoreError> {
    let path_metadata = fs::symlink_metadata(path).map_err(map_required_io)?;
    check_private_file_metadata(&path_metadata)?;
    let mut options = OpenOptions::new();
    options.read(true);
    options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    if write {
        options.write(true);
    }
    let file = options.open(path).map_err(map_required_io)?;
    let file_metadata = file.metadata().map_err(map_io)?;
    check_private_file_metadata(&file_metadata)?;
    if FileId::from_metadata(&path_metadata) != FileId::from_metadata(&file_metadata) {
        return Err(StoreError::Invalid);
    }
    Ok(file)
}

fn create_lock(path: &Path) -> Result<(File, FileId), StoreError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                StoreError::Invalid
            } else {
                StoreError::Io
            }
        })?;
    let metadata = file.metadata().map_err(map_io)?;
    check_private_file_metadata(&metadata)?;
    let id = FileId::from_metadata(&metadata);
    let path_metadata = fs::symlink_metadata(path).map_err(map_required_io)?;
    check_private_file_metadata(&path_metadata)?;
    if FileId::from_metadata(&path_metadata) != id {
        return Err(StoreError::Invalid);
    }
    file.try_lock().map_err(|_| StoreError::Busy)?;
    Ok((file, id))
}

fn validate_lock(lock: &File, path: &Path, expected: FileId) -> Result<(), StoreError> {
    let held_metadata = lock.metadata().map_err(map_io)?;
    check_private_file_metadata(&held_metadata)?;
    if FileId::from_metadata(&held_metadata) != expected {
        return Err(StoreError::Invalid);
    }
    let path_metadata = fs::symlink_metadata(path).map_err(map_required_io)?;
    check_private_file_metadata(&path_metadata)?;
    if FileId::from_metadata(&path_metadata) != expected {
        return Err(StoreError::Invalid);
    }
    Ok(())
}

fn read_state(dir: &Path) -> Result<Vec<u8>, StoreError> {
    let path = dir.join(STATE_NAME);
    let file = open_private_file(&path, false)?;
    let before_metadata = file.metadata().map_err(map_io)?;
    check_private_file_metadata(&before_metadata)?;
    let before = FileStamp::from_metadata(&before_metadata);
    if before.len == 0 || before.len > MAX_SNAPSHOT_BYTES as u64 {
        return Err(StoreError::Invalid);
    }
    let mut bytes = Vec::new();
    let mut limited = (&file).take(MAX_SNAPSHOT_BYTES as u64 + 1);
    limited.read_to_end(&mut bytes).map_err(map_io)?;
    let after_metadata = file.metadata().map_err(map_io)?;
    check_private_file_metadata(&after_metadata)?;
    let after = FileStamp::from_metadata(&after_metadata);
    if before != after {
        return Err(StoreError::Invalid);
    }
    let path_metadata = fs::symlink_metadata(&path).map_err(map_required_io)?;
    check_private_file_metadata(&path_metadata)?;
    if FileStamp::from_metadata(&path_metadata) != after {
        return Err(StoreError::Invalid);
    }
    if bytes.is_empty() || bytes.len() > MAX_SNAPSHOT_BYTES || bytes.len() as u64 != before.len {
        return Err(StoreError::Invalid);
    }
    Ok(bytes)
}

fn validate_snapshot_bytes(bytes: &[u8]) -> Result<(), StoreError> {
    if bytes.is_empty() || bytes.len() > MAX_SNAPSHOT_BYTES {
        Err(StoreError::Invalid)
    } else {
        Ok(())
    }
}

fn encode_core(core: &Core) -> Result<Vec<u8>, StoreError> {
    let bytes = snapshot::encode(core).map_err(|_| StoreError::Invalid)?;
    validate_snapshot_bytes(&bytes)?;
    Ok(bytes)
}

fn cleanup_temp(path: &Path, id: FileId) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_file() && FileId::from_metadata(&metadata) == id {
        let _ = fs::remove_file(path);
    }
}

fn check_state_id(path: &Path, expected: FileId) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path).map_err(map_required_io)?;
    check_private_file_metadata(&metadata)?;
    if FileId::from_metadata(&metadata) != expected {
        return Err(StoreError::Invalid);
    }
    Ok(())
}

impl DurableCore {
    /// Read-only metadata. A missing inventory is a legacy/unprovisioned
    /// store, never proof that the host has no unresolved resources.
    pub fn resource_intent_inventory(
        &self,
    ) -> Result<Option<([u8; 32], &crate::resource_intent::IntentTable)>, StoreError> {
        self.prepare_durable()?;
        Ok(self
            .core
            .resource_intents
            .as_ref()
            .map(|(scope, table)| (*scope, table)))
    }

    /// Read the exact current provisioned snapshot checkpoint, after
    /// revalidating the persisted bytes. Never use this to silently replace
    /// a missing/stale independently retained expected startup checkpoint.
    pub fn resource_startup_checkpoint(
        &self,
    ) -> Result<crate::resource_intent::StartupCheckpoint, StoreError> {
        self.prepare_durable()?;
        self.raw_resource_checkpoint()
    }

    fn raw_resource_checkpoint(
        &self,
    ) -> Result<crate::resource_intent::StartupCheckpoint, StoreError> {
        use sha2::{Digest, Sha256};
        let (scope, _) = self
            .core
            .resource_intents
            .as_ref()
            .ok_or(StoreError::Invalid)?;
        let checkpoint = crate::resource_intent::StartupCheckpoint {
            store_scope: *scope,
            local: self.core.id,
            snapshot_digest: Sha256::digest(&self.last).into(),
        };
        if !checkpoint.valid() {
            return Err(StoreError::Invalid);
        }
        Ok(checkpoint)
    }

    /// Explicitly enroll a retained anchor. Failed enrollment poisons this
    /// store instance; a mismatch cannot silently become an unprotected path.
    pub fn attach_resource_anchor(
        &mut self,
        mut anchor: resource_anchor::FileResourceAnchor,
    ) -> Result<(), StoreError> {
        self.prepare_durable()?;
        if self.resource_anchor.is_some() {
            return Err(StoreError::Invalid);
        }
        let result = anchor
            .begin_update(self)
            .and_then(|update| update.commit(self));
        if result.is_err() {
            self.poisoned.set(true);
            return Err(StoreError::Invalid);
        }
        self.resource_anchor = Some(anchor);
        Ok(())
    }

    pub fn attached_resource_anchor_version(
        &self,
    ) -> Result<resource_anchor::ResourceAnchorVersion, StoreError> {
        self.prepare_durable()?;
        self.resource_anchor
            .as_ref()
            .ok_or(StoreError::Invalid)?
            .verify_checkpoint(self.raw_resource_checkpoint()?)
            .map_err(|_| {
                self.poisoned.set(true);
                StoreError::Poisoned
            })
    }

    /// Revalidated local store identity for startup inventory collection.
    /// This identity is not an independent anti-rollback anchor.
    pub(crate) fn resource_restore_identity(&self) -> Result<[u64; 4], StoreError> {
        self.prepare_durable()?;
        Ok([
            self.dir_id.dev,
            self.dir_id.ino,
            self.lock_id.dev,
            self.lock_id.ino,
        ])
    }

    /// Trusted local provisioning for an empty history only. This does not
    /// establish a complete host inventory or prove rollback protection.
    pub fn initialize_resource_intents(&mut self, scope: [u8; 32]) -> Result<(), StoreError> {
        self.prepare_durable()?;
        if scope == [0; 32]
            || self.core.id == [0; 32]
            || self.core.resource_intents.is_some()
            || !self.core.journal.is_empty()
            || !self.core.outbound_claims.is_empty()
        {
            return Err(StoreError::Invalid);
        }
        let table = crate::resource_intent::IntentTable::new(Vec::new())
            .map_err(|_| StoreError::Invalid)?;
        self.publish_resource_inventory(scope, table)
    }

    /// Trusted local metadata publication, not permission to dispatch.
    /// Validate capacity and all new metadata before changing the live state.
    pub fn append_resource_intent(
        &mut self,
        intent: crate::resource_intent::ResourceIntent,
    ) -> Result<(), StoreError> {
        use crate::resource_intent::{IntentState, IntentTable};
        self.prepare_durable()?;
        let (scope, table) = self
            .core
            .resource_intents
            .as_ref()
            .ok_or(StoreError::Invalid)?;
        if intent.store_scope != *scope
            || intent.target != self.core.id
            || intent.peer == self.core.id
            || intent.state != IntentState::Prepared
            || !self.core.pairings_ready
        {
            return Err(StoreError::Invalid);
        }
        let record = self
            .core
            .pairing_state(intent.peer)
            .and_then(|state| state.active_record())
            .ok_or(StoreError::Invalid)?;
        if record.generation.0 != intent.authority_generation {
            return Err(StoreError::Invalid);
        }
        if table.records().len() >= crate::resource_intent::MAX_INTENTS {
            return Err(StoreError::Invalid);
        }
        let scope = *scope;
        let mut records = table.records().to_vec();
        records.push(intent);
        let table = IntentTable::new(records).map_err(|_| StoreError::Invalid)?;
        self.publish_resource_inventory(scope, table)
    }

    fn publish_resource_inventory(
        &mut self,
        scope: [u8; 32],
        table: crate::resource_intent::IntentTable,
    ) -> Result<(), StoreError> {
        let bytes = snapshot::encode_with_resource_inventory(&self.core, scope, &table)
            .map_err(|_| StoreError::Invalid)?;
        validate_snapshot_bytes(&bytes)?;
        // Persist uses the existing checked temporary file, atomic publication,
        // fsync and poison-on-failure lifecycle. Never silently retry.
        self.persist(bytes)?;
        self.core.resource_intents = Some((scope, table));
        Ok(())
    }

    /// Derive a completion from the current persisted journal and exact
    /// prepared intent. This is not proof of remote receipt or anti-rollback.
    pub(crate) fn resource_completion(
        &self,
        owner: crate::runtime_admission::DurableOwner,
        original: OperationId,
        digest: [u8; 32],
        value: u64,
    ) -> Result<Option<ResourceCompletion>, StoreError> {
        use sha2::{Digest, Sha256};
        self.prepare_durable()?;
        let Some((scope, table)) = self.core.resource_intents.as_ref() else {
            return Ok(None);
        };
        if owner.store
            != [
                self.dir_id.dev,
                self.dir_id.ino,
                self.lock_id.dev,
                self.lock_id.ino,
            ]
        {
            return Err(StoreError::Invalid);
        }
        let Some(intent) = table.records().iter().find(|r| r.original_id == original) else {
            return Ok(None);
        };
        if intent.store_scope != *scope
            || intent.peer != owner.peer
            || intent.target != self.core.id
            || intent.authority_generation != owner.generation
            || intent.payload_digest != digest
            || intent.state != crate::resource_intent::IntentState::Prepared
        {
            return Ok(None);
        }
        let Some(record) = self.core.journal.get(&(owner.peer, original)) else {
            return Ok(None);
        };
        if record.authority_generation.map(|g| g.0) != Some(owner.generation)
            || !matches!(record.state, crate::State::Final(Outcome::Value(v)) if v == value)
        {
            return Ok(None);
        }
        let kind = match record.request.action {
            crate::Action::Read => crate::wire::Kind::Read,
            crate::Action::Write(v) => crate::wire::Kind::Write(v),
        };
        let frame = crate::wire::encode(owner.peer, self.core.id, original, kind);
        if <[u8; 32]>::from(Sha256::digest(frame)) != digest
            || !self.core.pairings_ready
            || self
                .core
                .pairing_state(owner.peer)
                .and_then(|s| s.active_record())
                .map(|r| r.generation.0)
                != Some(owner.generation)
        {
            return Ok(None);
        }
        Ok(Some(ResourceCompletion {
            owner,
            intent: intent.clone(),
            value,
        }))
    }

    /// Called only after durable session close and successful response write.
    /// Revalidate every proof field before atomically removing the intent.
    pub(crate) fn finish_resource_completion(
        &mut self,
        proof: ResourceCompletion,
    ) -> Result<(), StoreError> {
        let actual = self
            .resource_completion(
                proof.owner,
                proof.intent.original_id,
                proof.intent.payload_digest,
                proof.value,
            )?
            .ok_or(StoreError::Invalid)?;
        if actual.intent != proof.intent {
            return Err(StoreError::Invalid);
        }
        let (scope, table) = self
            .core
            .resource_intents
            .as_ref()
            .ok_or(StoreError::Invalid)?;
        let scope = *scope;
        let records = table
            .records()
            .iter()
            .filter(|r| *r != &proof.intent)
            .cloned()
            .collect();
        let table =
            crate::resource_intent::IntentTable::new(records).map_err(|_| StoreError::Invalid)?;
        self.publish_resource_inventory(scope, table)
    }

    /// Read-only recovery metadata, never an authorization or completion receipt.
    pub fn outbound_claims(
        &self,
    ) -> Result<Vec<crate::outbound_claims::OutboundClaim>, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.outbound_claims.clone())
    }

    pub fn outbound_checkpoint(
        &self,
    ) -> Result<crate::outbound_claims::ClaimCheckpoint, StoreError> {
        self.prepare_durable()?;
        Ok(crate::outbound_claims::ClaimCheckpoint::for_prefix(
            self.core.id,
            &self.core.outbound_claims,
        ))
    }

    /// Verify an independently retained minimum prefix, allowing later claims.
    /// Reconstructing this checkpoint from the same snapshot detects no rollback.
    pub fn verify_outbound_checkpoint(
        &self,
        checkpoint: crate::outbound_claims::ClaimCheckpoint,
    ) -> Result<bool, StoreError> {
        self.prepare_durable()?;
        let Some(prefix) = self.core.outbound_claims.get(..checkpoint.count as usize) else {
            return Ok(false);
        };
        Ok(crate::outbound_claims::ClaimCheckpoint::for_prefix(self.core.id, prefix) == checkpoint)
    }

    pub(crate) fn outbound_owner_id(&self) -> Result<PeerId, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.id)
    }

    // Permanently consume an original using the same atomically published
    // snapshot as pairing authority and fixture receipts. No network call may
    // follow an error, even if the publication may already have occurred.
    pub(crate) fn reserve_outbound_claim(
        &mut self,
        original: u128,
        target: PeerId,
        digest: crate::pairing::AuthorityRecordDigest,
        kind: crate::outbound_claims::ClaimKind,
        capacity: usize,
    ) -> Result<Result<(), crate::outbound_claims::ClaimError>, StoreError> {
        self.reserve_outbound_claims(&[original], target, digest, kind, capacity)
    }

    /// Consume a bounded set of explicitly admitted same-target Read originals
    /// in one existing atomic snapshot publication. Groups are all-or-none in
    /// the stored snapshot, not a success receipt or authorization to dispatch.
    /// Only an owning manager with independently confirmed checkpoint and
    /// fresh authorization may dispatch. This primitive performs no I/O to
    /// peers and never reserves speculative future operations.
    pub(crate) fn reserve_outbound_claims(
        &mut self,
        originals: &[u128],
        target: PeerId,
        digest: crate::pairing::AuthorityRecordDigest,
        kind: crate::outbound_claims::ClaimKind,
        capacity: usize,
    ) -> Result<Result<(), crate::outbound_claims::ClaimError>, StoreError> {
        use crate::outbound_claims::{ClaimError, ClaimKind, OutboundClaim, MAX_OUTBOUND_CLAIMS};
        self.prepare_durable()?;
        if originals.is_empty()
            || originals.len() > 16
            || (originals.len() > 1 && kind != ClaimKind::Read)
            || originals.contains(&0)
            || target == [0; 32]
            || target == self.core.id
            || self.core.id == [0; 32]
            || digest.0 == [0; 32]
            || !(1..=MAX_OUTBOUND_CLAIMS).contains(&capacity)
        {
            return Ok(Err(ClaimError::Invalid));
        }
        for (i, &original) in originals.iter().enumerate() {
            if originals[..i].contains(&original)
                || self
                    .core
                    .outbound_claims
                    .iter()
                    .any(|claim| claim.original_id == original)
            {
                return Ok(Err(ClaimError::Duplicate));
            }
        }
        if originals.len() > capacity.saturating_sub(self.core.outbound_claims.len()) {
            return Ok(Err(ClaimError::Full));
        }
        let Some(record) = self
            .core
            .pairing_state(target)
            .and_then(|state| state.active_record())
        else {
            return Ok(Err(ClaimError::AuthorityChanged));
        };
        let generation = record.generation;
        let remote_pin = record.remote_leaf_pin;
        let approved = self
            .core
            .check_paired_peer(target, generation, remote_pin, crate::PROTOCOL);
        if !matches!(approved, Ok(ref current) if current.local_peer.0 == self.core.id
            && current.remote_peer.0 == target && current.target.0 == self.core.id
            && current.generation == generation && generation.0 != 0 && current.digest() == digest)
        {
            return Ok(Err(ClaimError::AuthorityChanged));
        }
        let before = self.encode_current()?;
        if !snapshot::outbound_claims_fit(
            before.len(),
            !self.core.outbound_claims.is_empty(),
            originals.len(),
        ) {
            return Ok(Err(ClaimError::Full));
        }
        self.core
            .outbound_claims
            .extend(originals.iter().map(|&original_id| OutboundClaim {
                original_id,
                target,
                generation,
                authority_digest: digest,
                kind,
            }));
        self.finish_durable(before, Ok(()))
    }

    /// Configure a peer for the checked pairing path. The same private snapshot
    /// owns fixture grants, pairing metadata, generation floors, and receipts.
    pub fn configure_pairing(
        &mut self,
        peer: PeerId,
        local_pin: crate::pairing::LeafPin,
        epoch: crate::pairing::ClockEpoch,
    ) -> Result<Result<(), crate::pairing::Error>, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let result = self.core.configure_pairing(peer, local_pin, epoch);
        self.finish_durable(before, result)
    }

    /// Inputs containing authenticated peer or owner attestations may only be
    /// supplied by the trusted adapter. A returned local change is exposed only
    /// after the existing atomic snapshot publication succeeds. Local storage
    /// completion alone never establishes bilateral pairing success.
    pub fn pairing_handle(
        &mut self,
        peer: PeerId,
        action: crate::pairing::Action,
    ) -> Result<
        Result<crate::pairing_integration::PairingProgress, crate::pairing::Error>,
        StoreError,
    > {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let result = self.core.pairing_handle(peer, action);
        self.finish_durable(before, result)
    }

    /// Read the current authoritative metadata after verifying the held store.
    /// A borrowed contract cannot mutate or bypass the enclosing transaction.
    pub fn pairing_state(
        &self,
        peer: PeerId,
    ) -> Result<Option<&crate::pairing::PairingContract>, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.pairing_state(peer))
    }

    /// Resume paired execution using trusted boot/clock identity and external
    /// minimum generations. Values copied from this same replaceable snapshot
    /// do not provide protection against restoring an older valid snapshot.
    pub fn resume_pairing(
        &mut self,
        epoch: crate::pairing::ClockEpoch,
        minimum_generations: &std::collections::BTreeMap<PeerId, crate::pairing::Generation>,
    ) -> Result<Result<(), crate::pairing::Error>, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let result = self.core.resume_pairing(epoch, minimum_generations);
        self.finish_durable(before, result)
    }

    /// Verify the held store and current local pairing without allocating a
    /// session or changing the durable snapshot. Authentication remains the
    /// caller's responsibility; the returned record grants no outgoing action.
    pub fn check_paired_peer(
        &self,
        peer: PeerId,
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
        protocol: u16,
    ) -> Result<Result<crate::pairing::AuthorityRecord, Outcome>, StoreError> {
        self.prepare_durable()?;
        Ok(self
            .core
            .check_paired_peer(peer, generation, authenticated_remote_pin, protocol))
    }

    /// Admit a fresh session only after external transport authentication of
    /// this exact stable peer, leaf pin, protocol, and current authority.
    pub fn open_paired(
        &mut self,
        peer: PeerId,
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
        protocol: u16,
    ) -> Result<Result<Session, Outcome>, StoreError> {
        self.prepare_durable()?;
        Ok(self
            .core
            .open_paired(peer, generation, authenticated_remote_pin, protocol))
    }

    pub fn create(dir: &Path, id: PeerId, capacity: usize) -> Result<Self, StoreError> {
        let (dir_file, dir_id) = open_directory(dir, None)?;
        let mut entries = fs::read_dir(dir).map_err(map_io)?;
        match entries.next() {
            None => {}
            Some(Ok(_)) => return Err(StoreError::Invalid),
            Some(Err(_)) => return Err(StoreError::Io),
        }

        let lock_path = dir.join(LOCK_NAME);
        let (lock, lock_id) = create_lock(&lock_path)?;
        revalidate_directory(dir, dir_id, &dir_file)?;
        validate_lock(&lock, &lock_path, lock_id)?;
        lock.sync_all().map_err(|_| StoreError::Uncertain)?;
        dir_file.sync_all().map_err(|_| StoreError::Uncertain)?;

        let core = Core::new(id, capacity);
        let bytes = encode_core(&core)?;
        let mut store = Self {
            core,
            dir: dir.to_path_buf(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            last: Vec::new(),
            poisoned: Cell::new(false),
            resource_anchor: None,
        };
        store.persist(bytes)?;
        Ok(store)
    }

    pub fn open(dir: &Path, expected_id: PeerId) -> Result<Self, StoreError> {
        let (dir_file, dir_id) = open_directory(dir, None)?;
        let lock_path = dir.join(LOCK_NAME);
        let lock = open_private_file(&lock_path, true)?;
        let lock_metadata = lock.metadata().map_err(map_io)?;
        check_private_file_metadata(&lock_metadata)?;
        let lock_id = FileId::from_metadata(&lock_metadata);
        lock.try_lock().map_err(|_| StoreError::Busy)?;

        revalidate_directory(dir, dir_id, &dir_file)?;
        validate_lock(&lock, &lock_path, lock_id)?;
        let bytes = read_state(dir)?;
        validate_snapshot_bytes(&bytes)?;
        revalidate_directory(dir, dir_id, &dir_file)?;
        validate_lock(&lock, &lock_path, lock_id)?;

        let core = snapshot::decode(&bytes, expected_id).map_err(|_| StoreError::Invalid)?;
        Ok(Self {
            core,
            dir: dir.to_path_buf(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            last: bytes,
            poisoned: Cell::new(false),
            resource_anchor: None,
        })
    }

    pub fn enroll(&mut self, peer: PeerId) -> Result<bool, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let result = self.core.enroll(peer);
        self.finish_durable(before, result)
    }

    pub fn grant(&mut self, peer: PeerId, cap: Capability) -> Result<bool, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let result = self.core.grant(peer, cap);
        self.finish_durable(before, result)
    }

    pub fn revoke(&mut self, peer: PeerId, cap: Capability) -> Result<bool, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let result = self.core.revoke(peer, cap);
        self.finish_durable(before, result)
    }

    pub fn open_authenticated(
        &mut self,
        peer: PeerId,
        protocol: u16,
    ) -> Result<Result<Session, Outcome>, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.open_authenticated(peer, protocol))
    }

    pub fn close(&mut self, session: Session) -> Result<bool, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.close(session))
    }

    pub fn begin(&mut self, session: Session, request: Request) -> Result<Start, StoreError> {
        self.prepare_durable()?;
        // A provisioned store cannot fall back to the unaccounted fixture
        // execute path. Read-only Recover remains available separately.
        if self.core.resource_intents.is_some() {
            return Err(StoreError::Invalid);
        }
        self.begin_validated(session, request)
    }

    /// Actual paired execution seam. Publish the exact classified intent
    /// before any journal insertion or effect. Until proof-backed cleanup is
    /// integrated, an existing intent conservatively excludes all new effects
    /// in this provisioned store, including after a fresh host instance.
    pub(crate) fn begin_with_resource_intent(
        &mut self,
        session: Session,
        request: Request,
        intent: crate::resource_intent::ResourceIntent,
    ) -> Result<Start, StoreError> {
        use sha2::{Digest, Sha256};
        self.prepare_durable()?;
        let (scope, table) = self
            .core
            .resource_intents
            .as_ref()
            .ok_or(StoreError::Invalid)?;
        if !table.records().is_empty() {
            return Err(StoreError::Busy);
        }
        if intent.store_scope != *scope
            || intent.peer != session.peer
            || intent.target != self.core.id
            || intent.original_id != request.id
            || session.authority_generation.map(|g| g.0) != Some(intent.authority_generation)
            || !self.core.active(session)
            || !self.core.allowed(session, request.action)
            || self.core.journal.contains_key(&(session.peer, request.id))
        {
            return Err(StoreError::Invalid);
        }
        let kind = match request.action {
            crate::Action::Read => crate::wire::Kind::Read,
            crate::Action::Write(value) => crate::wire::Kind::Write(value),
        };
        let frame = crate::wire::encode(session.peer, self.core.id, request.id, kind);
        if intent.payload_digest != <[u8; 32]>::from(Sha256::digest(frame)) {
            return Err(StoreError::Invalid);
        }
        self.append_resource_intent(intent)?;
        self.begin_validated(session, request)
    }

    fn begin_validated(&mut self, session: Session, request: Request) -> Result<Start, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        // Only a fresh, active-session request would grow the journal.
        // Existing receipts, conflicts, revoked capability and closed-session
        // outcomes must retain the same precedence even when bytes are full.
        if self.core.active(session)
            && !self.core.journal.contains_key(&(session.peer, request.id))
            && !snapshot::inbound_record_fits(before.len(), !self.core.pairings.is_empty())
        {
            return Ok(Start::Known(Outcome::Full));
        }
        let start = self.core.begin(session, request);
        self.finish_durable(before, start)
    }

    pub fn complete(&mut self, dispatch: Dispatch) -> Result<Outcome, StoreError> {
        self.prepare_durable()?;
        let before = self.encode_current()?;
        let outcome = self.core.complete(dispatch);
        self.finish_durable(before, outcome)
    }

    pub fn recover(&self, session: Session, id: OperationId) -> Result<Outcome, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.recover(session, id))
    }

    pub fn value(&self) -> Result<u64, StoreError> {
        self.prepare_durable()?;
        Ok(self.core.value())
    }

    fn ensure_active(&self) -> Result<(), StoreError> {
        if self.poisoned.get() {
            Err(StoreError::Poisoned)
        } else {
            Ok(())
        }
    }

    fn prepare_durable(&self) -> Result<(), StoreError> {
        self.ensure_active()?;
        // Refuse even read-only receipt disclosure if the authoritative snapshot
        // or its private directory/lock no longer matches the held store.
        let result = self.revalidate().and_then(|()| {
            if read_state(&self.dir)? != self.last {
                return Err(StoreError::Poisoned);
            }
            self.revalidate()?;
            if let Some(anchor) = &self.resource_anchor {
                anchor
                    .verify_checkpoint(self.raw_resource_checkpoint()?)
                    .map_err(|_| StoreError::Poisoned)?;
            }
            Ok(())
        });
        if result.is_err() {
            self.poisoned.set(true);
        }
        result
    }

    fn encode_current(&self) -> Result<Vec<u8>, StoreError> {
        let result = encode_core(&self.core);
        if result.is_err() {
            self.poisoned.set(true);
        }
        result
    }

    fn finish_durable<T>(&mut self, before: Vec<u8>, value: T) -> Result<T, StoreError> {
        let after = match encode_core(&self.core) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.poisoned.set(true);
                return Err(error);
            }
        };
        if after != before {
            self.persist(after)?;
        }
        Ok(value)
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join(STATE_NAME)
    }

    fn revalidate(&self) -> Result<(), StoreError> {
        revalidate_directory(&self.dir, self.dir_id, &self.dir_file)?;
        validate_lock(&self.lock, &self.dir.join(LOCK_NAME), self.lock_id)
    }

    fn create_temp(&self) -> Result<(PathBuf, File, FileId), StoreError> {
        for _ in 0..256 {
            let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!(".rdc-tmp-{}-{sequence}", process::id());
            let path = self.dir.join(name);
            let file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                .open(&path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(StoreError::Io),
            };
            let metadata = match file.metadata() {
                Ok(metadata) => metadata,
                Err(_) => {
                    // Without the file identity, leave the temporary name alone.
                    return Err(StoreError::Io);
                }
            };
            let id = FileId::from_metadata(&metadata);
            if check_private_file_metadata(&metadata).is_err() {
                cleanup_temp(&path, id);
                return Err(StoreError::Io);
            }
            let path_metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    cleanup_temp(&path, id);
                    return Err(StoreError::Io);
                }
            };
            if check_private_file_metadata(&path_metadata).is_err()
                || FileId::from_metadata(&path_metadata) != id
            {
                cleanup_temp(&path, id);
                return Err(StoreError::Io);
            }
            return Ok((path, file, id));
        }
        Err(StoreError::Io)
    }

    fn persist(&mut self, bytes: Vec<u8>) -> Result<(), StoreError> {
        if self.poisoned.get() {
            return Err(StoreError::Poisoned);
        }
        let result = self.persist_with_resource_checkpoint(bytes);
        if result.is_err() {
            self.poisoned.set(true);
        }
        result
    }

    fn persist_with_resource_checkpoint(&mut self, bytes: Vec<u8>) -> Result<(), StoreError> {
        if self.resource_anchor.is_none() {
            return self.persist_inner(bytes);
        }
        self.prepare_durable()?;
        let before = self.raw_resource_checkpoint()?;
        let expected = self
            .resource_anchor
            .as_mut()
            .ok_or(StoreError::Invalid)?
            .start_publication(before)
            .map_err(|_| StoreError::Poisoned)?;
        // The anchor remains latched unusable through the snapshot publication.
        // A failure or panic cannot return this attached store to service.
        self.persist_inner(bytes)?;
        let after = self.raw_resource_checkpoint()?;
        self.resource_anchor
            .as_mut()
            .ok_or(StoreError::Invalid)?
            .finish_publication(expected, after)
            .map_err(|_| StoreError::Uncertain)
    }

    fn persist_inner(&mut self, bytes: Vec<u8>) -> Result<(), StoreError> {
        validate_snapshot_bytes(&bytes)?;
        self.revalidate()?;

        let initial = self.last.is_empty();
        if !initial {
            let current = read_state(&self.dir)?;
            if current != self.last {
                return Err(StoreError::Poisoned);
            }
        }

        self.revalidate()?;
        let (temp_path, mut temp_file, temp_id) = self.create_temp()?;
        if temp_file.write_all(&bytes).is_err() || temp_file.sync_all().is_err() {
            cleanup_temp(&temp_path, temp_id);
            return Err(StoreError::Io);
        }
        let temp_metadata = match temp_file.metadata() {
            Ok(metadata) => metadata,
            Err(_) => {
                cleanup_temp(&temp_path, temp_id);
                return Err(StoreError::Io);
            }
        };
        if check_private_file_metadata(&temp_metadata).is_err()
            || FileId::from_metadata(&temp_metadata) != temp_id
        {
            cleanup_temp(&temp_path, temp_id);
            return Err(StoreError::Io);
        }
        if let Err(error) = self.revalidate() {
            cleanup_temp(&temp_path, temp_id);
            return Err(error);
        }
        if let Err(error) = check_state_id(&temp_path, temp_id) {
            cleanup_temp(&temp_path, temp_id);
            return Err(error);
        }
        if !initial {
            match read_state(&self.dir) {
                Ok(current) if current == self.last => {}
                Ok(_) => {
                    cleanup_temp(&temp_path, temp_id);
                    return Err(StoreError::Poisoned);
                }
                Err(error) => {
                    cleanup_temp(&temp_path, temp_id);
                    return Err(error);
                }
            }
        }
        #[cfg(test)]
        if failpoint_hit(Failpoint::BeforePublish) {
            cleanup_temp(&temp_path, temp_id);
            return Err(StoreError::Io);
        }

        let state_path = self.state_path();
        if initial {
            if fs::hard_link(&temp_path, &state_path).is_err() {
                cleanup_temp(&temp_path, temp_id);
                return Err(StoreError::Io);
            }
            // Crash window: dying after this link but before the unlink below
            // leaves nlink == 2. Reopen rejects it and never auto-repairs.
            if fs::remove_file(&temp_path).is_err() {
                return Err(StoreError::Uncertain);
            }
        } else if fs::rename(&temp_path, &state_path).is_err() {
            cleanup_temp(&temp_path, temp_id);
            return Err(StoreError::Io);
        }

        if self.revalidate().is_err() || check_state_id(&state_path, temp_id).is_err() {
            return Err(StoreError::Uncertain);
        }
        match read_state(&self.dir) {
            Ok(ref published) if published == &bytes => {}
            _ => return Err(StoreError::Uncertain),
        }
        #[cfg(test)]
        if failpoint_hit(Failpoint::AfterPublish) {
            return Err(StoreError::Uncertain);
        }
        if self.dir_file.sync_all().is_err() {
            return Err(StoreError::Uncertain);
        }
        self.last = bytes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Action;
    use std::fs::DirBuilder;
    use std::os::unix::fs::DirBuilderExt;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);
    const A: PeerId = [0x42; 32];
    const B: PeerId = [0x43; 32];

    struct FixtureDir(PathBuf, FileId);

    impl FixtureDir {
        fn new() -> Self {
            let base = fs::canonicalize(std::env::temp_dir()).unwrap();
            for _ in 0..256 {
                let sequence = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
                let path = base.join(format!(
                    "rdc-durable-failpoint-{}-{sequence}",
                    process::id()
                ));
                match DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => {
                        let metadata = fs::symlink_metadata(&path).unwrap();
                        check_directory_metadata(&metadata).unwrap();
                        return Self(path, FileId::from_metadata(&metadata));
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("private fixture directory: {error}"),
                }
            }
            panic!("no unique fixture directory");
        }
    }

    impl Drop for FixtureDir {
        fn drop(&mut self) {
            if let Ok(metadata) = fs::symlink_metadata(&self.0) {
                if check_directory_metadata(&metadata).is_ok()
                    && FileId::from_metadata(&metadata) == self.1
                {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
        }
    }

    fn request(id: u8, value: u64) -> Request {
        Request {
            id: [id; 16],
            action: Action::Write(value),
            digest: [id; 32],
        }
    }

    fn setup(dir: &FixtureDir, grant: bool) -> (DurableCore, Session) {
        FAILPOINT.with(|slot| slot.set(None));
        let mut store = DurableCore::create(&dir.0, A, 16).unwrap();
        assert!(store.enroll(B).unwrap());
        if grant {
            assert!(store.grant(B, Capability::WriteFixture).unwrap());
        }
        let session = store
            .open_authenticated(B, crate::PROTOCOL)
            .unwrap()
            .unwrap();
        (store, session)
    }

    fn reopen(dir: &FixtureDir) -> (DurableCore, Session) {
        let mut store = DurableCore::open(&dir.0, A).unwrap();
        let session = store
            .open_authenticated(B, crate::PROTOCOL)
            .unwrap()
            .unwrap();
        (store, session)
    }

    fn arm(point: Failpoint) {
        FAILPOINT.with(|slot| slot.set(Some(point)));
    }

    fn assert_poisoned(store: &mut DurableCore, session: Session, id: OperationId) {
        assert_eq!(store.value(), Err(StoreError::Poisoned));
        assert_eq!(store.recover(session, id), Err(StoreError::Poisoned));
        assert_eq!(store.close(session), Err(StoreError::Poisoned));
    }

    #[test]
    fn failed_reservation_before_publish_never_exposes_dispatch() {
        let dir = FixtureDir::new();
        let (mut store, session) = setup(&dir, true);
        let original = request(1, 41);
        let before = read_state(&dir.0).unwrap();
        arm(Failpoint::BeforePublish);
        assert_eq!(store.begin(session, original), Err(StoreError::Io));
        assert_poisoned(&mut store, session, original.id);
        assert_eq!(read_state(&dir.0).unwrap(), before);
        drop(store);
        let (store, fresh) = reopen(&dir);
        assert_eq!(store.recover(fresh, original.id).unwrap(), Outcome::Unknown);
        assert_eq!(store.value().unwrap(), 0);
    }

    #[test]
    fn failed_reservation_after_publish_retains_uncertain() {
        let dir = FixtureDir::new();
        let (mut store, session) = setup(&dir, true);
        let original = request(2, 41);
        arm(Failpoint::AfterPublish);
        assert_eq!(store.begin(session, original), Err(StoreError::Uncertain));
        assert_poisoned(&mut store, session, original.id);
        drop(store);
        let (mut store, fresh) = reopen(&dir);
        assert_eq!(
            store.recover(fresh, original.id).unwrap(),
            Outcome::Uncertain
        );
        assert_eq!(
            store.begin(fresh, original).unwrap(),
            Start::Known(Outcome::Uncertain)
        );
        assert_eq!(store.value().unwrap(), 0);
    }

    #[test]
    fn failed_completion_before_publish_preserves_pending() {
        let dir = FixtureDir::new();
        let (mut store, session) = setup(&dir, true);
        let original = request(3, 42);
        let Start::Dispatch(dispatch) = store.begin(session, original).unwrap() else {
            panic!("reservation expected");
        };
        let before = read_state(&dir.0).unwrap();
        arm(Failpoint::BeforePublish);
        assert_eq!(store.complete(dispatch), Err(StoreError::Io));
        assert_poisoned(&mut store, session, original.id);
        assert_eq!(read_state(&dir.0).unwrap(), before);
        drop(store);
        let (mut store, fresh) = reopen(&dir);
        assert_eq!(
            store.recover(fresh, original.id).unwrap(),
            Outcome::Uncertain
        );
        assert_eq!(
            store.begin(fresh, original).unwrap(),
            Start::Known(Outcome::Uncertain)
        );
        assert_eq!(store.value().unwrap(), 0);
    }

    #[test]
    fn failed_completion_after_publish_recovers_original_result() {
        let dir = FixtureDir::new();
        let (mut store, session) = setup(&dir, true);
        let original = request(4, 42);
        let Start::Dispatch(dispatch) = store.begin(session, original).unwrap() else {
            panic!("reservation expected");
        };
        arm(Failpoint::AfterPublish);
        assert_eq!(store.complete(dispatch), Err(StoreError::Uncertain));
        assert_poisoned(&mut store, session, original.id);
        drop(store);
        let (mut store, fresh) = reopen(&dir);
        assert_eq!(
            store.recover(fresh, original.id).unwrap(),
            Outcome::Value(42)
        );
        assert_eq!(
            store.begin(fresh, original).unwrap(),
            Start::Known(Outcome::Value(42))
        );
        let Start::Dispatch(next) = store.begin(fresh, request(5, 7)).unwrap() else {
            panic!("fresh reservation expected");
        };
        assert_eq!(store.complete(next).unwrap(), Outcome::Value(7));
        assert_eq!(
            store.recover(fresh, original.id).unwrap(),
            Outcome::Value(42)
        );
        assert_eq!(store.value().unwrap(), 7);
    }

    #[test]
    fn failed_denial_before_publish_does_not_expose_a_receipt() {
        let dir = FixtureDir::new();
        let (mut store, session) = setup(&dir, false);
        let original = request(6, 42);
        arm(Failpoint::BeforePublish);
        assert_eq!(store.begin(session, original), Err(StoreError::Io));
        assert_poisoned(&mut store, session, original.id);
        drop(store);
        let (mut store, fresh) = reopen(&dir);
        assert!(store.grant(B, Capability::WriteFixture).unwrap());
        assert_eq!(store.recover(fresh, original.id).unwrap(), Outcome::Unknown);
        assert_eq!(store.value().unwrap(), 0);
    }

    #[test]
    fn failed_denial_after_publish_cannot_become_authorized_by_regrant() {
        let dir = FixtureDir::new();
        let (mut store, session) = setup(&dir, false);
        let original = request(7, 42);
        arm(Failpoint::AfterPublish);
        assert_eq!(store.begin(session, original), Err(StoreError::Uncertain));
        assert_poisoned(&mut store, session, original.id);
        drop(store);
        let (mut store, fresh) = reopen(&dir);
        assert!(store.grant(B, Capability::WriteFixture).unwrap());
        assert_eq!(store.recover(fresh, original.id).unwrap(), Outcome::Denied);
        assert_eq!(
            store.begin(fresh, original).unwrap(),
            Start::Known(Outcome::Denied)
        );
        assert_eq!(store.value().unwrap(), 0);
    }
}

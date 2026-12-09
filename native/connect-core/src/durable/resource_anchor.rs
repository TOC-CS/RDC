//! Separate resource checkpoint record. The owner must protect this location
//! independently of snapshot rollback. A separate directory on the same
//! volume does not establish an independent rollback domain.
//! Explicit update brackets fail closed on interruption or mismatch.
use super::claim_anchor::{create_temp, io_error, separate_directory, store_error};
use super::{
    check_private_file_metadata, check_state_id, cleanup_temp, create_lock, open_private_file,
    revalidate_directory, validate_lock, DurableCore, FileId, FileStamp, LOCK_NAME, STATE_NAME,
};
use crate::connection_manager::persistent::AnchorError;
use crate::resource_intent::StartupCheckpoint;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
const MAGIC: &[u8; 8] = b"RDCCRAN1";
const RECORD_LEN: usize = 144;
const CHECKSUM_OFFSET: usize = 112;
type Record = [u8; RECORD_LEN];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceAnchorVersion {
    pub generation: u64,
    pub checkpoint: StartupCheckpoint,
}
fn encode(value: ResourceAnchorVersion) -> Result<Record, AnchorError> {
    if value.generation == 0 || !value.checkpoint.valid() {
        return Err(AnchorError::Invalid);
    }
    let mut bytes = [0; RECORD_LEN];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8..16].copy_from_slice(&value.generation.to_be_bytes());
    bytes[16..48].copy_from_slice(&value.checkpoint.local);
    bytes[48..80].copy_from_slice(&value.checkpoint.store_scope);
    bytes[80..112].copy_from_slice(&value.checkpoint.snapshot_digest);
    let checksum = Sha256::digest(&bytes[..CHECKSUM_OFFSET]);
    bytes[CHECKSUM_OFFSET..].copy_from_slice(&checksum);
    Ok(bytes)
}
fn decode(bytes: &Record) -> Result<ResourceAnchorVersion, AnchorError> {
    let value = ResourceAnchorVersion {
        generation: u64::from_be_bytes(bytes[8..16].try_into().map_err(|_| AnchorError::Invalid)?),
        checkpoint: StartupCheckpoint {
            local: bytes[16..48].try_into().map_err(|_| AnchorError::Invalid)?,
            store_scope: bytes[48..80].try_into().map_err(|_| AnchorError::Invalid)?,
            snapshot_digest: bytes[80..112]
                .try_into()
                .map_err(|_| AnchorError::Invalid)?,
        },
    };
    if encode(value)? != *bytes {
        return Err(AnchorError::Invalid);
    }
    Ok(value)
}
fn read_record(path: &Path, expected: Option<FileId>) -> Result<(FileId, Record), AnchorError> {
    let mut file = open_private_file(path, false).map_err(store_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    check_private_file_metadata(&metadata).map_err(store_error)?;
    let id = FileId::from_metadata(&metadata);
    if expected.is_some_and(|old| old != id) || metadata.len() != RECORD_LEN as u64 {
        return Err(AnchorError::Invalid);
    }
    let before = FileStamp::from_metadata(&metadata);
    let mut bytes = [0; RECORD_LEN];
    file.read_exact(&mut bytes).map_err(io_error)?;
    let after = file.metadata().map_err(io_error)?;
    check_private_file_metadata(&after).map_err(store_error)?;
    let at_path = fs::symlink_metadata(path).map_err(io_error)?;
    check_private_file_metadata(&at_path).map_err(store_error)?;
    if FileStamp::from_metadata(&after) != before || FileStamp::from_metadata(&at_path) != before {
        return Err(AnchorError::Invalid);
    }
    Ok((id, bytes))
}

/// Exclusive owner-scoped checkpoint file. Opening never recreates a record.
/// A mismatched store is allowed for diagnosis only; begin_update refuses it.
pub struct FileResourceAnchor {
    dir: PathBuf,
    dir_file: File,
    dir_id: FileId,
    lock: File,
    lock_id: FileId,
    store_dir: PathBuf,
    store_dir_id: FileId,
    local: [u8; 32],
    scope: [u8; 32],
    current: Option<(FileId, Record)>,
    poisoned: bool,
}

impl FileResourceAnchor {
    pub fn provision_empty(store: &DurableCore, dir: &Path) -> Result<Self, AnchorError> {
        let checkpoint = store.resource_startup_checkpoint().map_err(store_error)?;
        if !store.core.journal.is_empty()
            || !store.core.outbound_claims.is_empty()
            || !store
                .core
                .resource_intents
                .as_ref()
                .ok_or(AnchorError::Invalid)?
                .1
                .records()
                .is_empty()
        {
            return Err(AnchorError::Invalid);
        }
        let (dir_file, dir_id) = separate_directory(store, dir)?;
        match fs::read_dir(dir).map_err(io_error)?.next() {
            None => {}
            Some(Ok(_)) => return Err(AnchorError::Invalid),
            Some(Err(e)) => return Err(io_error(e)),
        }
        let (lock, lock_id) = create_lock(&dir.join(LOCK_NAME)).map_err(store_error)?;
        let mut anchor = Self {
            dir: dir.to_path_buf(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            store_dir: store.dir.clone(),
            store_dir_id: store.dir_id,
            local: checkpoint.local,
            scope: checkpoint.store_scope,
            current: None,
            poisoned: true,
        };
        anchor.boundary()?;
        anchor.lock.sync_all().map_err(|_| AnchorError::Uncertain)?;
        anchor
            .dir_file
            .sync_all()
            .map_err(|_| AnchorError::Uncertain)?;
        anchor.publish(encode(ResourceAnchorVersion {
            generation: 1,
            checkpoint,
        })?)?;
        Ok(anchor)
    }

    pub fn open(store: &DurableCore, dir: &Path) -> Result<Self, AnchorError> {
        let checkpoint = store.resource_startup_checkpoint().map_err(store_error)?;
        let (dir_file, dir_id) = separate_directory(store, dir)?;
        let lock = open_private_file(&dir.join(LOCK_NAME), true).map_err(store_error)?;
        let lock_id = FileId::from_metadata(&lock.metadata().map_err(io_error)?);
        lock.try_lock().map_err(|_| AnchorError::Unavailable)?;
        let mut anchor = Self {
            dir: dir.to_path_buf(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            store_dir: store.dir.clone(),
            store_dir_id: store.dir_id,
            local: checkpoint.local,
            scope: checkpoint.store_scope,
            current: None,
            poisoned: true,
        };
        anchor.boundary()?;
        let state_path = dir.join(STATE_NAME);
        let (id, bytes) = read_record(&state_path, None)?;
        if id == lock_id {
            return Err(AnchorError::Invalid);
        }
        let value = decode(&bytes)?;
        if value.checkpoint.local != anchor.local || value.checkpoint.store_scope != anchor.scope {
            return Err(AnchorError::Invalid);
        }
        let file = open_private_file(&state_path, true).map_err(store_error)?;
        if FileId::from_metadata(&file.metadata().map_err(io_error)?) != id {
            return Err(AnchorError::Invalid);
        }
        file.sync_all().map_err(|_| AnchorError::Uncertain)?;
        anchor
            .dir_file
            .sync_all()
            .map_err(|_| AnchorError::Uncertain)?;
        anchor.boundary()?;
        if read_record(&state_path, Some(id))? != (id, bytes) {
            return Err(AnchorError::Invalid);
        }
        anchor.current = Some((id, bytes));
        anchor.poisoned = false;
        Ok(anchor)
    }

    fn boundary(&self) -> Result<(), AnchorError> {
        revalidate_directory(&self.dir, self.dir_id, &self.dir_file).map_err(store_error)?;
        validate_lock(&self.lock, &self.dir.join(LOCK_NAME), self.lock_id).map_err(store_error)
    }

    fn read_current(&self) -> Result<ResourceAnchorVersion, AnchorError> {
        self.boundary()?;
        let (id, bytes) = self.current.ok_or(AnchorError::Invalid)?;
        let (observed, readback) = read_record(&self.dir.join(STATE_NAME), Some(id))?;
        self.boundary()?;
        if observed != id || readback != bytes {
            return Err(AnchorError::Invalid);
        }
        let value = decode(&readback)?;
        if value.checkpoint.local != self.local || value.checkpoint.store_scope != self.scope {
            return Err(AnchorError::Invalid);
        }
        Ok(value)
    }
    pub fn load(&mut self) -> Result<ResourceAnchorVersion, AnchorError> {
        if self.poisoned {
            return Err(AnchorError::Unavailable);
        }
        self.poisoned = true;
        let value = self.read_current()?;
        self.poisoned = false;
        Ok(value)
    }
    fn store_checkpoint(&self, store: &DurableCore) -> Result<StartupCheckpoint, AnchorError> {
        let checkpoint = store.resource_startup_checkpoint().map_err(store_error)?;
        if checkpoint.local != self.local
            || checkpoint.store_scope != self.scope
            || store.dir != self.store_dir
            || store.dir_id != self.store_dir_id
        {
            return Err(AnchorError::Conflict);
        }
        let (_, id) = separate_directory(store, &self.dir)?;
        if id != self.dir_id {
            return Err(AnchorError::Invalid);
        }
        Ok(checkpoint)
    }
    /// Begin only against the exact current store and checkpoint.
    /// The trusted owner must exclusively control the store mutation until
    /// commit; this bracket is not an execution authorization.
    pub fn begin_update(
        &mut self,
        store: &DurableCore,
    ) -> Result<ResourceAnchorUpdate<'_>, AnchorError> {
        if self.poisoned {
            return Err(AnchorError::Unavailable);
        }
        self.poisoned = true;
        let expected = self.read_current()?;
        if self.store_checkpoint(store)? != expected.checkpoint {
            return Err(AnchorError::Conflict);
        }
        if expected.generation == u64::MAX {
            return Err(AnchorError::Invalid);
        }
        Ok(ResourceAnchorUpdate {
            anchor: self,
            expected,
        })
    }
    /// Internal lifecycle boundary; caller holds the exact enrolled store.
    /// Validate persisted anchor on every protected read.
    pub(super) fn verify_checkpoint(
        &self,
        actual: StartupCheckpoint,
    ) -> Result<ResourceAnchorVersion, AnchorError> {
        if self.poisoned {
            return Err(AnchorError::Unavailable);
        }
        let expected = self.read_current()?;
        if expected.checkpoint != actual {
            return Err(AnchorError::Conflict);
        }
        Ok(expected)
    }

    pub(super) fn start_publication(
        &mut self,
        actual: StartupCheckpoint,
    ) -> Result<ResourceAnchorVersion, AnchorError> {
        let expected = self.verify_checkpoint(actual)?;
        self.poisoned = true;
        if expected.generation == u64::MAX {
            return Err(AnchorError::Invalid);
        }
        Ok(expected)
    }

    pub(super) fn finish_publication(
        &mut self,
        expected: ResourceAnchorVersion,
        actual: StartupCheckpoint,
    ) -> Result<(), AnchorError> {
        if !self.poisoned
            || self.read_current()? != expected
            || actual.local != self.local
            || actual.store_scope != self.scope
        {
            return Err(AnchorError::Conflict);
        }
        if actual == expected.checkpoint {
            self.poisoned = false;
            return Ok(());
        }
        let generation = expected
            .generation
            .checked_add(1)
            .ok_or(AnchorError::Invalid)?;
        self.publish(encode(ResourceAnchorVersion {
            generation,
            checkpoint: actual,
        })?)
    }

    fn publish(&mut self, bytes: Record) -> Result<(), AnchorError> {
        self.poisoned = true;
        self.boundary()?;
        if self.current.is_some() {
            self.read_current()?;
        }
        let (path, mut file, id) = create_temp(&self.dir)?;
        let prepared = (|| {
            file.write_all(&bytes).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            let metadata = file.metadata().map_err(io_error)?;
            check_private_file_metadata(&metadata).map_err(store_error)?;
            if FileId::from_metadata(&metadata) != id
                || read_record(&path, Some(id))? != (id, bytes)
            {
                return Err(AnchorError::Invalid);
            }
            self.boundary()?;
            if self.current.is_some() {
                self.read_current()?;
            }
            check_state_id(&path, id).map_err(store_error)?;
            Ok(())
        })();
        if let Err(error) = prepared {
            cleanup_temp(&path, id);
            return Err(error);
        }
        #[cfg(test)]
        if super::failpoint_hit(super::Failpoint::BeforePublish) {
            cleanup_temp(&path, id);
            return Err(AnchorError::Unavailable);
        }
        let state = self.dir.join(STATE_NAME);
        if self.current.is_none() {
            // No replacement of existing or partially provisioned state.
            if fs::hard_link(&path, &state).is_err() {
                cleanup_temp(&path, id);
                return Err(AnchorError::Uncertain);
            }
            // The two-link crash window is rejected by the normal open path.
            if fs::remove_file(&path).is_err() {
                return Err(AnchorError::Uncertain);
            }
        } else {
            // Never replay a publication whose outcome may be ambiguous.
            fs::rename(&path, &state).map_err(|_| AnchorError::Uncertain)?;
        }
        #[cfg(test)]
        if super::failpoint_hit(super::Failpoint::AfterPublish) {
            return Err(AnchorError::Uncertain);
        }
        let confirmed = (|| {
            self.boundary()?;
            if read_record(&state, Some(id))? != (id, bytes) {
                return Err(AnchorError::Invalid);
            }
            self.dir_file.sync_all().map_err(io_error)?;
            self.boundary()?;
            if read_record(&state, Some(id))? != (id, bytes) {
                return Err(AnchorError::Invalid);
            }
            Ok(())
        })();
        if confirmed.is_err() {
            return Err(AnchorError::Uncertain);
        }
        self.current = Some((id, bytes));
        self.poisoned = false;
        Ok(())
    }
}
/// Non-cloneable update bracket. Abandonment leaves the held anchor poisoned.
/// Reopening never adopts a newer snapshot automatically.
#[must_use]
pub struct ResourceAnchorUpdate<'a> {
    anchor: &'a mut FileResourceAnchor,
    expected: ResourceAnchorVersion,
}
impl ResourceAnchorUpdate<'_> {
    pub fn commit(self, store: &DurableCore) -> Result<(), AnchorError> {
        let actual = self.anchor.store_checkpoint(store)?;
        if self.anchor.read_current()? != self.expected {
            return Err(AnchorError::Conflict);
        }
        if actual == self.expected.checkpoint {
            self.anchor.poisoned = false;
            return Ok(());
        }
        let generation = self
            .expected
            .generation
            .checked_add(1)
            .ok_or(AnchorError::Invalid)?;
        self.anchor.publish(encode(ResourceAnchorVersion {
            generation,
            checkpoint: actual,
        })?)
    }
}

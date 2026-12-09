//! Private, owner-scoped, separately located durable claim checkpoint.
//!
//! Explicit provisioning is only for a fresh empty claim history. Opening
//! never creates or repairs metadata. The caller must protect this directory
//! independently of snapshot rollback; two paths on one volume do not protect
//! against restoration of that entire volume. This is nonsecret metadata,
//! not a credential, remote receipt, or authorization.

use super::{
    check_private_file_metadata, check_state_id, cleanup_temp, create_lock, open_directory,
    open_private_file, revalidate_directory, validate_lock, DurableCore, FileId, FileStamp,
    StoreError, LOCK_NAME, STATE_NAME, TEMP_COUNTER,
};
use crate::connection_manager::persistent::{AnchorError, ClaimAnchor, GroupClaimAnchor};
use crate::outbound_claims::{ClaimCheckpoint, MAX_OUTBOUND_CLAIMS};
use crate::PeerId;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::Ordering;

const MAGIC: &[u8; 8] = b"RDCCANC1";
const RECORD_LEN: usize = 108;
const CHECKSUM_OFFSET: usize = 76;

type Record = [u8; RECORD_LEN];

pub(super) fn store_error(error: StoreError) -> AnchorError {
    match error {
        StoreError::Invalid => AnchorError::Invalid,
        StoreError::Uncertain => AnchorError::Uncertain,
        StoreError::Busy | StoreError::Io | StoreError::Poisoned => AnchorError::Unavailable,
    }
}
pub(super) fn io_error(_: io::Error) -> AnchorError {
    AnchorError::Unavailable
}

fn valid(local: PeerId, checkpoint: ClaimCheckpoint) -> bool {
    local != [0; 32]
        && checkpoint.count as usize <= MAX_OUTBOUND_CLAIMS
        && checkpoint.digest != [0; 32]
        && (checkpoint.count != 0 || checkpoint == ClaimCheckpoint::empty(local))
}
fn encode(local: PeerId, checkpoint: ClaimCheckpoint) -> Result<Record, AnchorError> {
    if !valid(local, checkpoint) {
        return Err(AnchorError::Invalid);
    }
    let mut bytes = [0; RECORD_LEN];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8..40].copy_from_slice(&local);
    bytes[40..44].copy_from_slice(&checkpoint.count.to_be_bytes());
    bytes[44..CHECKSUM_OFFSET].copy_from_slice(&checkpoint.digest);
    let sum = Sha256::digest(&bytes[..CHECKSUM_OFFSET]);
    bytes[CHECKSUM_OFFSET..].copy_from_slice(&sum);
    Ok(bytes)
}
fn decode(local: PeerId, bytes: &Record) -> Result<ClaimCheckpoint, AnchorError> {
    let checkpoint = ClaimCheckpoint {
        count: u32::from_be_bytes(bytes[40..44].try_into().map_err(|_| AnchorError::Invalid)?),
        digest: bytes[44..CHECKSUM_OFFSET]
            .try_into()
            .map_err(|_| AnchorError::Invalid)?,
    };
    if encode(local, checkpoint)? != *bytes {
        return Err(AnchorError::Invalid);
    }
    Ok(checkpoint)
}

// The parent validates effective ownership, exact private mode and nlink=1.
// Recheck identity and metadata across a bounded exact read, including the
// path after reading. No arbitrary-size read or special-file blocking.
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

pub(super) fn separate_directory(
    store: &DurableCore,
    dir: &Path,
) -> Result<(File, FileId), AnchorError> {
    // Existing Core directory has already passed the private, canonical path
    // checks; confirm it again through its held handle before binding.
    store.outbound_owner_id().map_err(store_error)?;
    let (file, id) = open_directory(dir, None).map_err(store_error)?;
    if id == store.dir_id || dir.starts_with(&store.dir) || store.dir.starts_with(dir) {
        return Err(AnchorError::Invalid);
    }
    Ok((file, id))
}

pub(super) fn create_temp(dir: &Path) -> Result<(PathBuf, File, FileId), AnchorError> {
    for _ in 0..256 {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".rdc-anchor-tmp-{}-{sequence}", process::id()));
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error(error)),
        };
        let metadata = file.metadata().map_err(io_error)?;
        let id = FileId::from_metadata(&metadata);
        if check_private_file_metadata(&metadata).is_err() || check_state_id(&path, id).is_err() {
            cleanup_temp(&path, id);
            return Err(AnchorError::Invalid);
        }
        return Ok((path, file, id));
    }
    Err(AnchorError::Unavailable)
}

/// Holds the existing exclusive private-directory lock for its entire lifetime.
/// The embedding host must authenticate the owner before using the backend.
pub struct FileClaimAnchor {
    dir: PathBuf,
    dir_file: File,
    dir_id: FileId,
    lock: File,
    lock_id: FileId,
    local: PeerId,
    store_dir: PathBuf,
    store_dir_id: FileId,
    current: Option<(FileId, Record)>,
    poisoned: bool,
}

impl FileClaimAnchor {
    /// Explicitly provisions a new, already-created empty private directory.
    /// Never reconstruct a missing anchor from an established snapshot.
    pub fn provision_empty(store: &DurableCore, dir: &Path) -> Result<Self, AnchorError> {
        let local = store.outbound_owner_id().map_err(store_error)?;
        let checkpoint = store.outbound_checkpoint().map_err(store_error)?;
        if local == [0; 32] || checkpoint != ClaimCheckpoint::empty(local) {
            return Err(AnchorError::Invalid);
        }
        let (dir_file, dir_id) = separate_directory(store, dir)?;
        let mut entries = fs::read_dir(dir).map_err(io_error)?;
        match entries.next() {
            None => {}
            Some(Ok(_)) => return Err(AnchorError::Invalid),
            Some(Err(error)) => return Err(io_error(error)),
        }
        let (lock, lock_id) = create_lock(&dir.join(LOCK_NAME)).map_err(store_error)?;
        let mut anchor = Self {
            dir: dir.to_path_buf(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            local,
            store_dir: store.dir.clone(),
            store_dir_id: store.dir_id,
            current: None,
            poisoned: true,
        };
        anchor.boundary()?;
        anchor.lock.sync_all().map_err(|_| AnchorError::Uncertain)?;
        anchor
            .dir_file
            .sync_all()
            .map_err(|_| AnchorError::Uncertain)?;
        anchor.publish(encode(local, checkpoint)?)?;
        Ok(anchor)
    }

    /// Opens existing metadata only. A checkpoint mismatch remains visible
    /// for diagnosis; the strict connection owner refuses dispatch on it.
    pub fn open(store: &DurableCore, dir: &Path) -> Result<Self, AnchorError> {
        let local = store.outbound_owner_id().map_err(store_error)?;
        if local == [0; 32] {
            return Err(AnchorError::Invalid);
        }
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
            local,
            store_dir: store.dir.clone(),
            store_dir_id: store.dir_id,
            current: None,
            poisoned: true,
        };
        anchor.boundary()?;
        let state_path = dir.join(STATE_NAME);
        let (id, bytes) = read_record(&state_path, None)?;
        if id == lock_id {
            return Err(AnchorError::Invalid);
        }
        decode(local, &bytes)?;
        // Reconfirm persistence on reopen, including recovery of an earlier
        // unacknowledged publication. Never advance or reconstruct a record.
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

    /// A retained backend cannot be substituted into a different opened Core.
    /// Full rollback-domain separation remains a host configuration requirement.
    pub fn matches_store(&mut self, store: &DurableCore) -> Result<(), AnchorError> {
        if self.poisoned {
            return Err(AnchorError::Unavailable);
        }
        if store.outbound_owner_id().map_err(store_error)? != self.local
            || store.dir != self.store_dir
            || store.dir_id != self.store_dir_id
        {
            return Err(AnchorError::Invalid);
        }
        self.poisoned = true;
        let (_, id) = separate_directory(store, &self.dir)?;
        if id != self.dir_id {
            return Err(AnchorError::Invalid);
        }
        self.read_current()?;
        self.poisoned = false;
        Ok(())
    }

    fn boundary(&self) -> Result<(), AnchorError> {
        revalidate_directory(&self.dir, self.dir_id, &self.dir_file).map_err(store_error)?;
        validate_lock(&self.lock, &self.dir.join(LOCK_NAME), self.lock_id).map_err(store_error)
    }

    fn read_current(&self) -> Result<ClaimCheckpoint, AnchorError> {
        self.boundary()?;
        let (id, bytes) = self.current.ok_or(AnchorError::Invalid)?;
        let (observed, readback) = read_record(&self.dir.join(STATE_NAME), Some(id))?;
        self.boundary()?;
        if observed != id || readback != bytes {
            return Err(AnchorError::Invalid);
        }
        decode(self.local, &readback)
    }

    fn checked_current(&mut self) -> Result<ClaimCheckpoint, AnchorError> {
        if self.poisoned {
            return Err(AnchorError::Unavailable);
        }
        // Latch before I/O: even a panic cannot leave the old gate usable.
        self.poisoned = true;
        let value = self.read_current()?;
        self.poisoned = false;
        Ok(value)
    }

    // Single and grouped transitions share precisely one publication boundary.
    // The caller's gate verifies the ordered full snapshot digest. The file
    // backend independently checks the owner, count delta and retained CAS.
    fn advance_exact(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
        additional: u32,
    ) -> Result<(), AnchorError> {
        if local != self.local
            || !(1..=16).contains(&additional)
            || !valid(local, expected)
            || !valid(local, next)
            || expected.count.checked_add(additional) != Some(next.count)
        {
            return Err(AnchorError::Invalid);
        }
        if self.checked_current()? != expected {
            return Err(AnchorError::Conflict);
        }
        self.publish(encode(local, next)?)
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

impl ClaimAnchor for FileClaimAnchor {
    fn load(&mut self, local: PeerId) -> Result<ClaimCheckpoint, AnchorError> {
        if local != self.local {
            return Err(AnchorError::Invalid);
        }
        self.checked_current()
    }

    fn compare_and_advance(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
    ) -> Result<(), AnchorError> {
        self.advance_exact(local, expected, next, 1)
    }

    fn group_advance(&mut self, additional: u32) -> Option<&mut dyn GroupClaimAnchor> {
        if !self.poisoned && (2..=16).contains(&additional) {
            Some(self)
        } else {
            None
        }
    }
}

impl GroupClaimAnchor for FileClaimAnchor {
    fn compare_and_advance_group(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
        additional: u32,
    ) -> Result<(), AnchorError> {
        if !(2..=16).contains(&additional) {
            return Err(AnchorError::Invalid);
        }
        self.advance_exact(local, expected, next, additional)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            let base = std::env::temp_dir().canonicalize().unwrap();
            loop {
                let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let p = base.join(format!("rdc-anchor-failpoint-{}-{n}", process::id()));
                match fs::DirBuilder::new().mode(0o700).create(&p) {
                    Ok(()) => return Self(p),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("fixture: {e}"),
                }
            }
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    const LOCAL: PeerId = [66; 32];

    #[test]
    fn before_publication_failure_preserves_previous_record_and_latches() {
        let core = Dir::new();
        let ext = Dir::new();
        let store = DurableCore::create(&core.0, LOCAL, 8).unwrap();
        let mut anchor = FileClaimAnchor::provision_empty(&store, &ext.0).unwrap();
        let prev = ClaimCheckpoint::empty(LOCAL);
        let next = ClaimCheckpoint {
            count: 1,
            digest: [7; 32],
        };
        let before = fs::read(ext.0.join(STATE_NAME)).unwrap();
        super::super::FAILPOINT.with(|slot| slot.set(Some(super::super::Failpoint::BeforePublish)));
        assert_eq!(
            anchor.compare_and_advance(LOCAL, prev, next),
            Err(AnchorError::Unavailable)
        );
        assert_eq!(fs::read(ext.0.join(STATE_NAME)).unwrap(), before);
        assert!(anchor.load(LOCAL).is_err());
        assert!(anchor.compare_and_advance(LOCAL, prev, next).is_err());
        drop(anchor);
        let mut reopened = FileClaimAnchor::open(&store, &ext.0).unwrap();
        assert_eq!(reopened.load(LOCAL).unwrap(), prev);
    }

    #[test]
    fn after_publication_failure_retains_visible_record_and_never_retries() {
        let core = Dir::new();
        let ext = Dir::new();
        let store = DurableCore::create(&core.0, LOCAL, 8).unwrap();
        let mut anchor = FileClaimAnchor::provision_empty(&store, &ext.0).unwrap();
        let prev = ClaimCheckpoint::empty(LOCAL);
        let next = ClaimCheckpoint {
            count: 1,
            digest: [7; 32],
        };
        super::super::FAILPOINT.with(|slot| slot.set(Some(super::super::Failpoint::AfterPublish)));
        assert_eq!(
            anchor.compare_and_advance(LOCAL, prev, next),
            Err(AnchorError::Uncertain)
        );
        assert!(anchor.load(LOCAL).is_err());
        assert!(anchor.compare_and_advance(LOCAL, prev, next).is_err());
        drop(anchor);
        let mut reopened = FileClaimAnchor::open(&store, &ext.0).unwrap();
        assert_eq!(reopened.load(LOCAL).unwrap(), next);
        assert_eq!(
            reopened.compare_and_advance(LOCAL, prev, next),
            Err(AnchorError::Conflict)
        );
    }
    #[test]
    fn grouped_publication_faults_never_acknowledge_partial_records() {
        for after in [false, true] {
            let core = Dir::new();
            let ext = Dir::new();
            let store = DurableCore::create(&core.0, LOCAL, 32).unwrap();
            let mut anchor = FileClaimAnchor::provision_empty(&store, &ext.0).unwrap();
            let prev = ClaimCheckpoint::empty(LOCAL);
            let next = ClaimCheckpoint {
                count: 16,
                digest: [11; 32],
            };
            let old = fs::read(ext.0.join(STATE_NAME)).unwrap();
            let fault = if after {
                super::super::Failpoint::AfterPublish
            } else {
                super::super::Failpoint::BeforePublish
            };
            super::super::FAILPOINT.with(|slot| slot.set(Some(fault)));
            let expected = if after {
                AnchorError::Uncertain
            } else {
                AnchorError::Unavailable
            };
            assert_eq!(
                anchor.compare_and_advance_group(LOCAL, prev, next, 16),
                Err(expected)
            );
            assert!(anchor.group_advance(16).is_none());
            assert!(anchor.load(LOCAL).is_err());
            assert!(anchor
                .compare_and_advance_group(LOCAL, prev, next, 16)
                .is_err());
            let actual = fs::read(ext.0.join(STATE_NAME)).unwrap();
            if after {
                assert_ne!(actual, old);
            } else {
                assert_eq!(actual, old);
            }
            drop(anchor);
            let mut reopened = FileClaimAnchor::open(&store, &ext.0).unwrap();
            assert_eq!(
                reopened.load(LOCAL).unwrap(),
                if after { next } else { prev }
            );
            if after {
                assert_eq!(
                    reopened.compare_and_advance_group(LOCAL, prev, next, 16),
                    Err(AnchorError::Conflict)
                );
            }
        }
    }
}

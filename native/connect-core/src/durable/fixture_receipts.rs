//! Bounded, owner-scoped append-only fixture receipt journal.
//! Reserve and sync BEFORE dispatch; append terminal evidence AFTER dispatch.
//! Pending or uncertain receipts permanently block new reservations until a
//! separately qualified reconciliation design exists. Opening never creates,
//! repairs, truncates, retries, or infers an external effect. The host must
//! authenticate the owner and keep this directory outside rollback exposure.
//! Checksums detect corruption, not malicious edits or complete rollback.
use super::{
    check_private_file_metadata, create_lock, open_directory, open_private_file,
    revalidate_directory, validate_lock, FileId, FileStamp, StoreError, LOCK_NAME,
};
use crate::PeerId;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const NAME: &str = "fixture-receipts";
const MAGIC: &[u8; 8] = b"RDCFJNL1";
const HEADER: usize = 76;
const RECORD: usize = 89;
pub const MAX_ORIGINALS: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Receipt {
    Pending,
    Confirmed(u64),
    Uncertain(Option<u64>),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    /// Host-supplied canonical operation/target/route/authority digest.
    /// This correlation field is not an authentication or consent proof.
    pub binding: [u8; 32],
    pub receipt: Receipt,
}
#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Store(StoreError),
    Invalid,
    Duplicate,
    Full,
    Unresolved,
    NotPending,
    Poisoned,
}
impl From<StoreError> for Error {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
fn io(_: std::io::Error) -> Error {
    Error::Store(StoreError::Io)
}
fn uncertain(_: std::io::Error) -> Error {
    Error::Store(StoreError::Uncertain)
}

fn header(owner: PeerId, capacity: usize) -> Result<Vec<u8>, Error> {
    if owner == [0; 32] || !(1..=MAX_ORIGINALS).contains(&capacity) {
        return Err(Error::Invalid);
    }
    let mut b = Vec::with_capacity(HEADER);
    b.extend_from_slice(MAGIC);
    b.extend_from_slice(&owner);
    b.extend_from_slice(&(capacity as u32).to_be_bytes());
    b.extend_from_slice(&Sha256::digest(&b));
    Ok(b)
}

fn record(previous: &[u8], original: u128, entry: Entry) -> Vec<u8> {
    let mut b = Vec::with_capacity(RECORD);
    b.extend_from_slice(&original.to_be_bytes());
    b.extend_from_slice(&entry.binding);
    let (tag, value) = match entry.receipt {
        Receipt::Pending => (0, 0),
        Receipt::Confirmed(v) => (1, v),
        Receipt::Uncertain(None) => (2, 0),
        Receipt::Uncertain(Some(v)) => (3, v),
    };
    b.push(tag);
    b.extend_from_slice(&value.to_be_bytes());
    let mut h = Sha256::new();
    h.update(b"RDC-fixture-receipt-v1");
    h.update(&previous[previous.len() - 32..]);
    h.update(&b);
    b.extend_from_slice(&h.finalize());
    b
}
fn decode(owner: PeerId, bytes: &[u8]) -> Result<(usize, BTreeMap<u128, Entry>), Error> {
    if bytes.len() < HEADER || !(bytes.len() - HEADER).is_multiple_of(RECORD) {
        return Err(Error::Invalid);
    }
    let capacity =
        u32::from_be_bytes(bytes[40..44].try_into().map_err(|_| Error::Invalid)?) as usize;
    if bytes[..HEADER] != header(owner, capacity)? || bytes.len() > HEADER + 2 * capacity * RECORD {
        return Err(Error::Invalid);
    }
    let mut entries = BTreeMap::new();
    let mut unresolved = false;
    for offset in (HEADER..bytes.len()).step_by(RECORD) {
        let row = &bytes[offset..offset + RECORD];
        let original = u128::from_be_bytes(row[..16].try_into().map_err(|_| Error::Invalid)?);
        let binding: [u8; 32] = row[16..48].try_into().map_err(|_| Error::Invalid)?;
        let v = u64::from_be_bytes(row[49..57].try_into().map_err(|_| Error::Invalid)?);
        let receipt = match row[48] {
            0 if v == 0 => Receipt::Pending,
            1 => Receipt::Confirmed(v),
            2 if v == 0 => Receipt::Uncertain(None),
            3 => Receipt::Uncertain(Some(v)),
            _ => return Err(Error::Invalid),
        };
        let entry = Entry { binding, receipt };
        if original == 0 || binding == [0; 32] || record(&bytes[..offset], original, entry) != row {
            return Err(Error::Invalid);
        }
        if receipt == Receipt::Pending {
            if entries.len() >= capacity || unresolved || entries.insert(original, entry).is_some()
            {
                return Err(Error::Invalid);
            }
            unresolved = true;
        } else {
            let old = entries.get_mut(&original).ok_or(Error::Invalid)?;
            if old.receipt != Receipt::Pending || old.binding != binding {
                return Err(Error::Invalid);
            }
            *old = entry;
            unresolved = !matches!(entry.receipt, Receipt::Confirmed(_));
        }
    }
    Ok((capacity, entries))
}

pub struct Journal {
    dir: PathBuf,
    dir_file: File,
    dir_id: FileId,
    lock: File,
    lock_id: FileId,
    file_id: FileId,
    owner: PeerId,
    capacity: usize,
    bytes: Vec<u8>,
    entries: BTreeMap<u128, Entry>,
    poisoned: bool,
    active: Option<u128>,
}
impl Journal {
    /// The journal's immutable owner identifier. Not an authentication proof.
    pub fn owner_id(&self) -> PeerId {
        self.owner
    }

    /// Explicit provisioning only in a fresh, already-created private directory.
    pub fn provision(dir: &Path, owner: PeerId, capacity: usize) -> Result<Self, Error> {
        let bytes = header(owner, capacity)?;
        let (dir_file, dir_id) = open_directory(dir, None)?;
        if fs::read_dir(dir).map_err(io)?.next().is_some() {
            return Err(Error::Invalid);
        }
        let (lock, lock_id) = create_lock(&dir.join(LOCK_NAME))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(NAME))
            .map_err(io)?;
        let meta = file.metadata().map_err(io)?;
        check_private_file_metadata(&meta)?;
        let file_id = FileId::from_metadata(&meta);
        file.write_all(&bytes).map_err(uncertain)?;
        file.sync_all().map_err(uncertain)?;
        lock.sync_all().map_err(uncertain)?;
        dir_file.sync_all().map_err(uncertain)?;
        let j = Self {
            dir: dir.into(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            file_id,
            owner,
            capacity,
            bytes,
            entries: BTreeMap::new(),
            poisoned: false,
            active: None,
        };
        j.check()?;
        Ok(j)
    }
    /// Read existing history only; preserve unresolved receipts on reopen.
    pub fn open(dir: &Path, owner: PeerId) -> Result<Self, Error> {
        Self::open_expected(dir, owner, None)
    }

    fn open_expected(dir: &Path, owner: PeerId, expected: Option<FileId>) -> Result<Self, Error> {
        let (dir_file, dir_id) = open_directory(dir, expected)?;
        let lock = open_private_file(&dir.join(LOCK_NAME), true)?;
        let lock_id = FileId::from_metadata(&lock.metadata().map_err(io)?);
        lock.try_lock()
            .map_err(|_| Error::Store(StoreError::Busy))?;
        let file = open_private_file(&dir.join(NAME), true)?;
        let meta = file.metadata().map_err(io)?;
        check_private_file_metadata(&meta)?;
        let file_id = FileId::from_metadata(&meta);
        if file_id == lock_id {
            return Err(Error::Invalid);
        }
        let bytes = Self::read_exact_history(dir, file_id)?;
        let (capacity, entries) = decode(owner, &bytes)?;
        file.sync_all().map_err(uncertain)?;
        dir_file.sync_all().map_err(uncertain)?;
        let j = Self {
            dir: dir.into(),
            dir_file,
            dir_id,
            lock,
            lock_id,
            file_id,
            owner,
            capacity,
            bytes,
            entries,
            poisoned: false,
            active: None,
        };
        j.check()?;
        Ok(j)
    }
    fn read_exact_history(dir: &Path, id: FileId) -> Result<Vec<u8>, Error> {
        let mut f = open_private_file(&dir.join(NAME), false)?;
        let m = f.metadata().map_err(io)?;
        check_private_file_metadata(&m)?;
        if FileId::from_metadata(&m) != id || m.len() > (HEADER + 2 * MAX_ORIGINALS * RECORD) as u64
        {
            return Err(Error::Invalid);
        }
        let stamp = FileStamp::from_metadata(&m);
        let mut b = vec![0; m.len() as usize];
        f.read_exact(&mut b).map_err(io)?;
        let after = f.metadata().map_err(io)?;
        let path = fs::symlink_metadata(dir.join(NAME)).map_err(io)?;
        check_private_file_metadata(&after)?;
        check_private_file_metadata(&path)?;
        if stamp != FileStamp::from_metadata(&after) || stamp != FileStamp::from_metadata(&path) {
            return Err(Error::Invalid);
        }
        Ok(b)
    }
    fn boundary(&self) -> Result<(), Error> {
        revalidate_directory(&self.dir, self.dir_id, &self.dir_file)?;
        validate_lock(&self.lock, &self.dir.join(LOCK_NAME), self.lock_id)?;
        Ok(())
    }
    fn check(&self) -> Result<(), Error> {
        self.boundary()?;
        if Self::read_exact_history(&self.dir, self.file_id)? != self.bytes {
            return Err(Error::Invalid);
        }
        self.boundary()
    }
    fn append(&mut self, original: u128, entry: Entry) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        self.poisoned = true;
        self.check()?;
        // The full retained history was decoded on open and every prior
        // append was checked against exact readback. Validate just the new
        // transition here, preserving the same on-disk hash chain.
        if original == 0 || entry.binding == [0; 32] {
            return Err(Error::Invalid);
        }
        match entry.receipt {
            Receipt::Pending => {
                if self.entries.len() >= self.capacity
                    || self.entries.contains_key(&original)
                    || self
                        .entries
                        .values()
                        .any(|e| !matches!(e.receipt, Receipt::Confirmed(_)))
                {
                    return Err(Error::Invalid);
                }
            }
            _ => {
                if self.entries.get(&original)
                    != Some(&Entry {
                        binding: entry.binding,
                        receipt: Receipt::Pending,
                    })
                {
                    return Err(Error::Invalid);
                }
            }
        }
        let next = record(&self.bytes, original, entry);
        if self.bytes.len() + next.len() > HEADER + 2 * self.capacity * RECORD {
            return Err(Error::Invalid);
        }
        let mut f = OpenOptions::new()
            .append(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.dir.join(NAME))
            .map_err(io)?;
        let m = f.metadata().map_err(io)?;
        check_private_file_metadata(&m)?;
        if FileId::from_metadata(&m) != self.file_id || m.len() != self.bytes.len() as u64 {
            return Err(Error::Invalid);
        }
        f.write_all(&next).map_err(uncertain)?;
        f.sync_all().map_err(uncertain)?;
        self.boundary()?;
        let readback = Self::read_exact_history(&self.dir, self.file_id)?;
        if readback.len() != self.bytes.len() + next.len()
            || readback[..self.bytes.len()] != self.bytes
            || readback[self.bytes.len()..] != next
        {
            return Err(Error::Invalid);
        }
        self.bytes = readback;
        self.entries.insert(original, entry);
        self.poisoned = false;
        Ok(())
    }
    pub fn receipt(&mut self, original: u128) -> Result<Option<Entry>, Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        self.poisoned = true;
        self.check()?;
        self.poisoned = false;
        Ok(self.entries.get(&original).copied())
    }
    pub fn reserve(&mut self, original: u128, binding: [u8; 32]) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if original == 0 || binding == [0; 32] {
            return Err(Error::Invalid);
        }
        if self.entries.contains_key(&original) {
            return Err(Error::Duplicate);
        }
        if self
            .entries
            .values()
            .any(|e| !matches!(e.receipt, Receipt::Confirmed(_)))
        {
            return Err(Error::Unresolved);
        }
        if self.entries.len() >= self.capacity {
            return Err(Error::Full);
        }
        self.append(
            original,
            Entry {
                binding,
                receipt: Receipt::Pending,
            },
        )?;
        self.active = Some(original);
        Ok(())
    }
    /// Only the immediate original owner may record authenticated terminal
    /// evidence. Recovery reads the recorded receipt; it must not redispatch.
    pub fn finish(
        &mut self,
        original: u128,
        binding: [u8; 32],
        receipt: Receipt,
    ) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if self.active != Some(original)
            || receipt == Receipt::Pending
            || self.entries.get(&original)
                != Some(&Entry {
                    binding,
                    receipt: Receipt::Pending,
                })
        {
            return Err(Error::NotPending);
        }
        // Only a live reservation in this instance may be finalized.
        // A reopened pending operation has no active marker.
        self.active = None;
        self.append(original, Entry { binding, receipt })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "rdc-fc4-receipt-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    const OWNER: PeerId = [1; 32];
    const BIND: [u8; 32] = [2; 32];
    #[test]
    fn complete_capacity_history_recovers_and_rejects_invalid_transitions() {
        let mut bytes = header(OWNER, MAX_ORIGINALS).unwrap();
        for id in 1..=MAX_ORIGINALS as u128 {
            let row = record(
                &bytes,
                id,
                Entry {
                    binding: BIND,
                    receipt: Receipt::Pending,
                },
            );
            bytes.extend_from_slice(&row);
            let row = record(
                &bytes,
                id,
                Entry {
                    binding: BIND,
                    receipt: Receipt::Confirmed(id as u64),
                },
            );
            bytes.extend_from_slice(&row);
        }
        let start = std::time::Instant::now();
        for _ in 0..20 {
            let (capacity, entries) = decode(OWNER, &bytes).unwrap();
            assert_eq!(capacity, MAX_ORIGINALS);
            assert_eq!(entries.len(), MAX_ORIGINALS);
            assert_eq!(
                entries[&(MAX_ORIGINALS as u128)].receipt,
                Receipt::Confirmed(MAX_ORIGINALS as u64)
            );
        }
        println!(
            "FC4_FULL_HISTORY_20_DECODE_US={}",
            start.elapsed().as_micros()
        );
        let mut invalid = header(OWNER, 8).unwrap();
        let row = record(
            &invalid,
            1,
            Entry {
                binding: BIND,
                receipt: Receipt::Pending,
            },
        );
        invalid.extend_from_slice(&row);
        for (id, entry) in [
            (
                2,
                Entry {
                    binding: BIND,
                    receipt: Receipt::Pending,
                },
            ),
            (
                2,
                Entry {
                    binding: BIND,
                    receipt: Receipt::Confirmed(1),
                },
            ),
            (
                1,
                Entry {
                    binding: [3; 32],
                    receipt: Receipt::Confirmed(1),
                },
            ),
        ] {
            let mut trial = invalid.clone();
            trial.extend_from_slice(&record(&invalid, id, entry));
            assert_eq!(decode(OWNER, &trial), Err(Error::Invalid));
        }
    }

    #[test]
    fn incremental_receipts_match_full_decode_on_every_transition() {
        let t = Temp::new();
        let mut j = Journal::provision(&t.0, OWNER, 32).unwrap();
        for id in 1..=32u128 {
            j.reserve(id, BIND).unwrap();
            assert_eq!(decode(OWNER, &j.bytes).unwrap().1, j.entries);
            j.finish(id, BIND, Receipt::Confirmed(id as u64)).unwrap();
            assert_eq!(decode(OWNER, &j.bytes).unwrap().1, j.entries);
        }
        assert_eq!(j.reserve(33, BIND), Err(Error::Full));
        drop(j);
        let mut j = Journal::open(&t.0, OWNER).unwrap();
        for id in 1..=32u128 {
            assert_eq!(
                j.receipt(id).unwrap().unwrap().receipt,
                Receipt::Confirmed(id as u64)
            );
            assert_eq!(j.reserve(id, BIND), Err(Error::Duplicate));
        }
    }

    #[test]
    fn confirmed_original_survives_reopen_and_cannot_replay() {
        let t = Temp::new();
        let mut j = Journal::provision(&t.0, OWNER, 2).unwrap();
        j.reserve(1, BIND).unwrap();
        assert_eq!(
            j.finish(1, [3; 32], Receipt::Confirmed(8)),
            Err(Error::NotPending)
        );
        j.finish(1, BIND, Receipt::Confirmed(7)).unwrap();
        assert!(matches!(
            Journal::open(&t.0, OWNER),
            Err(Error::Store(StoreError::Busy))
        ));
        drop(j);
        let mut j = Journal::open(&t.0, OWNER).unwrap();
        assert_eq!(
            j.receipt(1).unwrap(),
            Some(Entry {
                binding: BIND,
                receipt: Receipt::Confirmed(7)
            })
        );
        assert_eq!(j.reserve(1, BIND), Err(Error::Duplicate));
        j.reserve(2, BIND).unwrap();
        j.finish(2, BIND, Receipt::Confirmed(9)).unwrap();
        assert_eq!(j.reserve(3, BIND), Err(Error::Full));
    }
    #[test]
    fn pending_and_uncertain_survive_restart_without_new_dispatch() {
        for outcome in [
            Receipt::Pending,
            Receipt::Uncertain(Some(42)),
            Receipt::Uncertain(None),
        ] {
            let t = Temp::new();
            let mut j = Journal::provision(&t.0, OWNER, 4).unwrap();
            j.reserve(1, BIND).unwrap();
            if outcome != Receipt::Pending {
                j.finish(1, BIND, outcome).unwrap();
            }
            drop(j);
            let mut j = Journal::open(&t.0, OWNER).unwrap();
            assert_eq!(j.receipt(1).unwrap().unwrap().receipt, outcome);
            assert_eq!(j.reserve(1, BIND), Err(Error::Duplicate));
            assert_eq!(j.reserve(2, BIND), Err(Error::Unresolved));
            assert_eq!(
                j.finish(1, BIND, Receipt::Confirmed(99)),
                Err(Error::NotPending)
            );
            assert_eq!(j.receipt(1).unwrap().unwrap().receipt, outcome);
        }
    }
    #[test]
    fn tampering_and_partial_record_fail_closed() {
        let t = Temp::new();
        let mut j = Journal::provision(&t.0, OWNER, 4).unwrap();
        j.reserve(1, BIND).unwrap();
        let mut f = OpenOptions::new()
            .append(true)
            .open(t.0.join(NAME))
            .unwrap();
        f.write_all(&[3]).unwrap();
        f.sync_all().unwrap();
        assert!(j.receipt(1).is_err());
        assert_eq!(j.reserve(2, BIND), Err(Error::Poisoned));
        drop(j);
        assert!(Journal::open(&t.0, OWNER).is_err());
    }
    #[test]
    fn owner_mismatch_and_missing_history_never_provision() {
        let t = Temp::new();
        assert!(Journal::open(&t.0, OWNER).is_err());
        assert!(fs::read_dir(&t.0).unwrap().next().is_none());
        let j = Journal::provision(&t.0, OWNER, 4).unwrap();
        drop(j);
        assert!(Journal::open(&t.0, [9; 32]).is_err());
        assert!(Journal::provision(&t.0, OWNER, 4).is_err());
    }
}

pub mod mirrored;

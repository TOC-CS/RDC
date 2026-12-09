//! Explicit, private, bounded export storage. No peer selects a path.
//! The host must protect this directory against removal or rollback. Never
//! initialize on open failure. A torn or pending reservation cannot be retried.
use super::{
    fixture_receipts::{Journal, Receipt},
    open_directory, open_private_file, revalidate_directory, FileId, FileStamp,
};
use crate::PeerId;
use sha2::{Digest, Sha256};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub const MAX_BYTES: usize = 65_536;
const CAPACITY: usize = 32;
type Result<T> = std::result::Result<T, &'static str>;

pub struct ExportStore {
    dir: PathBuf,
    held: File,
    id: FileId,
    journal: Journal,
}

impl ExportStore {
    /// Explicit local setup only. Never replace an existing history.
    pub fn provision(root: &Path, owner: PeerId) -> Result<()> {
        if owner == [0; 32] {
            return Err("owner");
        }
        let (parent, _) = open_directory(root, None).map_err(|_| "private-root")?;
        let dir = root.join("export");
        DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| "new-export-required")?;
        let (held, _) = open_directory(&dir, None).map_err(|_| "export-directory")?;
        let journal = dir.join("history");
        DirBuilder::new()
            .mode(0o700)
            .create(&journal)
            .map_err(|_| "history-directory")?;
        Journal::provision(&journal, owner, CAPACITY).map_err(|_| "history-provision")?;
        held.sync_all()
            .and_then(|_| parent.sync_all())
            .map_err(|_| "setup-sync")
    }

    pub fn open(root: &Path, owner: PeerId) -> Result<Self> {
        open_directory(root, None).map_err(|_| "private-root")?;
        let dir = root.join("export");
        let (held, id) = open_directory(&dir, None).map_err(|_| "export-directory")?;
        let journal = Journal::open(&dir.join("history"), owner).map_err(|_| "history-open")?;
        Ok(Self {
            dir,
            held,
            id,
            journal,
        })
    }

    fn check(&self) -> Result<()> {
        revalidate_directory(&self.dir, self.id, &self.held).map_err(|_| "export-changed")
    }

    fn load(&self, path: &Path, digest: [u8; 32]) -> Result<Vec<u8>> {
        self.check()?;
        let f = open_private_file(path, false).map_err(|_| "private-file")?;
        let stamp = || {
            f.metadata()
                .map(|m| FileStamp::from_metadata(&m))
                .map_err(|_| "metadata")
        };
        let before = stamp()?;
        let mut bytes = Vec::new();
        (&f).take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "read")?;
        if bytes.len() > MAX_BYTES
            || stamp()? != before
            || <[u8; 32]>::from(Sha256::digest(&bytes)) != digest
        {
            return Err("content-mismatch");
        }
        self.check()?;
        Ok(bytes)
    }

    pub(crate) fn resolve(
        &mut self,
        owner: PeerId,
        peer: PeerId,
        original: u128,
        digest: [u8; 32],
        recover: bool,
    ) -> Result<Vec<u8>> {
        if owner != self.journal.owner_id() || owner == peer || peer == [0; 32] || original == 0 {
            return Err("export-authority");
        }
        self.check()?;
        let mut h = Sha256::new();
        h.update(b"rdc.export.read/1\0");
        h.update(owner);
        h.update(peer);
        h.update(original.to_be_bytes());
        h.update(digest);
        let binding: [u8; 32] = h.finalize().into();
        let result = self.dir.join(format!("{original:032x}.bin"));
        let known = self
            .journal
            .receipt(original)
            .map_err(|_| "history-check")?;
        if recover {
            let entry = known.ok_or("unknown-original")?;
            if entry.binding != binding {
                return Err("original-mismatch");
            }
            let Receipt::Confirmed(size) = entry.receipt else {
                return Err("unresolved-original");
            };
            let bytes = self.load(&result, digest)?;
            if bytes.len() as u64 != size {
                return Err("retained-size");
            }
            return Ok(bytes);
        }
        if known.is_some() {
            return Err("original-already-reserved");
        }
        // No source access before the synced reservation. Errors after this
        // point leave a consumed original even if no response ever arrived.
        self.journal
            .reserve(original, binding)
            .map_err(|_| "reserve")?;
        let bytes = self.load(&self.dir.join("shared.bin"), digest)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&result)
            .map_err(|_| "retain-create")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| self.held.sync_all())
            .map_err(|_| "retain-sync")?;
        if self.load(&result, digest)? != bytes {
            return Err("retained-readback");
        }
        self.journal
            .finish(original, binding, Receipt::Confirmed(bytes.len() as u64))
            .map_err(|_| "commit")?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };
    const OWNER: PeerId = [1; 32];
    const PEER: PeerId = [2; 32];
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Root(PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn setup() -> Root {
        let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "rdc-export-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        DirBuilder::new().mode(0o700).create(&p).unwrap();
        let root = Root(p);
        ExportStore::provision(&root.0, OWNER).unwrap();
        root
    }
    fn put(root: &Root, bytes: &[u8]) -> [u8; 32] {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.0.join("export/shared.bin"))
            .unwrap();
        file.write_all(bytes).unwrap();
        Sha256::digest(bytes).into()
    }
    #[test]
    fn exact_peer_original_and_digest_required_even_after_restart() {
        let root = setup();
        let digest = put(&root, b"approved");
        let mut store = ExportStore::open(&root.0, OWNER).unwrap();
        assert_eq!(
            store.resolve(OWNER, PEER, 17, digest, false).unwrap(),
            b"approved"
        );
        drop(store);
        fs::remove_file(root.0.join("export/shared.bin")).unwrap();
        assert!(ExportStore::open(&root.0, [3; 32]).is_err());
        let mut store = ExportStore::open(&root.0, OWNER).unwrap();
        for (peer, id, hash) in [
            ([3; 32], 17, digest),
            (PEER, 18, digest),
            (PEER, 17, [4; 32]),
        ] {
            assert!(store.resolve(OWNER, peer, id, hash, true).is_err());
        }
        assert_eq!(
            store.resolve(OWNER, PEER, 17, digest, true).unwrap(),
            b"approved"
        );
        assert!(store.resolve(OWNER, PEER, 17, digest, false).is_err());
    }
    #[test]
    fn pending_survives_restart_and_source_restoration() {
        let root = setup();
        let digest = Sha256::digest(b"later").into();
        let mut store = ExportStore::open(&root.0, OWNER).unwrap();
        assert!(store.resolve(OWNER, PEER, 18, digest, false).is_err());
        drop(store);
        put(&root, b"later");
        let mut store = ExportStore::open(&root.0, OWNER).unwrap();
        assert_eq!(
            store.resolve(OWNER, PEER, 18, digest, true),
            Err("unresolved-original")
        );
        assert_eq!(
            store.resolve(OWNER, PEER, 18, digest, false),
            Err("original-already-reserved")
        );
        assert!(!root.0.join(format!("export/{:032x}.bin", 18)).exists());
    }
    #[test]
    fn oversized_or_linked_source_cannot_be_exported() {
        for linked in [false, true] {
            let root = setup();
            let digest = if linked {
                let d = put(&root, b"linked");
                fs::hard_link(root.0.join("export/shared.bin"), root.0.join("alias")).unwrap();
                d
            } else {
                put(&root, &vec![1; MAX_BYTES + 1])
            };
            let mut store = ExportStore::open(&root.0, OWNER).unwrap();
            assert!(store.resolve(OWNER, PEER, 19, digest, false).is_err());
            assert!(store.resolve(OWNER, PEER, 19, digest, true).is_err());
        }
    }
}

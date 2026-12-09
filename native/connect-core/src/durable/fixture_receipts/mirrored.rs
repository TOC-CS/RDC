//! Strict matching receipt histories in two explicitly separate private
//! directories. Both must acknowledge each transition before proceeding.
//! A mismatch is never repaired or replayed. The host must independently
//! provision/protect rollback domains; two directories alone cannot defeat
//! rollback of an entire volume or a malicious owner.
use super::super::{open_directory, FileId};
use super::{Entry, Error, Journal, Receipt};
use crate::PeerId;
use std::path::PathBuf;

/// Exact existing private directory identity furnished by a trusted host.
/// The host must independently establish owner approval and distinct physical
/// backing. Never construct from remote request paths or discovery metadata.
/// Device/inode identity may change on remount; require fresh host validation.
pub struct ApprovedRoot {
    path: PathBuf,
    expected: FileId,
}
impl ApprovedRoot {
    pub fn from_trusted_host(path: PathBuf, device: u64, inode: u64) -> Result<Self, MirrorError> {
        if !path.is_absolute() || device == 0 || inode == 0 {
            return Err(MirrorError::Identity);
        }
        Ok(Self {
            path,
            expected: FileId {
                dev: device,
                ino: inode,
            },
        })
    }
    fn check(&self) -> Result<(), MirrorError> {
        open_directory(&self.path, Some(self.expected)).map_err(Error::from)?;
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum MirrorError {
    Journal(Error),
    Identity,
    SameFilesystem,
    Diverged,
    Stopped,
}
impl From<Error> for MirrorError {
    fn from(error: Error) -> Self {
        Self::Journal(error)
    }
}

/// Owns both exclusive locks. Opening requires an exact full-history match.
/// A partial publication latches this instance and prevents new effects.
/// Reopening after a mismatch must fail; no automatic reconciliation exists.
pub struct MirroredJournal {
    primary: Journal,
    witness: Journal,
    stopped: bool,
}
impl MirroredJournal {
    pub fn new(primary: Journal, witness: Journal) -> Result<Self, MirrorError> {
        if primary.owner != witness.owner
            || primary.dir_id == witness.dir_id
            || primary.file_id == witness.file_id
            || primary.dir.starts_with(&witness.dir)
            || witness.dir.starts_with(&primary.dir)
        {
            return Err(MirrorError::Identity);
        }
        let mut pair = Self {
            primary,
            witness,
            stopped: false,
        };
        pair.verify()?;
        Ok(pair)
    }
    /// Require different native filesystem device identifiers in addition
    /// to exact matching private histories. This is a conservative local
    /// prerequisite, not proof of separate physical media or administrative
    /// rollback domains. The trusted host must independently verify backing.
    /// No fallback to the weaker constructor on rejection.
    pub fn new_distinct_filesystems(
        primary: Journal,
        witness: Journal,
    ) -> Result<Self, MirrorError> {
        if primary.dir_id.dev == witness.dir_id.dev {
            return Err(MirrorError::SameFilesystem);
        }
        Self::new(primary, witness)
    }

    /// Admission opens only previously provisioned journals, never creates,
    /// repairs, or downgrades storage. Both expected roots must still match
    /// when the exclusive journal locks are acquired.
    pub fn open_protected(
        owner: PeerId,
        primary: &ApprovedRoot,
        witness: &ApprovedRoot,
    ) -> Result<Self, MirrorError> {
        if owner == [0; 32] {
            return Err(MirrorError::Identity);
        }
        primary.check()?;
        witness.check()?;
        if primary.expected.dev == witness.expected.dev {
            return Err(MirrorError::SameFilesystem);
        }
        let a = Journal::open_expected(&primary.path, owner, Some(primary.expected))?;
        let b = Journal::open_expected(&witness.path, owner, Some(witness.expected))?;
        Self::new_distinct_filesystems(a, b)
    }

    pub fn owner_id(&self) -> PeerId {
        self.primary.owner_id()
    }
    fn exact(&self) -> Result<(), MirrorError> {
        self.primary.check()?;
        self.witness.check()?;
        if self.primary.poisoned
            || self.witness.poisoned
            || self.primary.bytes != self.witness.bytes
            || self.primary.active != self.witness.active
        {
            return Err(MirrorError::Diverged);
        }
        Ok(())
    }
    fn verify(&mut self) -> Result<(), MirrorError> {
        if self.stopped {
            return Err(MirrorError::Stopped);
        }
        self.stopped = true;
        self.exact()?;
        self.stopped = false;
        Ok(())
    }
    pub fn receipt(&mut self, original: u128) -> Result<Option<Entry>, MirrorError> {
        self.verify()?;
        Ok(self.primary.entries.get(&original).copied())
    }
    pub fn reserve(&mut self, original: u128, binding: [u8; 32]) -> Result<(), MirrorError> {
        self.verify()?;
        // Preflight predictable rejections before starting either write.
        if original == 0 || binding == [0; 32] {
            return Err(Error::Invalid.into());
        }
        if self.primary.entries.contains_key(&original) {
            return Err(Error::Duplicate.into());
        }
        if self
            .primary
            .entries
            .values()
            .any(|e| !matches!(e.receipt, Receipt::Confirmed(_)))
        {
            return Err(Error::Unresolved.into());
        }
        if self.primary.entries.len() >= self.primary.capacity {
            return Err(Error::Full.into());
        }
        self.stopped = true;
        self.primary.reserve(original, binding)?;
        self.witness.reserve(original, binding)?;
        self.exact()?;
        self.stopped = false;
        Ok(())
    }
    pub fn finish(
        &mut self,
        original: u128,
        binding: [u8; 32],
        receipt: Receipt,
    ) -> Result<(), MirrorError> {
        self.verify()?;
        if self.primary.active != Some(original)
            || receipt == Receipt::Pending
            || self.primary.entries.get(&original)
                != Some(&Entry {
                    binding,
                    receipt: Receipt::Pending,
                })
        {
            return Err(Error::NotPending.into());
        }
        self.stopped = true;
        self.primary.finish(original, binding, receipt)?;
        self.witness.finish(original, binding, receipt)?;
        self.exact()?;
        self.stopped = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::{
        fs,
        io::Write,
        path::{Path, PathBuf},
    };
    static NEXT: AtomicU64 = AtomicU64::new(1);
    const OWNER: PeerId = [1; 32];
    const BIND: [u8; 32] = [2; 32];
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "rdc-mirror-fixture-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            for name in ["primary", "witness"] {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(root.join(name))
                    .unwrap();
            }
            Self(root)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn provision(root: &Path) -> MirroredJournal {
        MirroredJournal::new(
            Journal::provision(&root.join("primary"), OWNER, 8).unwrap(),
            Journal::provision(&root.join("witness"), OWNER, 8).unwrap(),
        )
        .unwrap()
    }
    fn reopen(root: &Path) -> Result<MirroredJournal, MirrorError> {
        MirroredJournal::new(
            Journal::open(&root.join("primary"), OWNER)?,
            Journal::open(&root.join("witness"), OWNER)?,
        )
    }
    fn approved(path: &Path) -> ApprovedRoot {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path).unwrap();
        ApprovedRoot::from_trusted_host(path.to_path_buf(), m.dev(), m.ino()).unwrap()
    }

    #[test]
    fn protected_open_denies_same_filesystem_without_provisioning() {
        let t = Temp::new();
        let p = t.0.join("primary");
        let w = t.0.join("witness");
        let a = approved(&p);
        let b = approved(&w);
        assert!(matches!(
            MirroredJournal::open_protected(OWNER, &a, &b),
            Err(MirrorError::SameFilesystem)
        ));
        assert!(fs::read_dir(&p).unwrap().next().is_none());
        assert!(fs::read_dir(&w).unwrap().next().is_none());
    }

    #[test]
    fn protected_open_denies_replaced_root_and_missing_root() {
        let t = Temp::new();
        let p = t.0.join("primary");
        let w = t.0.join("witness");
        let a = approved(&p);
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(&w).unwrap();
        // Deliberately mismatched identity, not simulated physical independence.
        let bad =
            ApprovedRoot::from_trusted_host(w.clone(), m.dev(), m.ino().wrapping_add(1)).unwrap();
        assert!(bad.check().is_err());
        let b = approved(&w);
        fs::rename(&w, t.0.join("old-witness")).unwrap();
        assert!(b.check().is_err());
        fs::DirBuilder::new().mode(0o700).create(&w).unwrap();
        assert!(b.check().is_err());
        assert!(a.check().is_ok());
        assert!(fs::read_dir(&w).unwrap().next().is_none());
    }

    #[test]
    fn protected_open_denies_noncanonical_and_wrong_owner_roots() {
        let t = Temp::new();
        let p = t.0.join("primary");
        let a = approved(&p);
        assert!(ApprovedRoot::from_trusted_host(PathBuf::from("relative"), 1, 1).is_err());
        assert!(ApprovedRoot::from_trusted_host(p.clone(), 0, 1).is_err());
        let alias = t.0.join("alias");
        std::os::unix::fs::symlink(&p, &alias).unwrap();
        let b = ApprovedRoot::from_trusted_host(alias, a.expected.dev, a.expected.ino).unwrap();
        assert!(b.check().is_err());
        let j = Journal::provision(&p, OWNER, 8).unwrap();
        drop(j);
        assert!(Journal::open_expected(&p, [99; 32], Some(a.expected)).is_err());
        let wrong = super::super::FileId {
            dev: a.expected.dev,
            ino: a.expected.ino.wrapping_add(1),
        };
        assert!(Journal::open_expected(&p, OWNER, Some(wrong)).is_err());
        let mut j = Journal::open_expected(&p, OWNER, Some(a.expected)).unwrap();
        assert_eq!(j.receipt(1).unwrap(), None);
    }

    #[test]
    fn strict_mirror_refuses_same_filesystem_before_any_dispatch() {
        let t = Temp::new();
        let primary = Journal::provision(&t.0.join("primary"), OWNER, 8).unwrap();
        let witness = Journal::provision(&t.0.join("witness"), OWNER, 8).unwrap();
        assert_eq!(primary.dir_id.dev, witness.dir_id.dev);
        assert!(matches!(
            MirroredJournal::new_distinct_filesystems(primary, witness),
            Err(MirrorError::SameFilesystem)
        ));
        // Failed construction changes neither history.
        let mut pair = reopen(&t.0).unwrap();
        assert_eq!(pair.receipt(1).unwrap(), None);
    }

    /// Explicit native test on two freshly provisioned, approved empty
    /// private directories per arm. Never runs under the default suite.
    /// Host verifies physical backing independently of st_dev.
    #[test]
    #[ignore = "requires explicitly approved separate native filesystem roots"]
    fn strict_mirror_native_distinct_filesystems() {
        use std::os::unix::fs::MetadataExt;
        let primary_root =
            PathBuf::from(std::env::var_os("RDC_FC4_PRIMARY_ROOT").expect("approved primary root"));
        let witness_root =
            PathBuf::from(std::env::var_os("RDC_FC4_WITNESS_ROOT").expect("approved witness root"));
        assert_eq!(primary_root.canonicalize().unwrap(), primary_root);
        assert_eq!(witness_root.canonicalize().unwrap(), witness_root);
        let primary_meta = fs::metadata(&primary_root).unwrap();
        let witness_meta = fs::metadata(&witness_root).unwrap();
        assert_ne!(primary_meta.dev(), witness_meta.dev(), "same filesystem");
        assert!(fs::read_dir(&primary_root).unwrap().next().is_none());
        assert!(fs::read_dir(&witness_root).unwrap().next().is_none());
        println!(
            "FC4_STORAGE_DEVICE_IDS primary={} witness={}",
            primary_meta.dev(),
            witness_meta.dev()
        );
        for (arm, rollback_primary) in [("rollback-primary", true), ("rollback-witness", false)] {
            let primary = primary_root.join(arm);
            let witness = witness_root.join(arm);
            fs::DirBuilder::new().mode(0o700).create(&primary).unwrap();
            fs::DirBuilder::new().mode(0o700).create(&witness).unwrap();
            let p = Journal::provision(&primary, OWNER, 8).unwrap();
            let w = Journal::provision(&witness, OWNER, 8).unwrap();
            let mut pair = MirroredJournal::new_distinct_filesystems(p, w).unwrap();
            let rollback = if rollback_primary { &primary } else { &witness };
            let path = rollback.join(super::super::NAME);
            let old = fs::read(&path).unwrap();
            pair.reserve(1, BIND).unwrap();
            assert_eq!(pair.receipt(1).unwrap().unwrap().receipt, Receipt::Pending);
            pair.finish(1, BIND, Receipt::Confirmed(42)).unwrap();
            drop(pair);
            let mut pair = MirroredJournal::new_distinct_filesystems(
                Journal::open(&primary, OWNER).unwrap(),
                Journal::open(&witness, OWNER).unwrap(),
            )
            .unwrap();
            assert_eq!(
                pair.receipt(1).unwrap().unwrap().receipt,
                Receipt::Confirmed(42)
            );
            assert_eq!(
                pair.reserve(1, BIND),
                Err(MirrorError::Journal(Error::Duplicate))
            );
            drop(pair);
            // Restore only our disposable test journal, never a disk snapshot.
            let mut file = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .unwrap();
            file.write_all(&old).unwrap();
            file.sync_all().unwrap();
            drop(file);
            assert!(matches!(
                MirroredJournal::new_distinct_filesystems(
                    Journal::open(&primary, OWNER).unwrap(),
                    Journal::open(&witness, OWNER).unwrap()
                ),
                Err(MirrorError::Diverged)
            ));
            println!("FC4_STORAGE_ARM_PASS {arm}");
        }
        // Preserve fixture evidence for the native host's receipt.
        println!("FC4_STORAGE_DISTINCT_FILESYSTEMS_COMPLETE arms=2");
    }

    #[test]
    fn mirrored_rollback_of_either_valid_history_refuses_reopen() {
        for side in ["primary", "witness"] {
            let t = Temp::new();
            let mut pair = provision(&t.0);
            let path = t.0.join(side).join(super::super::NAME);
            let older = fs::read(&path).unwrap();
            pair.reserve(1, BIND).unwrap();
            pair.finish(1, BIND, Receipt::Confirmed(42)).unwrap();
            drop(pair);
            fs::write(&path, older).unwrap();
            let mut single = Journal::open(&t.0.join(side), OWNER).unwrap();
            assert_eq!(single.receipt(1).unwrap(), None);
            drop(single);
            assert!(matches!(reopen(&t.0), Err(MirrorError::Diverged)));
        }
    }
    #[test]
    fn mirrored_partial_publication_and_invalid_history_refuse() {
        let t = Temp::new();
        let pair = provision(&t.0);
        drop(pair);
        let mut primary = Journal::open(&t.0.join("primary"), OWNER).unwrap();
        primary.reserve(1, BIND).unwrap();
        drop(primary);
        match reopen(&t.0) {
            Err(MirrorError::Diverged) => {}
            Err(error) => panic!("expected divergent history, observed {error:?}"),
            Ok(_) => panic!("unexpected successful reopen of divergent history"),
        }
        let t = Temp::new();
        let mut pair = provision(&t.0);
        let path = t.0.join("witness").join(super::super::NAME);
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(&[0]).unwrap();
        file.sync_all().unwrap();
        assert!(pair.reserve(1, BIND).is_err());
        assert_eq!(pair.reserve(2, BIND), Err(MirrorError::Stopped));
    }
}

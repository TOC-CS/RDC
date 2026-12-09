#![forbid(unsafe_code)]

use std::path::Path;

#[derive(Debug)]
pub(crate) struct PayloadSpec {
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

#[derive(Debug)]
pub(crate) struct PayloadReport {
    pub(crate) verified_payload_files: usize,
    pub(crate) verified_payload_bytes: u64,
}

/// Verifies a stable, owner-controlled filesystem without writing to it.
/// Metadata checks detect observable changes; path-based standard-library I/O
/// does not protect against every hostile concurrent filesystem mutation.
pub(crate) fn verify_payload_directory(
    path: &Path,
    files: &[PayloadSpec],
) -> Result<PayloadReport, String> {
    #[cfg(unix)]
    {
        unix::verify(path, files)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, files);
        Err("payload directory verification is unsupported on this platform".into())
    }
}

#[cfg(unix)]
mod unix {
    use super::{PayloadReport, PayloadSpec};
    use crate::{lower_hex, valid_name, MAX_SELECTED};
    use ring::digest::{Context, SHA256};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs::{self, File, Metadata};
    use std::io::{self, Read};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Component, Path, PathBuf};

    const MAX_FILES: usize = 128;

    #[derive(Clone, Copy, Eq, PartialEq)]
    struct Identity {
        dev: u64,
        ino: u64,
        mode: u32,
        len: u64,
        mtime: i64,
        mtime_nsec: i64,
        ctime: i64,
        ctime_nsec: i64,
    }

    impl From<&Metadata> for Identity {
        fn from(metadata: &Metadata) -> Self {
            Self {
                dev: metadata.dev(),
                ino: metadata.ino(),
                mode: metadata.mode(),
                len: metadata.len(),
                mtime: metadata.mtime(),
                mtime_nsec: metadata.mtime_nsec(),
                ctime: metadata.ctime(),
                ctime_nsec: metadata.ctime_nsec(),
            }
        }
    }

    #[derive(Eq, PartialEq)]
    struct DirectoryIdentity {
        // Sibling changes must not invalidate unrelated ancestor directories.
        ancestors: Vec<(u64, u64, u32)>,
        directory: Identity,
    }

    pub(super) fn verify(path: &Path, files: &[PayloadSpec]) -> Result<PayloadReport, String> {
        if !(2..=MAX_FILES).contains(&files.len()) {
            return Err("payload directory requires between 2 and 128 files".into());
        }
        let mut expected = BTreeMap::new();
        let mut folded_names = BTreeSet::new();
        let mut total = 0_u64;
        for spec in files {
            if !valid_name(&spec.name) || !folded_names.insert(spec.name.to_ascii_lowercase()) {
                return Err("payload directory has an invalid or duplicate filename".into());
            }
            if spec.bytes == 0 {
                return Err("payload directory file size must be positive".into());
            }
            total = total
                .checked_add(spec.bytes)
                .filter(|bytes| *bytes <= MAX_SELECTED)
                .ok_or("payload directory total size exceeds the limit")?;
            if !lower_hex(&spec.sha256, 64) {
                return Err("payload directory has an invalid SHA-256 digest".into());
            }
            expected.insert(spec.name.as_str(), spec);
        }

        let directory = directory_identity(path)?;
        let before = inventory(path, &expected)?;
        require_unchanged_directory(path, &directory)?;
        for spec in files {
            let identity = before
                .get(&spec.name)
                .ok_or("payload directory inventory is missing a file")?;
            verify_file(&path.join(&spec.name), spec, identity)?;
        }
        require_unchanged_directory(path, &directory)?;
        let after = inventory(path, &expected)
            .map_err(|error| format!("payload directory inventory changed: {error}"))?;
        require_unchanged_directory(path, &directory)?;
        if before != after {
            return Err("payload directory inventory changed during verification".into());
        }
        Ok(PayloadReport {
            verified_payload_files: files.len(),
            verified_payload_bytes: total,
        })
    }

    fn directory_identity(path: &Path) -> Result<DirectoryIdentity, String> {
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err("payload directory must be absolute without parent components".into());
        }
        let mut prefix = PathBuf::new();
        let mut ancestors = Vec::new();
        let mut directory = None;
        for component in path.components() {
            match component {
                Component::RootDir | Component::Normal(_) => prefix.push(component.as_os_str()),
                Component::CurDir => continue,
                _ => return Err("payload directory has an unsupported path component".into()),
            }
            let metadata = fs::symlink_metadata(&prefix)
                .map_err(|error| io_error("cannot inspect an ancestor", error))?;
            if !metadata.file_type().is_dir() {
                return Err("payload directory and all ancestors must be real directories".into());
            }
            ancestors.push((metadata.dev(), metadata.ino(), metadata.mode()));
            directory = Some(Identity::from(&metadata));
        }
        Ok(DirectoryIdentity {
            ancestors,
            directory: directory.ok_or("payload directory has no root")?,
        })
    }

    fn require_unchanged_directory(
        path: &Path,
        expected: &DirectoryIdentity,
    ) -> Result<(), String> {
        let current = directory_identity(path)
            .map_err(|error| format!("payload directory changed: {error}"))?;
        if current != *expected {
            return Err("payload directory changed during verification".into());
        }
        Ok(())
    }

    fn inventory(
        path: &Path,
        expected: &BTreeMap<&str, &PayloadSpec>,
    ) -> Result<BTreeMap<String, Identity>, String> {
        let entries =
            fs::read_dir(path).map_err(|error| io_error("inventory cannot be read", error))?;
        let mut found = BTreeMap::new();
        for (index, entry) in entries.enumerate() {
            if index >= MAX_FILES {
                return Err("payload directory inventory exceeds 128 entries".into());
            }
            let entry = entry.map_err(|error| io_error("inventory cannot be read", error))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "payload directory inventory has an invalid filename")?;
            if !valid_name(&name) {
                return Err("payload directory inventory has an invalid filename".into());
            }
            let spec = expected
                .get(name.as_str())
                .ok_or("payload directory inventory contains an unexpected file")?;
            let metadata = fs::symlink_metadata(entry.path())
                .map_err(|error| io_error("inventory cannot inspect a file", error))?;
            if !metadata.file_type().is_file() {
                return Err(
                    "payload directory inventory requires regular files without symlinks".into(),
                );
            }
            if metadata.len() != spec.bytes {
                return Err("payload directory inventory file size mismatch".into());
            }
            if found.insert(name, Identity::from(&metadata)).is_some() {
                return Err("payload directory inventory contains a duplicate filename".into());
            }
        }
        if found.len() != expected.len() {
            return Err("payload directory inventory is missing a file".into());
        }
        Ok(found)
    }

    fn verify_file(path: &Path, spec: &PayloadSpec, expected: &Identity) -> Result<(), String> {
        let before = fs::symlink_metadata(path)
            .map_err(|error| io_error("file changed before opening", error))?;
        if !before.file_type().is_file() || Identity::from(&before) != *expected {
            return Err("payload directory file changed before opening".into());
        }
        if before.len() != spec.bytes {
            return Err("payload directory file size mismatch".into());
        }
        let mut file =
            File::open(path).map_err(|error| io_error("cannot open a file for reading", error))?;
        let opened = file
            .metadata()
            .map_err(|error| io_error("cannot inspect an opened file", error))?;
        if !opened.file_type().is_file() || Identity::from(&opened) != *expected {
            return Err("payload directory file changed while opening".into());
        }

        let mut digest = Context::new(&SHA256);
        let mut buffer = [0_u8; 64 * 1024];
        let mut bytes = 0_u64;
        loop {
            // Read at most one byte beyond the signed size, including for growth.
            let limit = ((spec.bytes + 1 - bytes).min(buffer.len() as u64)) as usize;
            let count = match file.read(&mut buffer[..limit]) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(io_error("cannot read a file", error)),
            };
            if count == 0 {
                break;
            }
            bytes += count as u64;
            if bytes > spec.bytes {
                return Err("payload directory file size exceeds its expected size".into());
            }
            digest.update(&buffer[..count]);
        }
        if bytes != spec.bytes {
            return Err("payload directory file size mismatch after reading".into());
        }
        let read_metadata = file
            .metadata()
            .map_err(|error| io_error("file changed after reading", error))?;
        let path_metadata = fs::symlink_metadata(path)
            .map_err(|error| io_error("file path changed after reading", error))?;
        if !read_metadata.file_type().is_file()
            || !path_metadata.file_type().is_file()
            || Identity::from(&read_metadata) != *expected
            || Identity::from(&path_metadata) != *expected
        {
            return Err("payload directory file changed during verification".into());
        }
        let digest = digest.finish();
        let mut hex = String::with_capacity(64);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for byte in digest.as_ref() {
            hex.push(HEX[(byte >> 4) as usize] as char);
            hex.push(HEX[(byte & 15) as usize] as char);
        }
        if hex != spec.sha256 {
            return Err("payload directory SHA-256 digest mismatch".into());
        }
        Ok(())
    }

    fn io_error(operation: &str, error: io::Error) -> String {
        format!("payload directory {operation}: {error}")
    }
}

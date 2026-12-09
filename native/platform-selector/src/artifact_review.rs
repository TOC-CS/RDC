#![forbid(unsafe_code)]
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const MAX_CATALOG: u64 = 524_288;

fn err(s: &str) -> String {
    s.to_owned()
}

fn regular_file(path: &Path, limit: u64) -> Result<File, String> {
    let before = fs::symlink_metadata(path).map_err(|_| err("file unavailable"))?;
    if !before.is_file() || before.len() > limit {
        return Err(err("not a bounded regular file"));
    }
    let file = File::open(path).map_err(|_| err("file open failed"))?;
    let after = file.metadata().map_err(|_| err("file metadata failed"))?;
    if !after.is_file() || after.len() != before.len() {
        return Err(err("file changed during open"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev() || before.ino() != after.ino() {
            return Err(err("file identity changed during open"));
        }
    }
    Ok(file)
}

fn read_catalog(path: &Path) -> Result<Vec<u8>, String> {
    let f = regular_file(path, MAX_CATALOG)?;
    let mut bytes = Vec::new();
    f.take(MAX_CATALOG + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| err("catalog read failed"))?;
    if bytes.len() as u64 > MAX_CATALOG {
        return Err(err("catalog exceeds limit"));
    }
    Ok(bytes)
}

fn local_directory(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(err(
            "package path must be absolute without parent traversal",
        ));
    }
    let m = fs::symlink_metadata(path).map_err(|_| err("package directory unavailable"))?;
    if !m.is_dir() {
        return Err(err("package directory must not be a symlink"));
    }
    // Do not accept symlinked ancestors, including a redirected package root.
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let meta =
            fs::symlink_metadata(ancestor).map_err(|_| err("directory metadata unavailable"))?;
        if !meta.is_dir() {
            return Err(err("package path contains a non-directory or symlink"));
        }
    }
    Ok(())
}

fn verify_file(directory: &Path, spec: &Value, capture: bool) -> Result<Vec<u8>, String> {
    let name = spec["name"]
        .as_str()
        .ok_or_else(|| err("invalid file name"))?;
    let size = spec["bytes"]
        .as_u64()
        .ok_or_else(|| err("invalid file size"))?;
    let expected = spec["sha256"]
        .as_str()
        .ok_or_else(|| err("invalid file digest"))?;
    // The private verifier is called only with validated catalog entries.
    let path = directory.join(name);
    let mut file =
        regular_file(&path, size)?.take(size.checked_add(1).ok_or_else(|| err("size overflow"))?);
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut captured = Vec::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|_| err("package file read failed"))?;
        if n == 0 {
            break;
        }
        count += n as u64;
        hash.update(&buf[..n]);
        if capture {
            if count > 262_144 {
                return Err(err("receipt exceeds limit"));
            }
            captured.extend_from_slice(&buf[..n]);
        }
    }
    if count != size
        || hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
            != expected
    {
        return Err(err("package file integrity mismatch"));
    }
    Ok(captured)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BindingFile {
    name: String,
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReceiptBinding {
    schema: u32,
    scope: String,
    candidate_id: String,
    target_id: String,
    revision: String,
    tested_version: Vec<u32>,
    files: Vec<BindingFile>,
}

fn verify_receipt_binding(entry: &Value, bytes: &[u8]) -> Result<(), String> {
    let binding: ReceiptBinding =
        serde_json::from_slice(bytes).map_err(|_| err("invalid artifact receipt binding"))?;
    let actual = serde_json::to_value(binding).map_err(|_| err("invalid artifact receipt"))?;
    let expected = json!({
        "schema":1, "scope":"artifact_identity_review",
        "candidate_id":entry["id"], "target_id":entry["target_id"],
        "revision":entry["revision"], "tested_version":entry["tested_version"],
        "files":entry["files"]
    });
    if actual != expected {
        return Err(err("artifact receipt identity mismatch"));
    }
    Ok(())
}

/// Inspect a local candidate without downloading, extracting, or installing it.
/// The pin MUST come from a separately trusted source, not this catalog.
/// Results are point-in-time observations; no filesystem race protection or
/// durable permission to execute a file is implied.
pub fn review_local_catalog(
    host: &Value,
    manifest: &Value,
    catalog_path: &Path,
    pin: &str,
    packages_root: &Path,
) -> Result<Value, String> {
    if !catalog_path.is_absolute()
        || catalog_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(err(
            "catalog path must be absolute without parent traversal",
        ));
    }
    if let Some(parent) = catalog_path.parent() {
        local_directory(parent)?;
    }
    let bytes = read_catalog(catalog_path)?;
    let mut result = crate::artifact_catalog::select_catalog(host, manifest, &bytes, pin)?;
    if result["entry"].is_null() {
        return Ok(result);
    }
    let verified_file_count = review_entry(&result["entry"], packages_root)?;
    result["reason"] = Value::String("candidate_files_and_receipt_binding_verified".into());
    result["verified_file_count"] = serde_json::json!(verified_file_count);
    result["release_signature_verified"] = Value::Bool(false);
    result["receipt_binding_verified"] = Value::Bool(true);
    result["qualification_verified"] = Value::Bool(false);
    result["install_authorized"] = Value::Bool(false);
    Ok(result)
}

fn review_entry(entry: &Value, packages_root: &Path) -> Result<usize, String> {
    let id = entry["id"]
        .as_str()
        .ok_or_else(|| err("invalid entry id"))?;
    let directory = packages_root.join(id);
    local_directory(&directory)?;
    let specs = entry["files"]
        .as_array()
        .ok_or_else(|| err("missing package files"))?;
    let all: Vec<&Value> = specs
        .iter()
        .chain(std::iter::once(&entry["receipt"]))
        .collect();
    let expected: BTreeSet<&str> = all
        .iter()
        .map(|s| s["name"].as_str().ok_or_else(|| err("invalid file name")))
        .collect::<Result<_, _>>()?;
    let mut actual = BTreeSet::new();
    for item in fs::read_dir(&directory).map_err(|_| err("package inventory unavailable"))? {
        let item = item.map_err(|_| err("package inventory failed"))?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| err("non-UTF8 package name"))?;
        if !expected.contains(name.as_str()) || !actual.insert(name) {
            return Err(err("unexpected package inventory entry"));
        }
        if !item
            .file_type()
            .map_err(|_| err("package type unavailable"))?
            .is_file()
        {
            return Err(err("nonregular package inventory entry"));
        }
    }
    if actual.len() != expected.len() {
        return Err(err("incomplete package inventory"));
    }
    for spec in specs {
        verify_file(&directory, spec, false)?;
    }
    let receipt = verify_file(&directory, &entry["receipt"], true)?;
    verify_receipt_binding(entry, &receipt)?;
    Ok(all.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn spec(name: &str, bytes: &[u8]) -> Value {
        json!({"name": name, "bytes": bytes.len(), "sha256":
            Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>()})
    }

    fn binding(entry: &Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema":1, "scope":"artifact_identity_review",
            "candidate_id":entry["id"], "target_id":entry["target_id"],
            "revision":entry["revision"], "tested_version":entry["tested_version"],
            "files":entry["files"]
        }))
        .unwrap()
    }

    struct Fixture {
        path: PathBuf,
        entry: Value,
    }
    impl Fixture {
        fn new() -> Self {
            let path = fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(format!(
                    "rdc-artifact-io-unit-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
            fs::create_dir(&path).unwrap();
            fs::create_dir(path.join("candidate")).unwrap();
            let payload = vec![42u8; 131073];
            let mut entry = json!({"id":"candidate", "target_id":"macos-x86-64-compat",
                "revision":"1234567890123456789012345678901234567890",
                "tested_version":[12,7,6], "files":[spec("payload.pkg",&payload)]});
            let receipt = binding(&entry);
            entry["receipt"] = spec("receipt.json", &receipt);
            fs::write(path.join("candidate/payload.pkg"), payload).unwrap();
            fs::write(path.join("candidate/receipt.json"), receipt).unwrap();
            Self { path, entry }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
    #[test]
    fn independent_file_inventory_and_streamed_digest() {
        let f = Fixture::new();
        assert_eq!(review_entry(&f.entry, &f.path).unwrap(), 2);
        let p = f.path.join("candidate/payload.pkg");
        let mut bytes = fs::read(&p).unwrap();
        bytes[65536] ^= 1;
        fs::write(p, bytes).unwrap();
        assert!(review_entry(&f.entry, &f.path)
            .unwrap_err()
            .contains("integrity mismatch"));
    }
    #[test]
    fn independent_binding_rejects_mismatched_revision_and_duplicate_keys() {
        let f = Fixture::new();
        let mut bad: Value = serde_json::from_slice(&binding(&f.entry)).unwrap();
        bad["revision"] = json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert!(verify_receipt_binding(&f.entry, &serde_json::to_vec(&bad).unwrap()).is_err());
        let valid = binding(&f.entry);
        let mut duplicate = b"{\"schema\":1,".to_vec();
        duplicate.extend_from_slice(&valid[1..]);
        assert!(verify_receipt_binding(&f.entry, &duplicate).is_err());
    }
    #[test]
    fn independent_extra_missing_and_relative_path_rejection() {
        let f = Fixture::new();
        let extra = f.path.join("candidate/extra");
        fs::write(&extra, b"not listed").unwrap();
        assert!(review_entry(&f.entry, &f.path).is_err());
        fs::remove_file(extra).unwrap();
        fs::remove_file(f.path.join("candidate/receipt.json")).unwrap();
        assert!(review_entry(&f.entry, &f.path).is_err());
        assert!(local_directory(Path::new(".")).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn independent_symlink_rejection() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let payload = f.path.join("candidate/payload.pkg");
        fs::rename(&payload, f.path.join("elsewhere")).unwrap();
        symlink(f.path.join("elsewhere"), payload).unwrap();
        assert!(review_entry(&f.entry, &f.path).is_err());
    }
}

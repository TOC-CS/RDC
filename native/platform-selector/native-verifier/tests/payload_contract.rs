use rdc_selected_manifest_review::{
    authenticate_manifest, review_manifest, sha256_hex, MacHost, VerifiedSelection, DOMAIN,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const WHEEL: &str = "rdc-1.0-py3-none-any.whl";
const LOCK: &str = "runtime.lock";
const WHEEL_BYTES: &[u8] = b"hello\n";
const LOCK_BYTES: &[u8] = b"lock\n";
// Expected payload digests were calculated independently with Python hashlib.
const WHEEL_SHA: &str = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";
const LOCK_SHA: &str = "d8c9f2728aa278ebcd33ccedf3ad309a866870ad5fb93a03526b4b7655c9e911";
static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn host() -> MacHost {
    MacHost {
        os: "macos".into(),
        arch: "arm64".into(),
        version: [26, 6, 2],
        python: [3, 14, 7],
    }
}

fn manifest() -> Value {
    json!({"schema":1,"scope":"offline_runtime_development_candidate","host":host(),
        "files":[{"name":WHEEL,"bytes":6,"sha256":WHEEL_SHA},
                 {"name":LOCK,"bytes":5,"sha256":LOCK_SHA}],
        "releases":[{"id":"native","revision":"d".repeat(40),"wheel":WHEEL,
                     "lock":LOCK,"files":[WHEEL,LOCK]}],
        "publisher_identity_verified":false,"production_release_qualified":false})
}

fn raw_manifest() -> Vec<u8> {
    serde_json::to_vec(&manifest()).unwrap()
}

fn authenticated(raw: &[u8]) -> VerifiedSelection {
    let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
    let signature = key.sign(&[DOMAIN, raw].concat());
    authenticate_manifest(
        raw,
        &sha256_hex(raw),
        "native",
        &host(),
        signature.as_ref(),
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )
    .expect("test manifest must authenticate")
}

struct Fixture {
    root: PathBuf,
    payload: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        // Fixtures are static during verification; hostile filesystem races are out of scope.
        // macOS temp_dir() can contain symlinked parents; start with its real path.
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        let root = loop {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let candidate = temp.join(format!(
                "rdc-selected-payload-tests-{}-{id}",
                std::process::id()
            ));
            match fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create owned temporary directory: {e}"),
            }
        };
        let fixture = Self {
            payload: root.join("payload"),
            root,
        };
        fs::create_dir(&fixture.payload).unwrap();
        fs::write(fixture.payload.join(WHEEL), WHEEL_BYTES).unwrap();
        fs::write(fixture.payload.join(LOCK), LOCK_BYTES).unwrap();
        fixture
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Only remove the directory this fixture successfully created.
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn rejects(selection: &VerifiedSelection, path: &Path, scenario: &str) {
    let result = selection.verify_payload_directory(path);
    assert!(result.is_err(), "accepted {scenario}: {result:?}");
}

#[test]
fn exact_payload_preserves_signed_report_and_input_bytes() {
    let fixture = Fixture::new();
    let raw = raw_manifest();
    let original_raw = raw.clone();
    let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
    let signature = key.sign(&[DOMAIN, raw.as_slice()].concat());
    let original_report = review_manifest(
        &raw,
        &sha256_hex(&raw),
        "native",
        &host(),
        signature.as_ref(),
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )
    .unwrap();
    let report = authenticated(&raw)
        .verify_payload_directory(&fixture.payload)
        .unwrap();
    assert_eq!(report["payload_inventory_verified"], true);
    assert_eq!(report["verified_payload_files"], 2);
    assert_eq!(report["verified_payload_bytes"], 11);
    for flag in [
        "publisher_identity_verified",
        "production_release_qualified",
        "install_authorized",
        "python_requirement_observed",
    ] {
        assert_eq!(report[flag], false, "unexpected claim: {flag}");
    }
    assert!(report.get("native_os_cpu_verified").is_none());
    let mut base_report = report;
    for added in [
        "payload_inventory_verified",
        "verified_payload_files",
        "verified_payload_bytes",
    ] {
        base_report.as_object_mut().unwrap().remove(added);
    }
    assert_eq!(base_report, original_report);
    assert_eq!(raw, original_raw);
    assert_eq!(fs::read(fixture.payload.join(WHEEL)).unwrap(), WHEEL_BYTES);
    assert_eq!(fs::read(fixture.payload.join(LOCK)).unwrap(), LOCK_BYTES);
    assert_eq!(fs::read_dir(&fixture.payload).unwrap().count(), 2);
}

#[test]
fn invalid_signature_cannot_create_authenticated_capability() {
    let raw = raw_manifest();
    let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
    let mut signature = key
        .sign(&[DOMAIN, raw.as_slice()].concat())
        .as_ref()
        .to_vec();
    signature[0] ^= 0x80;
    assert!(authenticate_manifest(
        &raw,
        &sha256_hex(&raw),
        "native",
        &host(),
        &signature,
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )
    .is_err());
}

#[test]
fn each_missing_selected_file_is_rejected() {
    let selection = authenticated(&raw_manifest());
    for name in [WHEEL, LOCK] {
        let fixture = Fixture::new();
        let path = fixture.payload.join(name);
        fs::remove_file(&path).unwrap();
        rejects(&selection, &fixture.payload, name);
        assert!(!path.exists());
    }
}

#[test]
fn same_length_tampering_is_rejected_without_rewriting_payload() {
    let selection = authenticated(&raw_manifest());
    for (name, original) in [(WHEEL, WHEEL_BYTES), (LOCK, LOCK_BYTES)] {
        let fixture = Fixture::new();
        let mut changed = original.to_vec();
        changed[0] ^= 0x80;
        let path = fixture.payload.join(name);
        fs::write(&path, &changed).unwrap();
        rejects(&selection, &fixture.payload, name);
        assert_eq!(fs::read(path).unwrap(), changed);
    }
}

#[test]
fn empty_truncated_and_oversized_files_are_rejected() {
    let selection = authenticated(&raw_manifest());
    for (name, original) in [(WHEEL, WHEEL_BYTES), (LOCK, LOCK_BYTES)] {
        for length in [0, original.len() - 1, original.len() + 1] {
            let fixture = Fixture::new();
            let mut changed = original.to_vec();
            changed.resize(length, 0xee);
            let path = fixture.payload.join(name);
            fs::write(&path, &changed).unwrap();
            rejects(
                &selection,
                &fixture.payload,
                &format!("{name} length {length}"),
            );
            assert_eq!(fs::read(path).unwrap(), changed);
        }
    }
}

#[test]
fn unexpected_files_including_catalogue_are_rejected() {
    let selection = authenticated(&raw_manifest());
    for name in [
        "catalogue.json",
        "extra-1.0-py3-none-any.whl",
        "extra.lock",
        ".DS_Store",
    ] {
        let fixture = Fixture::new();
        fs::write(fixture.payload.join(name), b"unselected\n").unwrap();
        rejects(&selection, &fixture.payload, name);
        assert_eq!(fs::read_dir(&fixture.payload).unwrap().count(), 3);
    }
}

#[test]
fn nested_directories_and_directories_named_as_files_are_rejected() {
    let selection = authenticated(&raw_manifest());
    for name in ["nested", WHEEL, LOCK] {
        for populated in [false, true] {
            let fixture = Fixture::new();
            let path = fixture.payload.join(name);
            if name != "nested" {
                fs::remove_file(&path).unwrap();
            }
            fs::create_dir(&path).unwrap();
            if populated {
                fs::write(path.join("payload.bin"), b"nested\n").unwrap();
            }
            rejects(&selection, &fixture.payload, name);
            assert!(path.is_dir());
        }
    }
}

#[cfg(unix)]
#[test]
fn symlinked_payload_files_are_rejected_even_with_exact_target_bytes() {
    let selection = authenticated(&raw_manifest());
    for (name, bytes) in [(WHEEL, WHEEL_BYTES), (LOCK, LOCK_BYTES)] {
        let fixture = Fixture::new();
        let target = fixture.root.join("outside-payload");
        fs::write(&target, bytes).unwrap();
        let link = fixture.payload.join(name);
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        rejects(&selection, &fixture.payload, name);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(target).unwrap(), bytes);
    }
}

#[cfg(unix)]
#[test]
fn directory_symlinks_are_rejected_at_root_parent_and_payload() {
    let fixture = Fixture::new();
    let selection = authenticated(&raw_manifest());
    let root_link = fixture.root.join("root-link");
    std::os::unix::fs::symlink(&fixture.payload, &root_link).unwrap();
    let parent_link = fixture.root.join("parent-link");
    std::os::unix::fs::symlink(&fixture.root, &parent_link).unwrap();
    for path in [root_link, parent_link.join("payload")] {
        assert_eq!(fs::canonicalize(&path).unwrap(), fixture.payload);
        rejects(&selection, &path, "symlinked directory path");
    }
    let nested_target = fixture.root.join("outside-directory");
    fs::create_dir(&nested_target).unwrap();
    let nested_link = fixture.payload.join("nested-link");
    std::os::unix::fs::symlink(&nested_target, &nested_link).unwrap();
    rejects(&selection, &fixture.payload, "symlinked nested directory");
    assert!(fs::symlink_metadata(nested_link)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn relative_traversal_missing_and_file_roots_are_rejected() {
    let fixture = Fixture::new();
    let selection = authenticated(&raw_manifest());
    let traversal = fixture.payload.join("..").join("payload");
    assert_eq!(fs::canonicalize(&traversal).unwrap(), fixture.payload);
    for path in [
        PathBuf::from("payload"),
        traversal,
        fixture.root.join("missing"),
        fixture.payload.join(WHEEL),
    ] {
        rejects(&selection, &path, "invalid root");
    }
    #[cfg(unix)]
    {
        use std::path::Component;
        let cwd = fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let mut relative = PathBuf::new();
        for part in cwd.components() {
            if matches!(part, Component::Normal(_)) {
                relative.push("..");
            }
        }
        for part in fixture.payload.components() {
            if let Component::Normal(name) = part {
                relative.push(name);
            }
        }
        assert!(!relative.is_absolute());
        assert_eq!(fs::canonicalize(&relative).unwrap(), fixture.payload);
        rejects(&selection, &relative, "existing relative root");
    }
}

#[test]
fn large_payload_digest_includes_its_final_byte() {
    let fixture = Fixture::new();
    let mut bytes: Vec<u8> = (0..131_073).map(|n| (n % 256) as u8).collect();
    let mut value = manifest();
    value["files"][0]["bytes"] = json!(bytes.len());
    value["files"][0]["sha256"] =
        json!("59143c73fbc669c18bdeb36c7cfa13888c03a2d935b18d939c628692360c16ff");
    let selection = authenticated(&serde_json::to_vec(&value).unwrap());
    let path = fixture.payload.join(WHEEL);
    fs::write(&path, &bytes).unwrap();
    let report = selection
        .verify_payload_directory(&fixture.payload)
        .unwrap();
    assert_eq!(report["verified_payload_files"], 2);
    assert_eq!(report["verified_payload_bytes"], 131_078);
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, &bytes).unwrap();
    rejects(
        &selection,
        &fixture.payload,
        "same-length final-byte mutation",
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
}

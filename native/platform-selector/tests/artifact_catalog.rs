use rdc_platform_selector::{
    artifact_catalog::select_catalog, artifact_review::review_local_catalog,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

fn digest(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn manifest() -> Value {
    serde_json::from_str(include_str!("../planned-targets.json")).unwrap()
}
fn host() -> Value {
    json!({"os":"macos","arch":"x86_64","version":[12,7,6],"bits":64,"abi":"darwin","abi_version":null,"ram_mib":16384,"disk_mib":100000})
}
fn spec(name: &str, b: &[u8]) -> Value {
    json!({"name":name,"bytes":b.len(),"sha256":digest(b)})
}
fn receipt(e: &Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"schema":1,"scope":"artifact_identity_review",
      "candidate_id":e["id"],"target_id":e["target_id"],"revision":e["revision"],
      "tested_version":e["tested_version"],"files":e["files"]}))
    .unwrap()
}
fn entry(id: &str) -> Value {
    let mut e = json!({"id":id,"target_id":"macos-x86-64-compat",
        "revision":"1234567890123456789012345678901234567890",
        "status":"review_candidate","tested_version":[12,7,6],
        "files":[spec("Install RDC.command",b"synthetic installer fixture"),spec("payload.tar.gz",b"synthetic payload fixture")]});
    e["receipt"] = spec("qualification.json", &receipt(&e));
    e
}
fn catalog(e: Vec<Value>) -> Value {
    json!({"schema":1,"entries":e})
}
fn select(h: &Value, c: &Value) -> Result<Value, String> {
    let b = serde_json::to_vec(c).unwrap();
    select_catalog(h, &manifest(), &b, &digest(&b))
}

#[test]
fn exact_intel_candidate_selected_without_install_authority() {
    let e = entry("mini-candidate");
    let r = select(&host(), &catalog(vec![e.clone()])).unwrap();
    assert_eq!(r["entry"], e);
    assert_eq!(r["reason"], "candidate_needs_file_verification");
    assert_eq!(r["install_authorized"], false);
}
#[test]
fn trusted_pin_and_exact_json_bytes_required() {
    let b = serde_json::to_vec(&catalog(vec![entry("mini-candidate")])).unwrap();
    assert!(select_catalog(&host(), &manifest(), &b, &"0".repeat(64)).is_err());
    assert!(select_catalog(&host(), &manifest(), &b, &digest(&b).to_uppercase()).is_err());
    let mut altered = b.clone();
    altered.push(b' ');
    assert!(select_catalog(&host(), &manifest(), &altered, &digest(&b)).is_err());
}
#[test]
fn no_architecture_or_unverified_os_substitution() {
    let c = catalog(vec![entry("mini-candidate")]);
    let mut h = host();
    h["arch"] = json!("aarch64");
    assert!(select(&h, &c).unwrap()["entry"].is_null());
    h = host();
    h["version"] = json!([12, 7, 5]);
    assert!(select(&h, &c).unwrap()["entry"].is_null());
    h["version"] = json!([12, 7, 6, 0]);
    assert!(!select(&h, &c).unwrap()["entry"].is_null());
}
#[test]
fn reference_only_and_incompatible_resources_never_selected() {
    let mut e = entry("old-mini-reference");
    e["status"] = json!("reference_only");
    assert!(select(&host(), &catalog(vec![e])).unwrap()["entry"].is_null());
    let mut h = host();
    h["disk_mib"] = json!(0);
    assert!(select(&h, &catalog(vec![entry("test")])).unwrap()["entry"].is_null());
}
#[test]
fn malformed_nonmatching_entry_rejects_whole_catalog() {
    let mut e = entry("bad");
    e["target_id"] = json!("unknown-target");
    assert!(select(&host(), &catalog(vec![entry("good"), e])).is_err());
    let mut e = entry("bad");
    e["status"] = json!("released");
    assert!(select(&host(), &catalog(vec![entry("good"), e])).is_err());
}
#[test]
fn duplicate_json_keys_and_unknown_fields_rejected() {
    let b = br#"{"schema":1,"schema":1,"entries":[]}"#;
    assert!(select_catalog(&host(), &manifest(), b, &digest(b)).is_err());
    let mut e = entry("unknown");
    e["download_url"] = json!("example");
    assert!(select(&host(), &catalog(vec![e])).is_err());
}
#[test]
fn dangerous_and_duplicate_names_rejected() {
    for name in [
        "../escape",
        "/absolute",
        "C:drive",
        "foo\\bar",
        "CON",
        "con.txt",
        "aux.zip",
        "COM1.exe",
        "LPT9.zip",
        "trailing.",
        "trailing ",
        ".hidden",
        "bad\nname",
    ] {
        let mut e = entry("bad");
        e["files"][0]["name"] = json!(name);
        assert!(select(&host(), &catalog(vec![e])).is_err(), "{name}");
    }
    let mut e = entry("bad");
    e["receipt"]["name"] = json!("PAYLOAD.TAR.GZ");
    assert!(select(&host(), &catalog(vec![e])).is_err());
    assert!(select(&host(), &catalog(vec![entry("con")])).is_err());
    assert!(select(&host(), &catalog(vec![entry("same"), entry("same")])).is_err());
}
#[test]
fn version_and_metadata_bounds_rejected() {
    for v in [
        json!([]),
        json!([1, 2, 3, 4, 5]),
        json!([4294967296u64]),
        json!([10, 12]),
    ] {
        let mut e = entry("bad");
        e["tested_version"] = v;
        assert!(select(&host(), &catalog(vec![e])).is_err());
    }
    for v in [json!(0), json!(2147483649u64)] {
        let mut e = entry("bad");
        e["files"][0]["bytes"] = v;
        assert!(select(&host(), &catalog(vec![e])).is_err());
    }
    let mut e = entry("bad");
    e["receipt"]["bytes"] = json!(262145);
    assert!(select(&host(), &catalog(vec![e])).is_err());
    let mut e = entry("bad");
    e["files"][0]["sha256"] = json!("not-hash");
    assert!(select(&host(), &catalog(vec![e])).is_err());
}
#[test]
fn deterministic_tie_and_target_order() {
    let c = catalog(vec![entry("z"), entry("a")]);
    assert_eq!(select(&host(), &c).unwrap()["entry"]["id"], "a");
}
#[test]
fn empty_catalog_and_large_catalog() {
    assert!(select(&host(), &catalog(vec![])).unwrap()["entry"].is_null());
    let b = vec![b' '; 524289];
    assert!(select_catalog(&host(), &manifest(), &b, &digest(&b)).is_err());
    let e = (0..65).map(|i| entry(&format!("id-{i}"))).collect();
    assert!(select(&host(), &catalog(e)).is_err());
}
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture {
    root: PathBuf,
    pin: String,
}
impl Fixture {
    fn new() -> Self {
        // Canonicalize the temp parent (macOS /var is a symlink).
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "rdc-artifact-review-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir(&root).unwrap();
        let d = root.join("mini-candidate");
        fs::create_dir(&d).unwrap();
        fs::write(
            d.join("Install RDC.command"),
            b"synthetic installer fixture",
        )
        .unwrap();
        fs::write(d.join("payload.tar.gz"), b"synthetic payload fixture").unwrap();
        let e = entry("mini-candidate");
        fs::write(d.join("qualification.json"), receipt(&e)).unwrap();
        let bytes = serde_json::to_vec(&catalog(vec![e])).unwrap();
        fs::write(root.join("catalog.json"), &bytes).unwrap();
        Self {
            root,
            pin: digest(&bytes),
        }
    }
    fn inspect(&self) -> Result<Value, String> {
        review_local_catalog(
            &host(),
            &manifest(),
            &self.root.join("catalog.json"),
            &self.pin,
            &self.root,
        )
    }
    fn file(&self, name: &str) -> PathBuf {
        self.root.join("mini-candidate").join(name)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn all_candidate_files_and_receipt_verified() {
    let f = Fixture::new();
    let r = f.inspect().unwrap();
    assert_eq!(r["reason"], "candidate_files_and_receipt_binding_verified");
    assert_eq!(r["verified_file_count"], 3);
    assert_eq!(r["receipt_binding_verified"], true);
    assert_eq!(r["qualification_verified"], false);
    assert_eq!(r["release_signature_verified"], false);
    assert_eq!(r["install_authorized"], false);
}
#[test]
fn tamper_missing_extra_and_receipt_changes_detected() {
    let f = Fixture::new();
    fs::write(f.file("payload.tar.gz"), b"synthetic payload fixturE").unwrap();
    assert!(f.inspect().is_err());
    let f = Fixture::new();
    fs::remove_file(f.file("qualification.json")).unwrap();
    assert!(f.inspect().is_err());
    let f = Fixture::new();
    fs::write(f.file("qualification.json"), b"synthetic receipt fixturE").unwrap();
    assert!(f.inspect().is_err());
    let f = Fixture::new();
    fs::write(f.file("unexpected"), b"x").unwrap();
    assert!(f.inspect().is_err());
}
#[cfg(unix)]
#[test]
fn symlink_and_nested_directory_rejected() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::remove_file(f.file("payload.tar.gz")).unwrap();
    symlink(f.file("Install RDC.command"), f.file("payload.tar.gz")).unwrap();
    assert!(f.inspect().is_err());
    let f = Fixture::new();
    fs::remove_file(f.file("payload.tar.gz")).unwrap();
    fs::create_dir(f.file("payload.tar.gz")).unwrap();
    assert!(f.inspect().is_err());
    let f = Fixture::new();
    fs::rename(f.root.join("mini-candidate"), f.root.join("real")).unwrap();
    symlink(f.root.join("real"), f.root.join("mini-candidate")).unwrap();
    assert!(f.inspect().is_err());
}

#[test]
fn matching_hash_cannot_substitute_a_different_revision_receipt() {
    let mut f = Fixture::new();
    let mut e = entry("mini-candidate");
    let mut wrong: Value = serde_json::from_slice(&receipt(&e)).unwrap();
    wrong["revision"] = json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let raw = serde_json::to_vec(&wrong).unwrap();
    fs::write(f.file("qualification.json"), &raw).unwrap();
    e["receipt"] = spec("qualification.json", &raw);
    let c = serde_json::to_vec(&catalog(vec![e])).unwrap();
    fs::write(f.root.join("catalog.json"), &c).unwrap();
    f.pin = digest(&c);
    assert!(f
        .inspect()
        .unwrap_err()
        .contains("receipt identity mismatch"));
}

#[test]
fn rank_only_eligible_candidates_using_original_planner() {
    let mut h = host();
    h["version"] = json!([15, 0]);
    let mut compat = entry("aaa-compat");
    compat["tested_version"] = json!([15, 0]);
    let mut standard = entry("zzz-standard");
    standard["target_id"] = json!("macos-x86-64-standard");
    standard["tested_version"] = json!([15, 0]);
    assert_eq!(
        select(&h, &catalog(vec![compat.clone(), standard.clone()])).unwrap()["entry"]["id"],
        "zzz-standard"
    );
    standard["status"] = json!("reference_only");
    assert_eq!(
        select(&h, &catalog(vec![standard, compat])).unwrap()["entry"]["id"],
        "aaa-compat"
    );
}
#[test]
fn exclusive_os_ceiling_and_total_size_bound() {
    let mut e = entry("legacy");
    e["target_id"] = json!("macos-intel-legacy-lite");
    e["tested_version"] = json!([10, 15]);
    assert!(select(&host(), &catalog(vec![e])).is_err());
    let mut e = entry("large");
    e["files"][0]["bytes"] = json!(2147483648u64);
    e["files"][1]["bytes"] = json!(2147483648u64);
    assert!(select(&host(), &catalog(vec![e])).is_err());
}

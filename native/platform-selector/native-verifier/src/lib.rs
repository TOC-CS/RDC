#![forbid(unsafe_code)]
//! Read-only selected-manifest signature review. No catalog, installer or release authority.

use ring::{digest, signature};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

mod payload;

pub const DOMAIN: &[u8] = b"RDC-SELECTED-MANIFEST-V1\x00";
pub const MAX_MANIFEST: usize = 524288;
const MAX_SELECTED: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacHost {
    pub os: String,
    pub arch: String,
    pub version: [u32; 3],
    /// Intended interpreter version from the independently reviewed selection.
    /// A native verifier does not observe or install this interpreter.
    pub python: [u32; 3],
}

/// An authenticated, strictly validated selection. Private fields prevent
/// constructing payload authority from a caller-created JSON report.
pub struct VerifiedSelection {
    report: Value,
    files: Vec<payload::PayloadSpec>,
}

impl VerifiedSelection {
    /// Preserve the existing metadata-only review report.
    pub fn into_report(self) -> Value {
        self.report
    }

    /// Verify the complete selected directory without modifying any payload.
    /// Inputs must remain in an owner-controlled, static local filesystem.
    /// This does not authorize installation or promise later immutability.
    pub fn verify_payload_directory(&self, directory: &Path) -> Result<Value, String> {
        let verified = payload::verify_payload_directory(directory, &self.files)?;
        let mut report = self.report.clone();
        report["payload_inventory_verified"] = true.into();
        report["verified_payload_files"] = verified.verified_payload_files.into();
        report["verified_payload_bytes"] = verified.verified_payload_bytes.into();
        Ok(report)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest<H> {
    schema: u32,
    scope: String,
    host: H,
    files: Vec<FileSpec>,
    releases: Vec<Release>,
    publisher_identity_verified: bool,
    production_release_qualified: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSpec {
    name: String,
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    id: String,
    revision: String,
    wheel: String,
    lock: String,
    files: Vec<String>,
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(reason.into())
    }
}

fn lower_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_id(s: &str) -> bool {
    let b = s.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    !b.is_empty()
        && b.len() <= 64
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && b.iter().all(|&c| alnum(c) || c == b'-')
}

fn valid_name(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty()
        || b.len() > 160
        || !b[0].is_ascii_alphanumeric()
        || !b[b.len() - 1].is_ascii_alphanumeric()
        || !b
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
        || s.contains("..")
        || !(s.ends_with(".whl") || s.ends_with(".lock"))
    {
        return false;
    }
    let prefix = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
    if matches!(prefix.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return false;
    }
    let prefix = prefix.as_bytes();
    !(prefix.len() == 4
        && (&prefix[..3] == b"COM" || &prefix[..3] == b"LPT")
        && (b'1'..=b'9').contains(&prefix[3]))
}

pub fn sha256_hex(data: &[u8]) -> String {
    digest::digest(&digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn review_manifest(
    raw: &[u8],
    manifest_pin: &str,
    release: &str,
    expected_host: &MacHost,
    detached_signature: &[u8],
    public_key: &[u8],
    key_pin: &str,
) -> Result<Value, String> {
    authenticate_manifest(
        raw,
        manifest_pin,
        release,
        expected_host,
        detached_signature,
        public_key,
        key_pin,
    )
    .map(VerifiedSelection::into_report)
}

/// Authenticate a selected Mac manifest before any optional payload access.
pub fn authenticate_manifest(
    raw: &[u8],
    manifest_pin: &str,
    release: &str,
    expected_host: &MacHost,
    detached_signature: &[u8],
    public_key: &[u8],
    key_pin: &str,
) -> Result<VerifiedSelection, String> {
    require(
        expected_host.os == "macos" && matches!(expected_host.arch.as_str(), "arm64" | "x86_64"),
        "invalid selected Mac host",
    )?;
    authenticate_exact_manifest(
        raw,
        manifest_pin,
        release,
        expected_host,
        detached_signature,
        public_key,
        key_pin,
    )
}

fn authenticate_exact_manifest<H: DeserializeOwned + Serialize + PartialEq>(
    raw: &[u8],
    manifest_pin: &str,
    release: &str,
    expected_host: &H,
    detached_signature: &[u8],
    public_key: &[u8],
    key_pin: &str,
) -> Result<VerifiedSelection, String> {
    require(
        !raw.is_empty() && raw.len() <= MAX_MANIFEST,
        "manifest size",
    )?;
    require(
        lower_hex(manifest_pin, 64) && sha256_hex(raw) == manifest_pin,
        "independent manifest pin mismatch",
    )?;
    require(
        public_key.len() == 32
            && detached_signature.len() == 64
            && lower_hex(key_pin, 64)
            && sha256_hex(public_key) == key_pin,
        "independent review key or signature input mismatch",
    )?;
    require(valid_id(release), "invalid selected release")?;
    let message = [DOMAIN, raw].concat();
    signature::UnparsedPublicKey::new(&signature::ED25519, public_key)
        .verify(&message, detached_signature)
        .map_err(|_| "selected manifest signature rejected".to_owned())?;

    // Typed parsing first rejects duplicate and unknown fields at every level.
    // Struct deserializers can also accept positional sequences, so explicitly
    // verify JSON object shapes after the strict typed parse.
    let m: Manifest<H> = serde_json::from_slice(raw).map_err(|_| "invalid manifest".to_owned())?;
    let shape: Value =
        serde_json::from_slice(raw).map_err(|_| "invalid manifest object".to_owned())?;
    require(
        shape.is_object()
            && shape["host"].is_object()
            && shape["files"]
                .as_array()
                .is_some_and(|v| v.iter().all(Value::is_object))
            && shape["releases"]
                .as_array()
                .is_some_and(|v| v.iter().all(Value::is_object)),
        "invalid manifest object shape",
    )?;
    require(
        m.schema == 1
            && m.scope == "offline_runtime_development_candidate"
            && m.host == *expected_host
            && !m.publisher_identity_verified
            && !m.production_release_qualified
            && m.releases.len() == 1
            && (2..=128).contains(&m.files.len()),
        "invalid selected manifest scope or host",
    )?;
    let mut names = BTreeSet::new();
    let mut folded = BTreeSet::new();
    let mut total = 0u64;
    for f in &m.files {
        require(
            valid_name(&f.name)
                && (1..=268_435_456).contains(&f.bytes)
                && lower_hex(&f.sha256, 64)
                && names.insert(f.name.as_str())
                && folded.insert(f.name.to_ascii_lowercase()),
            "invalid or duplicate selected file",
        )?;
        total += f.bytes; // At most 128 bounded u64 file sizes.
    }
    require(total <= MAX_SELECTED, "selected payload exceeds bound")?;
    let r = &m.releases[0];
    require(
        r.id == release
            && lower_hex(&r.revision, 40)
            && valid_name(&r.wheel)
            && r.wheel.ends_with(".whl")
            && valid_name(&r.lock)
            && r.lock.ends_with(".lock")
            && (2..=128).contains(&r.files.len()),
        "invalid selected release",
    )?;
    let mut referenced = BTreeSet::new();
    for name in &r.files {
        require(
            referenced.insert(name.as_str())
                && names.contains(name.as_str())
                && (name == &r.lock || name.ends_with(".whl")),
            "invalid or duplicate release member",
        )?;
    }
    require(
        referenced == names
            && referenced.contains(r.wheel.as_str())
            && referenced.contains(r.lock.as_str()),
        "selected release inventory differs",
    )?;

    let report = json!({
        "scope":"signed_selected_manifest_native_development_review",
        "host":expected_host,
        "release":release,
        "manifest_sha256":manifest_pin,
        "trusted_key_sha256":key_pin,
        "signature_verified_under_pinned_key":true,
        "selected_payload_files":m.files.len(),
        "selected_payload_bytes":total,
        "python_requirement_observed":false,
        "publisher_identity_verified":false,
        "production_release_qualified":false,
        "install_authorized":false
    });
    Ok(VerifiedSelection {
        report,
        files: m
            .files
            .into_iter()
            .map(|file| payload::PayloadSpec {
                name: file.name,
                bytes: file.bytes,
                sha256: file.sha256,
            })
            .collect(),
    })
}

pub mod linux_host;
/// Verify the exact Linux host contract, reusing the same bounded signature
/// and selected-file inventory validator as macOS.
pub fn review_linux_manifest(
    raw: &[u8],
    manifest_pin: &str,
    release: &str,
    expected_host: &linux_host::LinuxHost,
    detached_signature: &[u8],
    public_key: &[u8],
    key_pin: &str,
) -> Result<Value, String> {
    authenticate_linux_manifest(
        raw,
        manifest_pin,
        release,
        expected_host,
        detached_signature,
        public_key,
        key_pin,
    )
    .map(VerifiedSelection::into_report)
}

/// Authenticate a selected Linux manifest before any optional payload access.
pub fn authenticate_linux_manifest(
    raw: &[u8],
    manifest_pin: &str,
    release: &str,
    expected_host: &linux_host::LinuxHost,
    detached_signature: &[u8],
    public_key: &[u8],
    key_pin: &str,
) -> Result<VerifiedSelection, String> {
    expected_host.validate()?;
    authenticate_exact_manifest(
        raw,
        manifest_pin,
        release,
        expected_host,
        detached_signature,
        public_key,
        key_pin,
    )
}

pub mod windows_archive;
pub mod windows_compact_archive;

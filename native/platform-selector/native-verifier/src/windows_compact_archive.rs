//! Domain-separated, read-only authentication of one compact Windows V2 archive.
//! This does not observe a Windows host, extract ZIPs, or authorize installation.

use super::{lower_hex, require, sha256_hex};
use ring::{digest, signature};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;

pub const DOMAIN: &[u8] = b"RDC-WINDOWS-COMPACT-ARCHIVE-V2\x00";
pub use super::windows_archive::{MAX_ARCHIVE, MAX_DESCRIPTOR};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: u32,
    scope: String,
    os: String,
    arch: String,
    python: [u32; 3],
    runtime_source_revision: String,
    archive_sha256: String,
    archive_bytes: u64,
    manifest_sha256: String,
    source_archive_sha256: String,
    source_manifest_sha256: String,
    source_runtime_sha256: String,
    source_runtime_members: u32,
    omitted_html_documentation_members: u32,
    archive_members: u32,
    locked_distributions: u32,
    runtime_members: u32,
    native_execution_verified: bool,
    publisher_identity_verified: bool,
    production_release_qualified: bool,
    install_authorized: bool,
}

/// Only exact signed descriptor authentication can construct this capability.
pub struct VerifiedCompactWindowsArchive {
    descriptor: Descriptor,
    descriptor_pin: String,
    key_pin: String,
}

pub fn authenticate_descriptor(
    raw: &[u8],
    pin: &str,
    detached_signature: &[u8],
    public_key: &[u8],
    key_pin: &str,
) -> Result<VerifiedCompactWindowsArchive, String> {
    require(
        !raw.is_empty() && raw.len() <= MAX_DESCRIPTOR,
        "descriptor bounds",
    )?;
    require(
        lower_hex(pin, 64) && sha256_hex(raw) == pin,
        "independent descriptor pin mismatch",
    )?;
    require(
        detached_signature.len() == 64
            && public_key.len() == 32
            && lower_hex(key_pin, 64)
            && sha256_hex(public_key) == key_pin,
        "independent review key or signature input mismatch",
    )?;
    signature::UnparsedPublicKey::new(&signature::ED25519, public_key)
        .verify(&[DOMAIN, raw].concat(), detached_signature)
        .map_err(|_| "Windows archive descriptor signature rejected".to_owned())?;
    require(
        raw.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{'),
        "descriptor must be an object",
    )?;
    let d: Descriptor =
        serde_json::from_slice(raw).map_err(|_| "invalid exact Windows descriptor".to_owned())?;
    // This is deliberately limited to the existing reviewed historical Windows
    // release. A different release requires a separately reviewed contract.
    require(
        d.schema == 2
            && d.scope == "windows_x64_compact_archive_development_review"
            && d.os == "windows"
            && d.arch == "x86_64"
            && d.python == [3, 14, 10]
            && d.runtime_source_revision == "e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3"
            && d.source_archive_sha256
                == "5478f9372e6e93a579a31c20274dbb82f0ed6295cf9b0504f88dd075159a8890"
            && d.source_manifest_sha256
                == "2e8e8a451331f061cd6c072147509a9dde62bcca2f1bf6aa3f56a14d267e9dc8"
            && d.source_runtime_sha256
                == "cc28026a650970cc1570bb127312f1f9634eb67abfe157ae6ca1acbbc627d091"
            && d.source_runtime_members == 2208
            && d.omitted_html_documentation_members == 629
            && d.archive_members == 36
            && d.locked_distributions == 32
            && d.runtime_members == 1579
            && (1..=MAX_ARCHIVE).contains(&d.archive_bytes)
            && lower_hex(&d.archive_sha256, 64)
            && lower_hex(&d.manifest_sha256, 64)
            && !d.native_execution_verified
            && !d.publisher_identity_verified
            && !d.production_release_qualified
            && !d.install_authorized,
        "Windows compact archive scope differs",
    )?;
    Ok(VerifiedCompactWindowsArchive {
        descriptor: d,
        descriptor_pin: pin.to_owned(),
        key_pin: key_pin.to_owned(),
    })
}

impl VerifiedCompactWindowsArchive {
    /// Hash only the exact authenticated byte count, with one additional byte
    /// permitted for trailing-data detection. Does not parse the inner ZIP.
    pub fn verify_archive<R: Read>(&self, mut reader: R) -> Result<Value, String> {
        let d = &self.descriptor;
        let mut context = digest::Context::new(&digest::SHA256);
        let mut buffer = [0u8; 65536];
        let mut count = 0u64;
        loop {
            let limit = ((d.archive_bytes - count + 1).min(buffer.len() as u64)) as usize;
            let n = reader
                .read(&mut buffer[..limit])
                .map_err(|_| "archive read failed".to_owned())?;
            if n == 0 {
                break;
            }
            count += n as u64;
            require(
                count <= d.archive_bytes,
                "unexpected trailing archive bytes",
            )?;
            context.update(&buffer[..n]);
        }
        require(count == d.archive_bytes, "archive byte count differs")?;
        let actual: String = context
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        require(actual == d.archive_sha256, "archive digest differs")?;
        Ok(json!({
            "scope":"windows_x64_signed_compact_archive_development_review",
            "target_os":d.os,"target_arch":d.arch,"intended_python":d.python,
            "descriptor_sha256":self.descriptor_pin,"trusted_key_sha256":self.key_pin,
            "archive_sha256":d.archive_sha256,"archive_bytes":count,
            "selected_manifest_sha256":d.manifest_sha256,
            "runtime_source_revision":d.runtime_source_revision,
            "source_archive_sha256":d.source_archive_sha256,"source_manifest_sha256":d.source_manifest_sha256,
            "declared_archive_members":d.archive_members,"declared_locked_distributions":d.locked_distributions,
            "source_runtime_sha256":d.source_runtime_sha256,
            "declared_source_runtime_members":d.source_runtime_members,
            "declared_omitted_html_documentation_members":d.omitted_html_documentation_members,
            "declared_runtime_members":d.runtime_members,
            "signature_verified_under_pinned_key":true,"archive_digest_verified":true,
            "native_windows_host_observed":false,"native_execution_verified":false,
            "python_requirement_observed":false,"inner_archive_inventory_verified":false,
            "publisher_identity_verified":false,"production_release_qualified":false,"install_authorized":false
        }))
    }
}

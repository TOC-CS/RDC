//! Narrow, read-only metadata gate for pinned thin macOS native components.
//! This is not a Mach-O loader, a signature verifier or a qualification receipt.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const HEADER: usize = 32;

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(reason.into())
    }
}

fn word(bytes: &[u8], at: usize) -> Result<u32, String> {
    let raw = bytes
        .get(at..at.checked_add(4).ok_or("offset overflow")?)
        .ok_or("truncated Mach-O word")?;
    Ok(u32::from_le_bytes(
        raw.try_into().map_err(|_| "invalid word")?,
    ))
}

fn wide(bytes: &[u8], at: usize) -> Result<u64, String> {
    let raw = bytes
        .get(at..at.checked_add(8).ok_or("offset overflow")?)
        .ok_or("truncated Mach-O offset")?;
    Ok(u64::from_le_bytes(
        raw.try_into().map_err(|_| "invalid offset")?,
    ))
}

fn version(raw: u32) -> [u32; 3] {
    [raw >> 16, (raw >> 8) & 255, raw & 255]
}

fn named(command: &[u8], minimum: usize) -> Result<&str, String> {
    let at = word(command, 8)? as usize;
    require(
        at >= minimum && at < command.len(),
        "invalid library name offset",
    )?;
    let tail = &command[at..];
    let end = tail
        .iter()
        .position(|b| *b == 0)
        .ok_or("unterminated library name")?;
    let name = std::str::from_utf8(&tail[..end]).map_err(|_| "invalid library name")?;
    require(
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()),
        "invalid library path characters",
    )?;
    require(
        tail[end..].iter().all(|b| *b == 0),
        "invalid library name padding",
    )?;
    Ok(name)
}

fn system_library(path: &str) -> bool {
    (path.starts_with("/usr/lib/") || path.starts_with("/System/Library/Frameworks/"))
        && path[1..].split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        })
}

fn bounded_range(offset: u64, size: u64, file_size: usize) -> bool {
    offset
        .checked_add(size)
        .is_some_and(|end| end <= file_size as u64)
}

pub fn review(
    bytes: &[u8],
    pin: &str,
    arch: &str,
    max_deployment: [u32; 3],
) -> Result<Value, String> {
    require(
        (HEADER..=MAX_BYTES).contains(&bytes.len()),
        "native artifact size outside review bounds",
    )?;
    require(
        pin.len() == 64
            && pin
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid independent artifact digest",
    )?;
    let actual: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    require(actual == pin, "native artifact digest mismatch")?;
    let (cpu, subtype) = match arch {
        "arm64" => (0x0100000c, 0),
        "x86_64" => (0x01000007, 3),
        _ => return Err("unsupported thin native architecture".into()),
    };
    require(
        max_deployment[0] > 0
            && max_deployment[0] <= 65535
            && max_deployment[1] <= 255
            && max_deployment[2] <= 255,
        "invalid deployment ceiling",
    )?;
    require(
        word(bytes, 0)? == 0xfeedfacf
            && word(bytes, 4)? == cpu
            && word(bytes, 8)? == subtype
            && word(bytes, 12)? == 2
            && word(bytes, 28)? == 0,
        "expected exact thin generic 64-bit Mach-O executable",
    )?;
    let count = word(bytes, 16)? as usize;
    let table_size = word(bytes, 20)? as usize;
    require(
        (1..=1024).contains(&count)
            && table_size <= 1024 * 1024
            && count.checked_mul(8).is_some_and(|min| min <= table_size),
        "invalid load-command bounds",
    )?;
    let end = HEADER
        .checked_add(table_size)
        .ok_or("load-command overflow")?;
    require(end <= bytes.len(), "truncated load-command table")?;
    let mut cursor = HEADER;
    let mut versions = None;
    let mut dependencies = BTreeSet::new();
    let mut dyld = false;
    let mut entry = false;
    let mut signature = false;
    for _ in 0..count {
        let header = bytes.get(cursor..end).ok_or("invalid command cursor")?;
        let kind = word(header, 0)?;
        let size = word(header, 4)? as usize;
        require(
            size >= 8 && size % 8 == 0 && size <= header.len(),
            "invalid load-command size",
        )?;
        let command = &header[..size];
        match kind {
            0x32 | 0x24 => {
                require(versions.is_none(), "multiple deployment version commands")?;
                let (minimum, sdk) = if kind == 0x32 {
                    require(
                        size >= 24 && word(command, 8)? == 1,
                        "expected macOS build version",
                    )?;
                    let tools = word(command, 20)? as usize;
                    require(
                        tools.checked_mul(8).and_then(|n| n.checked_add(24)) == Some(size),
                        "invalid build-tool table",
                    )?;
                    (version(word(command, 12)?), version(word(command, 16)?))
                } else {
                    require(size == 16, "invalid legacy macOS version command")?;
                    (version(word(command, 8)?), version(word(command, 12)?))
                };
                require(
                    minimum[0] > 0 && minimum <= max_deployment && sdk >= minimum,
                    "deployment metadata outside reviewed ceiling",
                )?;
                versions = Some((minimum, sdk));
            }
            0xe => {
                require(
                    !dyld && named(command, 12)? == "/usr/lib/dyld",
                    "unexpected dynamic loader",
                )?;
                dyld = true;
            }
            0xc | 0x80000018 | 0x8000001f | 0x80000023 | 0x20 => {
                let name = named(command, 24)?;
                require(
                    system_library(name),
                    "dependency outside reviewed system paths",
                )?;
                require(dependencies.insert(name.to_owned()), "duplicate dependency")?;
            }
            0x80000028 => {
                require(!entry && size == 24, "invalid executable entry command")?;
                let offset = wide(command, 8)?;
                require(
                    offset >= HEADER as u64 && offset < bytes.len() as u64,
                    "entry offset outside artifact",
                )?;
                entry = true;
            }
            0x1d => {
                require(!signature && size == 16, "invalid signature load command")?;
                let offset = u64::from(word(command, 8)?);
                let length = u64::from(word(command, 12)?);
                require(
                    offset >= end as u64
                        && length > 0
                        && bounded_range(offset, length, bytes.len()),
                    "signature blob outside artifact",
                )?;
                signature = true;
            }
            0x19 => {
                require(size >= 72, "truncated segment command")?;
                let sections = word(command, 64)? as usize;
                require(
                    sections.checked_mul(80).and_then(|n| n.checked_add(72)) == Some(size)
                        && bounded_range(wide(command, 40)?, wide(command, 48)?, bytes.len()),
                    "invalid segment command bounds",
                )?;
            }
            // The review deliberately recognizes only the command vocabulary of
            // the supported thin, dynamically linked native component format.
            0x2 => require(size == 24, "invalid symbol table command")?,
            0xb => require(size == 80, "invalid dynamic symbol table command")?,
            0x22 | 0x80000022 => require(size == 48, "invalid dyld info command")?,
            0x1b => require(size == 24, "invalid UUID command")?,
            0x2a => require(size == 16, "invalid source version command")?,
            0x26 | 0x29 | 0x2e | 0x80000033 | 0x80000034 => {
                require(
                    size == 16
                        && bounded_range(
                            u64::from(word(command, 8)?),
                            u64::from(word(command, 12)?),
                            bytes.len(),
                        ),
                    "invalid linkedit data bounds",
                )?;
            }
            _ => return Err("unreviewed native load-command kind".into()),
        }
        cursor += size;
    }
    require(
        cursor == end && dyld && entry && !dependencies.is_empty(),
        "incomplete native metadata",
    )?;
    let (minimum, sdk) = versions.ok_or("missing macOS deployment metadata")?;
    Ok(json!({
        "scope": "pinned_native_macos_metadata_review_only",
        "sha256": actual,
        "bytes": bytes.len(),
        "architecture": arch,
        "minimum_macos": minimum,
        "sdk": sdk,
        "deployment_ceiling": max_deployment,
        "dependencies": dependencies,
        "signature_blob_present": signature,
        "signature_verified": false,
        "native_execution_verified": false,
        "component_role_verified": false,
        "publisher_identity_verified": false,
        "production_release_qualified": false,
        "install_authorized": false
    }))
}

/// Review an owner-controlled static file. The independent digest is the
/// identity boundary; this read cannot guarantee later filesystem use.
pub fn review_file(
    path: &Path,
    pin: &str,
    arch: &str,
    max_deployment: [u32; 3],
) -> Result<Value, String> {
    require(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "absolute non-traversing artifact path required",
    )?;
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(parent).map_err(|_| "native artifact ancestor unavailable")?;
        require(
            m.is_dir() && !m.file_type().is_symlink(),
            "nonlocal artifact ancestor",
        )?;
    }
    let before = fs::symlink_metadata(path).map_err(|_| "native artifact unavailable")?;
    require(
        before.is_file() && before.len() <= MAX_BYTES as u64,
        "invalid native artifact file",
    )?;
    let f = File::open(path).map_err(|_| "native artifact open failed")?;
    let mut data = Vec::new();
    f.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "native artifact read failed")?;
    require(
        data.len() as u64 == before.len(),
        "native artifact size changed",
    )?;
    review(&data, pin, arch, max_deployment)
}

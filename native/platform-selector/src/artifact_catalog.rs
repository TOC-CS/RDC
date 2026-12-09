#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema: u32,
    entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    target_id: String,
    revision: String,
    status: String,
    tested_version: Vec<u32>,
    files: Vec<FileSpec>,
    receipt: FileSpec,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileSpec {
    name: String,
    bytes: u64,
    sha256: String,
}

struct TargetRef {
    id: String,
    min: [u32; 4],
    max: Option<[u32; 4]>,
    raw: Value,
}

pub fn select_catalog(
    host: &Value,
    manifest: &Value,
    catalog: &[u8],
    pin: &str,
) -> Result<Value, String> {
    crate::plan(host, manifest)?;

    if !is_lower_hex(pin, 64) {
        return Err("invalid pin".to_string());
    }
    if catalog.is_empty() || catalog.len() > 512 * 1024 {
        return Err("invalid catalog size".to_string());
    }
    let digest = Sha256::digest(catalog)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if digest.as_str() != pin {
        return Err("catalog digest mismatch".to_string());
    }

    let parsed: Catalog =
        serde_json::from_slice(catalog).map_err(|_| "invalid catalog".to_string())?;
    if parsed.schema != 1 || parsed.entries.len() > 64 {
        return Err("invalid catalog".to_string());
    }

    let targets = if parsed.entries.is_empty() {
        Vec::new()
    } else {
        read_targets(manifest)?
    };

    let mut entry_ids = BTreeSet::new();
    for entry in &parsed.entries {
        validate_entry(entry, &targets, &mut entry_ids)?;
    }

    let host_version = if parsed
        .entries
        .iter()
        .any(|entry| entry.status == "review_candidate")
    {
        Some(observed_host_version(host)?)
    } else {
        None
    };

    let mut candidates = Vec::new();
    if let Some(host_version) = host_version {
        for entry in &parsed.entries {
            if entry.status == "review_candidate"
                && normalize_version(&entry.tested_version)? == host_version
            {
                candidates.push(entry);
            }
        }
    }

    let mut selected: Option<&Entry> = None;
    if !candidates.is_empty() {
        let wanted: BTreeSet<String> = candidates
            .iter()
            .map(|entry| entry.target_id.clone())
            .collect();
        let sub_targets: Vec<Value> = targets
            .iter()
            .filter(|target| wanted.contains(&target.id))
            .map(|target| target.raw.clone())
            .collect();
        let submanifest = json!({
            "schema": 1,
            "targets": sub_targets,
        });
        let subplan = crate::plan(host, &submanifest)?;
        let target_id = match subplan.get("target") {
            None | Some(Value::Null) => None,
            Some(Value::Object(target)) => Some(
                target
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "invalid planner response".to_string())?,
            ),
            _ => return Err("invalid planner response".to_string()),
        };
        if let Some(target_id) = target_id {
            selected = candidates
                .iter()
                .copied()
                .filter(|entry| entry.target_id == target_id)
                .min_by(|left, right| left.id.cmp(&right.id));
        }
    }

    let reason = if selected.is_some() {
        "candidate_needs_file_verification"
    } else {
        "no_compatible_candidate"
    };
    let entry = match selected {
        Some(entry) => serde_json::to_value(entry).map_err(|_| "output error".to_string())?,
        None => Value::Null,
    };

    Ok(json!({
        "schema": 1,
        "mode": "catalog_review_only",
        "install_authorized": false,
        "catalog_sha256": pin,
        "entry": entry,
        "reason": reason,
    }))
}

fn read_targets(manifest: &Value) -> Result<Vec<TargetRef>, String> {
    let rows = manifest
        .get("targets")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid manifest".to_string())?;
    let mut ids = BTreeSet::new();
    let mut targets = Vec::with_capacity(rows.len());

    for raw in rows {
        let object = raw
            .as_object()
            .ok_or_else(|| "invalid manifest".to_string())?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "invalid manifest".to_string())?
            .to_owned();
        if !ids.insert(id.clone()) {
            return Err("invalid manifest".to_string());
        }
        let min = version_value(
            object
                .get("min_version")
                .ok_or_else(|| "invalid manifest".to_string())?,
        )?;
        let max = match object.get("max_version") {
            None | Some(Value::Null) => None,
            Some(value) => Some(version_value(value)?),
        };
        targets.push(TargetRef {
            id,
            min,
            max,
            raw: raw.clone(),
        });
    }
    Ok(targets)
}

fn validate_entry(
    entry: &Entry,
    targets: &[TargetRef],
    entry_ids: &mut BTreeSet<String>,
) -> Result<(), String> {
    if !valid_entry_id(&entry.id) || !entry_ids.insert(entry.id.clone()) {
        return Err("invalid catalog entry id".to_string());
    }
    if !is_lower_hex(&entry.revision, 40)
        || (entry.status != "review_candidate" && entry.status != "reference_only")
    {
        return Err("invalid catalog entry".to_string());
    }

    let target = targets
        .iter()
        .find(|target| target.id == entry.target_id)
        .ok_or_else(|| "invalid catalog target".to_string())?;
    let tested = normalize_version(&entry.tested_version)?;
    if tested < target.min || target.max.is_some_and(|max| tested >= max) {
        return Err("invalid tested version".to_string());
    }

    if entry.files.is_empty() || entry.files.len() > 32 {
        return Err("invalid catalog files".to_string());
    }
    validate_file(&entry.receipt, 262_144)?;

    let mut names = BTreeSet::new();
    names.insert(entry.receipt.name.to_ascii_lowercase());
    let mut total = u128::from(entry.receipt.bytes);

    for file in &entry.files {
        validate_file(file, 2_147_483_648)?;
        if !names.insert(file.name.to_ascii_lowercase()) {
            return Err("duplicate file name".to_string());
        }
        total += u128::from(file.bytes);
    }
    if total > 4_294_967_296 {
        return Err("catalog files too large".to_string());
    }
    Ok(())
}

fn validate_file(file: &FileSpec, max_bytes: u64) -> Result<(), String> {
    if !valid_file_name(&file.name)
        || file.bytes == 0
        || file.bytes > max_bytes
        || !is_lower_hex(&file.sha256, 64)
    {
        return Err("invalid catalog file".to_string());
    }
    Ok(())
}

fn valid_entry_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 80
        || !is_lower_alnum(bytes[0])
        || !is_lower_alnum(bytes[bytes.len() - 1])
    {
        return false;
    }
    if !bytes
        .iter()
        .all(|&byte| is_lower_alnum(byte) || byte == b'-')
    {
        return false;
    }
    !is_reserved_device_stem(id)
}

fn valid_file_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 120
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
    {
        return false;
    }
    if !bytes
        .iter()
        .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b' ' | b'_' | b'-'))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    !is_reserved_device_stem(stem)
}

fn is_lower_alnum(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

fn is_reserved_device_stem(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul") {
        return true;
    }
    stem.len() == 4
        && (stem.starts_with("com") || stem.starts_with("lpt"))
        && matches!(stem.as_bytes()[3], b'1'..=b'9')
}

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn observed_host_version(host: &Value) -> Result<[u32; 4], String> {
    let value = host
        .get("version")
        .ok_or_else(|| "invalid host".to_string())?;
    version_value(value)
}

fn version_value(value: &Value) -> Result<[u32; 4], String> {
    let values = value
        .as_array()
        .ok_or_else(|| "invalid version".to_string())?;
    if values.is_empty() || values.len() > 4 {
        return Err("invalid version".to_string());
    }
    let mut version = [0; 4];
    for (index, value) in values.iter().enumerate() {
        let component = value
            .as_u64()
            .ok_or_else(|| "invalid version".to_string())?;
        if component > u32::MAX as u64 {
            return Err("invalid version".to_string());
        }
        version[index] = component as u32;
    }
    Ok(version)
}

fn normalize_version(version: &[u32]) -> Result<[u32; 4], String> {
    if version.is_empty() || version.len() > 4 {
        return Err("invalid version".to_string());
    }
    let mut normalized = [0; 4];
    normalized[..version.len()].copy_from_slice(version);
    Ok(normalized)
}

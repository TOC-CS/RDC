#![forbid(unsafe_code)]

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

const HOST_KEYS: &[&str] = &[
    "os",
    "arch",
    "version",
    "bits",
    "abi",
    "abi_version",
    "ram_mib",
    "disk_mib",
];
const MANIFEST_KEYS: &[&str] = &["schema", "targets"];
const TARGET_KEYS: &[&str] = &[
    "id",
    "os",
    "arch",
    "abi",
    "min_version",
    "max_version",
    "min_abi_version",
    "edition",
    "min_ram_mib",
    "min_disk_mib",
    "status",
];

struct Target {
    id: String,
    os: &'static str,
    arch: &'static str,
    abi: &'static str,
    min_version: [u32; 4],
    max_version: Option<[u32; 4]>,
    min_abi: Option<[u32; 4]>,
    edition: u8,
    min_ram: u64,
    min_disk: u64,
    raw: Value,
}

fn object<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let object = value.as_object()?;
    if object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key)) {
        Some(object)
    } else {
        None
    }
}

fn version(value: &Value) -> Option<[u32; 4]> {
    let values = value.as_array()?;
    if !(1..=4).contains(&values.len()) {
        return None;
    }
    let mut result = [0; 4];
    for (index, value) in values.iter().enumerate() {
        let component = value.as_u64()?;
        if component > u32::MAX as u64 {
            return None;
        }
        result[index] = component as u32;
    }
    Some(result)
}

fn optional_version(value: Option<&Value>) -> Option<Option<[u32; 4]>> {
    match value? {
        Value::Null => Some(None),
        value => Some(Some(version(value)?)),
    }
}

fn parse_os(value: &Value) -> Option<&'static str> {
    Some(match value.as_str()? {
        "macos" => "macos",
        "windows" => "windows",
        "linux" => "linux",
        "freebsd" => "freebsd",
        "android" => "android",
        "ios" => "ios",
        "ipados" => "ipados",
        "chromeos" => "chromeos",
        _ => return None,
    })
}

fn parse_arch(value: &Value) -> Option<&'static str> {
    Some(match value.as_str()? {
        "x86_64" => "x86_64",
        "x86" => "x86",
        "aarch64" => "aarch64",
        "armv7" => "armv7",
        "riscv64" => "riscv64",
        "powerpc64" => "powerpc64",
        _ => return None,
    })
}

fn parse_abi(value: &Value) -> Option<&'static str> {
    Some(match value.as_str()? {
        "darwin" => "darwin",
        "win32" => "win32",
        "glibc" => "glibc",
        "musl" => "musl",
        "android" => "android",
        "ios" => "ios",
        "none" => "none",
        _ => return None,
    })
}

fn consistent_os_abi(os: &str, abi: &str) -> bool {
    matches!(
        (os, abi),
        ("macos", "darwin")
            | ("windows", "win32")
            | ("linux", "glibc")
            | ("linux", "musl")
            | ("android", "android")
            | ("ios", "ios")
            | ("ipados", "ios")
            | ("freebsd", "none")
            | ("chromeos", "none")
    )
}

fn edition_rank(value: &Value) -> Option<u8> {
    Some(match value.as_str()? {
        "standard" => 0,
        "compatibility" => 1,
        "lite" => 2,
        "companion" => 3,
        _ => return None,
    })
}

fn parse_target(value: &Value, ids: &mut BTreeSet<String>) -> Result<Target, String> {
    let object = object(value, TARGET_KEYS).ok_or("target")?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or("target.id")?;
    if !(1..=80).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("target.id".into());
    }
    if !ids.insert(id.to_owned()) {
        return Err("target.id".into());
    }

    let os = parse_os(object.get("os").ok_or("target")?).ok_or("target.os")?;
    let arch = parse_arch(object.get("arch").ok_or("target")?).ok_or("target.arch")?;
    let abi = parse_abi(object.get("abi").ok_or("target")?).ok_or("target.abi")?;
    if !consistent_os_abi(os, abi) {
        return Err("target.abi".into());
    }

    let min_version =
        version(object.get("min_version").ok_or("target")?).ok_or("target.min_version")?;
    let max_version = optional_version(object.get("max_version")).ok_or("target.max_version")?;
    if max_version.is_some_and(|max| max <= min_version) {
        return Err("target.max_version".into());
    }
    let min_abi =
        optional_version(object.get("min_abi_version")).ok_or("target.min_abi_version")?;
    if !matches!(abi, "glibc" | "musl") && min_abi.is_some() {
        return Err("target.min_abi_version".into());
    }

    let edition = edition_rank(object.get("edition").ok_or("target")?).ok_or("target.edition")?;
    let min_ram = object
        .get("min_ram_mib")
        .and_then(Value::as_u64)
        .ok_or("target.min_ram_mib")?;
    let min_disk = object
        .get("min_disk_mib")
        .and_then(Value::as_u64)
        .ok_or("target.min_disk_mib")?;
    if object.get("status").and_then(Value::as_str) != Some("planned") {
        return Err("target.status".into());
    }

    Ok(Target {
        id: id.to_owned(),
        os,
        arch,
        abi,
        min_version,
        max_version,
        min_abi,
        edition,
        min_ram,
        min_disk,
        raw: value.clone(),
    })
}

pub fn plan(
    host: &serde_json::Value,
    manifest: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let host = object(host, HOST_KEYS).ok_or("host")?;
    let os = parse_os(host.get("os").ok_or("host")?).ok_or("host.os")?;
    let arch = parse_arch(host.get("arch").ok_or("host")?).ok_or("host.arch")?;
    let abi = parse_abi(host.get("abi").ok_or("host")?).ok_or("host.abi")?;
    if !consistent_os_abi(os, abi) {
        return Err("host.abi".into());
    }
    let host_version = version(host.get("version").ok_or("host")?).ok_or("host.version")?;
    let bits = host
        .get("bits")
        .and_then(Value::as_u64)
        .ok_or("host.bits")?;
    let expected_bits = if matches!(arch, "x86" | "armv7") {
        32
    } else {
        64
    };
    if bits != expected_bits {
        return Err("host.bits".into());
    }
    let abi_version = optional_version(host.get("abi_version")).ok_or("host.abi_version")?;
    let ram = host
        .get("ram_mib")
        .and_then(Value::as_u64)
        .ok_or("host.ram_mib")?;
    let disk = host
        .get("disk_mib")
        .and_then(Value::as_u64)
        .ok_or("host.disk_mib")?;

    let manifest = object(manifest, MANIFEST_KEYS).ok_or("manifest")?;
    if manifest.get("schema").and_then(Value::as_u64) != Some(1) {
        return Err("manifest.schema".into());
    }
    let values = manifest
        .get("targets")
        .and_then(Value::as_array)
        .ok_or("manifest.targets")?;
    if values.len() > 128 {
        return Err("manifest.targets".into());
    }

    let mut ids = BTreeSet::new();
    let mut targets = Vec::with_capacity(values.len());
    for value in values {
        targets.push(parse_target(value, &mut ids)?);
    }

    let mut best: Option<&Target> = None;
    for target in &targets {
        if target.os != os || target.arch != arch || target.abi != abi {
            continue;
        }
        if host_version < target.min_version {
            continue;
        }
        if target.max_version.is_some_and(|max| host_version >= max) {
            continue;
        }
        if let Some(floor) = target.min_abi {
            match abi_version {
                Some(version) if version >= floor => {}
                _ => continue,
            }
        }
        if ram < target.min_ram || disk < target.min_disk {
            continue;
        }
        match best {
            Some(current)
                if (target.edition, target.id.as_str())
                    >= (current.edition, current.id.as_str()) => {}
            _ => best = Some(target),
        }
    }

    let (target, reason) = match best {
        Some(target) => (target.raw.clone(), "planned_target"),
        None => (Value::Null, "no_compatible_target"),
    };
    Ok(json!({
        "schema": 1,
        "mode": "planning_only",
        "install_authorized": false,
        "target": target,
        "reason": reason
    }))
}

pub mod host_probe;

pub mod artifact_catalog;
pub mod artifact_review;

pub mod shared_lifecycle;

pub mod controller_setup;

pub mod portable_host_probe;

pub mod download_advice;

pub mod native_macos_review;

pub mod package_stream;

#[path = "../wireless/src/verify.rs"]
pub mod wireless_update;

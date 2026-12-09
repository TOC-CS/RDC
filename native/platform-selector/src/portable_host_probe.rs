#![forbid(unsafe_code)]

use serde_json::json;

fn bad<T>() -> Result<T, String> {
    Err("invalid host observation".into())
}

fn decimal(s: &str) -> Result<u64, String> {
    let t = s.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return bad();
    }
    t.parse::<u64>()
        .map_err(|_| "invalid host observation".into())
}

fn decimal32(s: &str) -> Result<u32, String> {
    u32::try_from(decimal(s)?).map_err(|_| "invalid host observation".into())
}

fn strict32(s: &str) -> Result<u32, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return bad();
    }
    s.parse::<u32>()
        .map_err(|_| "invalid host observation".into())
}

fn kernel_version(s: &str) -> Result<[u32; 3], String> {
    let mut parts = s.splitn(3, '.');
    let major = strict32(parts.next().unwrap_or(""))?;
    let minor = match parts.next() {
        Some(v) => strict32(v)?,
        None => return bad(),
    };
    let rest = match parts.next() {
        Some(v) => v,
        None => return bad(),
    };
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return bad();
    }
    let patch = strict32(&rest[..digits])?;
    let suffix = &rest[digits..];
    if !suffix.is_empty() {
        let b = suffix.as_bytes();
        if b.len() > 64
            || !matches!(b[0], b'-' | b'+' | b'.' | b'_')
            || !b[1..].iter().any(|c| c.is_ascii_alphanumeric())
            || !b[1..]
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'+' | b'.' | b'_'))
        {
            return bad();
        }
    }
    Ok([major, minor, patch])
}

fn libc_observation(s: &str) -> Result<(&'static str, [u32; 2]), String> {
    let (name, version) = match s.split_once(' ') {
        Some(v) => v,
        None => return bad(),
    };
    let abi = match name {
        "glibc" => "glibc",
        "musl" => "musl",
        _ => return bad(),
    };
    let (major, minor) = match version.split_once('.') {
        Some(v) => v,
        None => return bad(),
    };
    Ok((abi, [strict32(major)?, strict32(minor)?]))
}

pub fn linux_observation(
    machine: &str,
    kernel: &str,
    libc: &str,
    memory_kib: &str,
    disk_kib: &str,
    bits: u32,
) -> Result<serde_json::Value, String> {
    let (arch, width) = match machine {
        "x86_64" => ("x86_64", 64),
        "aarch64" => ("aarch64", 64),
        "i386" | "i486" | "i586" | "i686" => ("x86", 32),
        "armv7l" => ("armv7", 32),
        "riscv64" => ("riscv64", 64),
        "ppc64" | "ppc64le" => ("powerpc64", 64),
        _ => return bad(),
    };
    if bits != width {
        return bad();
    }
    let version = kernel_version(kernel)?;
    let (abi, abi_version) = libc_observation(libc)?;
    let memory = decimal(memory_kib)?;
    let disk = decimal(disk_kib)?;
    if memory == 0 {
        return bad();
    }
    Ok(json!({
        "os": "linux",
        "arch": arch,
        "version": version,
        "bits": width,
        "abi": abi,
        "abi_version": abi_version,
        "ram_mib": memory / 1024,
        "disk_mib": disk / 1024
    }))
}

pub fn windows_observation(
    native_machine: &str,
    process_bits: u32,
    os_major: &str,
    os_minor: &str,
    os_build: &str,
    memory_bytes: &str,
    disk_bytes: &str,
) -> Result<serde_json::Value, String> {
    let (arch, width) = match native_machine {
        "AMD64" => ("x86_64", 64),
        "ARM64" => ("aarch64", 64),
        "x86" => ("x86", 32),
        _ => return bad(),
    };
    if process_bits != width {
        return bad();
    }
    let major = decimal32(os_major)?;
    let minor = decimal32(os_minor)?;
    let build = decimal32(os_build)?;
    if major == 0 || build == 0 {
        return bad();
    }
    let memory = decimal(memory_bytes)?;
    let disk = decimal(disk_bytes)?;
    if memory == 0 {
        return bad();
    }
    Ok(json!({
        "os": "windows",
        "arch": arch,
        "version": [major, minor, build],
        "bits": width,
        "abi": "win32",
        "abi_version": null,
        "ram_mib": memory / 1_048_576,
        "disk_mib": disk / 1_048_576
    }))
}

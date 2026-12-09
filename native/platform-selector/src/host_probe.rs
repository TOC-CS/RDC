#![forbid(unsafe_code)]

use serde_json::json;

const MAX_DISK_REPORT_BYTES: usize = 64 * 1024;

pub fn macos_observation(
    version: &str,
    machine: &str,
    arm64: Option<&str>,
    translated: Option<&str>,
    memory_bytes: &str,
    disk_report: &str,
) -> Result<serde_json::Value, String> {
    let version = parse_version(version)?;
    let arch = parse_arch(machine, arm64, translated)?;
    let ram_mib = parse_memory(memory_bytes)?;
    let disk_mib = parse_disk(disk_report)?;

    Ok(json!({
        "os": "macos",
        "arch": arch,
        "version": version,
        "bits": 64,
        "abi": "darwin",
        "abi_version": null,
        "ram_mib": ram_mib,
        "disk_mib": disk_mib
    }))
}

pub fn observe_macos(destination: &std::path::Path) -> Result<serde_json::Value, String> {
    #[cfg(target_os = "macos")]
    {
        macos_probe::observe(destination)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = destination;
        Err("macOS host probing is unsupported on this platform".to_string())
    }
}

fn error(message: &'static str) -> String {
    message.to_string()
}

fn parse_version(input: &str) -> Result<Vec<u32>, String> {
    let field = input.trim();
    let mut components = Vec::with_capacity(4);

    for component in field.split('.') {
        if components.len() == 4
            || component.is_empty()
            || !component.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(error("invalid macOS product version"));
        }
        components.push(
            component
                .parse::<u32>()
                .map_err(|_| error("invalid macOS product version"))?,
        );
    }

    Ok(components)
}

fn parse_arch(
    machine: &str,
    arm64: Option<&str>,
    translated: Option<&str>,
) -> Result<&'static str, String> {
    let arm64 = parse_capability(arm64)?;
    let translated = parse_capability(translated)?;

    match machine.trim() {
        "arm64" => match (arm64, translated) {
            (Some(true), None | Some(false)) => Ok("aarch64"),
            _ => Err(error("inconsistent macOS architecture capabilities")),
        },
        "x86_64" => match (arm64, translated) {
            (Some(true), Some(true)) => Ok("aarch64"),
            (None | Some(false), None | Some(false)) => Ok("x86_64"),
            _ => Err(error("inconsistent macOS architecture capabilities")),
        },
        _ => Err(error("unsupported macOS machine architecture")),
    }
}

fn parse_capability(value: Option<&str>) -> Result<Option<bool>, String> {
    match value.map(str::trim) {
        None => Ok(None),
        Some("0") => Ok(Some(false)),
        Some("1") => Ok(Some(true)),
        Some(_) => Err(error("invalid macOS sysctl capability value")),
    }
}

fn parse_memory(input: &str) -> Result<u64, String> {
    let input = input.trim();
    if input.is_empty() || !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(error("invalid macOS memory size"));
    }
    let bytes = input
        .parse::<u64>()
        .map_err(|_| error("invalid macOS memory size"))?;
    if bytes == 0 {
        return Err(error("macOS memory size must be nonzero"));
    }
    Ok(bytes / 1_048_576)
}

fn parse_disk(report: &str) -> Result<u64, String> {
    if report.is_empty() || report.len() > MAX_DISK_REPORT_BYTES {
        return Err(error("invalid df report"));
    }

    let mut lines = report.lines();
    let header = lines.next().ok_or_else(|| error("invalid df report"))?;
    let row = lines.next().ok_or_else(|| error("invalid df report"))?;
    if lines.next().is_some() || !valid_df_header(header) {
        return Err(error("invalid df report"));
    }

    let fields: Vec<&str> = row.split_whitespace().collect();
    if fields.len() < 6 || !fields[5].starts_with('/') {
        return Err(error("invalid df report"));
    }
    if !valid_local_disk_source(fields[0]) {
        return Err(error("invalid local disk source in df report"));
    }

    let _total = parse_df_number(fields[1])?;
    let _used = parse_df_number(fields[2])?;
    let available = parse_df_number(fields[3])?;
    parse_capacity(fields[4])?;

    Ok(available / 1024)
}

fn valid_df_header(header: &str) -> bool {
    let mut fields = header.split_whitespace();
    for expected in [
        "Filesystem",
        "1024-blocks",
        "Used",
        "Available",
        "Capacity",
        "Mounted",
        "on",
    ] {
        if fields.next() != Some(expected) {
            return false;
        }
    }
    fields.next().is_none()
}

fn parse_df_number(field: &str) -> Result<u64, String> {
    if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(error("invalid numeric field in df report"));
    }
    field
        .parse::<u64>()
        .map_err(|_| error("invalid numeric field in df report"))
}

fn parse_capacity(field: &str) -> Result<(), String> {
    let digits = field
        .strip_suffix('%')
        .ok_or_else(|| error("invalid capacity in df report"))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(error("invalid capacity in df report"));
    }
    let capacity = digits
        .parse::<u64>()
        .map_err(|_| error("invalid capacity in df report"))?;
    if capacity > 100 {
        return Err(error("invalid capacity in df report"));
    }
    Ok(())
}

fn valid_local_disk_source(source: &str) -> bool {
    let Some(rest) = source.strip_prefix("/dev/disk") else {
        return false;
    };
    let bytes = rest.as_bytes();
    let mut index = 0;

    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 0 {
        return false;
    }

    while index < bytes.len() {
        if bytes[index] != b's' {
            return false;
        }
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if start == index {
            return false;
        }
    }

    true
}

#[cfg(target_os = "macos")]
mod macos_probe {
    use serde_json::Value;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};

    const MAX_OUTPUT_BYTES: usize = 64 * 1024;

    pub(super) fn observe(destination: &Path) -> Result<Value, String> {
        if path_has_control(destination) {
            return Err("destination path contains control characters".to_string());
        }

        let canonical = std::fs::canonicalize(destination)
            .map_err(|_| "destination must be an existing accessible directory".to_string())?;
        let metadata = std::fs::metadata(&canonical)
            .map_err(|_| "destination must be an existing accessible directory".to_string())?;
        if !metadata.is_dir() {
            return Err("destination must be a directory".to_string());
        }
        if path_has_control(&canonical) {
            return Err("destination path contains control characters".to_string());
        }

        let version = required("/usr/bin/sw_vers", &[OsStr::new("-productVersion")])?;
        let machine = required("/usr/bin/uname", &[OsStr::new("-m")])?;
        let arm64 = optional("hw.optional.arm64")?;
        let translated = optional("sysctl.proc_translated")?;
        let memory = required(
            "/usr/sbin/sysctl",
            &[OsStr::new("-n"), OsStr::new("hw.memsize")],
        )?;
        let disk = required("/bin/df", &[OsStr::new("-Pk"), canonical.as_os_str()])?;

        super::macos_observation(
            chomp(&version),
            chomp(&machine),
            arm64.as_deref(),
            translated.as_deref(),
            chomp(&memory),
            &disk,
        )
    }

    fn path_has_control(path: &Path) -> bool {
        path.as_os_str()
            .as_bytes()
            .iter()
            .any(|byte| byte.is_ascii_control())
            || path
                .to_string_lossy()
                .chars()
                .any(|character| character.is_control())
    }

    fn required(program: &str, arguments: &[&OsStr]) -> Result<String, String> {
        let output = run(program, arguments)?;
        if !output.status.success() {
            return Err("required macOS host probe failed".to_string());
        }
        if !output.stderr.is_empty() {
            return Err("required macOS host probe returned unexpected diagnostics".to_string());
        }
        let stdout = std::str::from_utf8(&output.stdout)
            .map_err(|_| "required macOS host probe returned invalid UTF-8".to_string())?;
        Ok(stdout.to_owned())
    }

    fn optional(key: &str) -> Result<Option<String>, String> {
        let output = run("/usr/sbin/sysctl", &[OsStr::new("-n"), OsStr::new(key)])?;

        if output.status.success() {
            if !output.stderr.is_empty() {
                return Err(
                    "optional macOS sysctl probe returned unexpected diagnostics".to_string(),
                );
            }
            let stdout = std::str::from_utf8(&output.stdout)
                .map_err(|_| "optional macOS sysctl probe returned invalid UTF-8".to_string())?;
            let value = chomp(stdout);
            if value.is_empty() {
                Ok(None)
            } else {
                Ok(Some(value.to_owned()))
            }
        } else {
            let stderr = std::str::from_utf8(&output.stderr)
                .map_err(|_| "optional macOS sysctl probe returned invalid UTF-8".to_string())?;
            if output.stdout.is_empty() && is_absent_sysctl_message(stderr, key) {
                Ok(None)
            } else {
                Err("optional macOS sysctl probe failed".to_string())
            }
        }
    }

    fn run(program: &str, arguments: &[&OsStr]) -> Result<Output, String> {
        let output = Command::new(program)
            .args(arguments)
            .env_clear()
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .env("SYSTEM_VERSION_COMPAT", "0")
            .stdin(Stdio::null())
            .output()
            .map_err(|_| "failed to execute macOS host probe".to_string())?;

        if output.stdout.len() > MAX_OUTPUT_BYTES || output.stderr.len() > MAX_OUTPUT_BYTES {
            return Err("macOS host probe output exceeded the size limit".to_string());
        }
        Ok(output)
    }

    fn chomp(value: &str) -> &str {
        let value = value.strip_suffix('\n').unwrap_or(value);
        value.strip_suffix('\r').unwrap_or(value)
    }

    fn is_absent_sysctl_message(stderr: &str, key: &str) -> bool {
        let Some(message) = stderr.trim().strip_prefix("sysctl: ") else {
            return false;
        };

        for prefix in ["unknown oid", "unknown key"] {
            if let Some(rest) = message.strip_prefix(prefix) {
                return sysctl_name_matches(rest, key);
            }
        }
        if let Some(rest) = message.strip_prefix("name2oid:") {
            return sysctl_name_matches(rest, key);
        }
        for prefix in ["oid ", "key "] {
            let name = message
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(" not found"));
            if let Some(name) = name {
                return sysctl_name_matches(name, key);
            }
        }
        false
    }

    fn sysctl_name_matches(text: &str, key: &str) -> bool {
        let text = text.trim();
        let text = text.strip_prefix(':').unwrap_or(text).trim();
        text == key
            || text
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
                .is_some_and(|value| value == key)
            || text
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .is_some_and(|value| value == key)
    }

    #[cfg(test)]
    mod tests {
        use super::is_absent_sysctl_message;

        #[test]
        fn only_matching_absent_sysctl_is_accepted() {
            let key = "hw.optional.arm64";
            for msg in [
                "sysctl: unknown oid 'hw.optional.arm64'\n",
                "sysctl: unknown key hw.optional.arm64",
                "sysctl: oid hw.optional.arm64 not found",
            ] {
                assert!(is_absent_sysctl_message(msg, key));
            }
            for msg in [
                "sysctl: unknown oid 'sysctl.proc_translated'",
                "sysctl: permission denied",
                "sysctl: unknown oid 'hw.optional.arm64'\nadditional error",
                "unrelated warning",
                "",
            ] {
                assert!(!is_absent_sysctl_message(msg, key));
            }
        }
    }
}

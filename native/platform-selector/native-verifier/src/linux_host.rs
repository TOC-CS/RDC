#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

const MAX_KERNEL_RELEASE_LEN: usize = 160;
const MAX_OS_RELEASE_LEN: usize = 65_536;
const MAX_IDENTIFIER_LEN: usize = 80;

/// Installer-only portable Linux host contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinuxHost {
    pub os: String,
    pub arch: String,
    pub version: [u32; 3],
    /// Declared CPython requirement; this is not an observation.
    pub python: [u32; 3],
    pub kernel_release: String,
    pub libc: String,
    pub libc_version: [u32; 2],
    pub distribution_id: String,
    pub distribution_version: String,
}

impl LinuxHost {
    pub fn validate(&self) -> Result<(), String> {
        if self.os != "linux" {
            return Err("os must be exactly `linux`".to_owned());
        }
        if !matches!(self.arch.as_str(), "x86_64" | "aarch64") {
            return Err("arch must be `x86_64` or `aarch64`".to_owned());
        }
        if self.libc != "glibc" {
            return Err("libc must be exactly `glibc`".to_owned());
        }

        let kernel_version = parse_kernel_release(&self.kernel_release)?;
        if kernel_version != self.version {
            return Err(format!(
                "kernel release components {kernel_version:?} do not match version {:?}",
                self.version
            ));
        }
        validate_identifier("distribution_id", &self.distribution_id)?;
        validate_identifier("distribution_version", &self.distribution_version)?;
        Ok(())
    }

    /// Builds the contract from installer observations. `python` is only a
    /// declared requirement. `machine` and `kernel_release` may end with one
    /// LF, which is removed; no other surrounding whitespace is accepted.
    pub fn from_observations(
        machine: &str,
        kernel_release: &str,
        libc_report: &str,
        os_release: &str,
        python: [u32; 3],
    ) -> Result<LinuxHost, String> {
        let machine = trim_one_lf(machine);
        if !matches!(machine, "x86_64" | "aarch64") {
            return Err("machine must be `x86_64` or `aarch64`".to_owned());
        }

        let kernel_release = trim_one_lf(kernel_release);
        let version = parse_kernel_release(kernel_release)?;
        let libc_version = parse_libc_report(libc_report)?;
        let (distribution_id, distribution_version) = parse_os_release(os_release)?;

        let host = LinuxHost {
            os: "linux".to_owned(),
            arch: machine.to_owned(),
            version,
            python,
            kernel_release: kernel_release.to_owned(),
            libc: "glibc".to_owned(),
            libc_version,
            distribution_id,
            distribution_version,
        };
        host.validate()?;
        Ok(host)
    }
}

/// Exact module-level API used by the shared verifier launcher.
pub fn from_observations(
    machine: &str,
    kernel_release: &str,
    libc_report: &str,
    os_release: &str,
    python: [u32; 3],
) -> Result<LinuxHost, String> {
    LinuxHost::from_observations(machine, kernel_release, libc_report, os_release, python)
}

fn trim_one_lf(value: &str) -> &str {
    value.strip_suffix('\n').unwrap_or(value)
}

fn parse_kernel_release(release: &str) -> Result<[u32; 3], String> {
    if release.is_empty() || release.len() > MAX_KERNEL_RELEASE_LEN || !release.is_ascii() {
        return Err("kernel release must be 1..=160 ASCII bytes".to_owned());
    }

    let bytes = release.as_bytes();
    let mut offset = 0;
    let mut version = [0_u32; 3];

    for (index, component) in version.iter_mut().enumerate() {
        let start = offset;
        while offset < bytes.len() && bytes[offset].is_ascii_digit() {
            offset += 1;
        }
        if start == offset {
            return Err("kernel release must contain three numeric components".to_owned());
        }
        *component = parse_decimal(&release[start..offset], "kernel version component")?;
        if index < 2 {
            if bytes.get(offset) != Some(&b'.') {
                return Err("kernel release must contain three numeric components".to_owned());
            }
            offset += 1;
        }
    }

    if let Some(&first_suffix) = bytes.get(offset) {
        if !matches!(first_suffix, b'-' | b'+' | b'.' | b'_') {
            return Err("kernel release suffix is malformed".to_owned());
        }
        if !bytes[offset + 1..]
            .iter()
            .all(|b| is_kernel_suffix_byte(*b))
        {
            return Err("kernel release suffix is malformed".to_owned());
        }
    }
    Ok(version)
}

fn is_kernel_suffix_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'_' | b'-')
}

fn parse_decimal(text: &str, field: &str) -> Result<u32, String> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{field} must be an ASCII decimal integer"));
    }
    text.parse::<u32>()
        .map_err(|_| format!("{field} is outside the u32 range"))
}

fn parse_libc_report(report: &str) -> Result<[u32; 2], String> {
    let report = trim_one_lf(report);
    let versions = report
        .strip_prefix("glibc ")
        .ok_or_else(|| "libc report must have the form `glibc major.minor`".to_owned())?;
    let (major, minor) = versions
        .split_once('.')
        .ok_or_else(|| "libc report must have the form `glibc major.minor`".to_owned())?;
    Ok([
        parse_decimal(major, "glibc major version")?,
        parse_decimal(minor, "glibc minor version")?,
    ])
}

/// Parses only the selected line-oriented fields. Other fields and comments
/// are ignored, never evaluated. Selected values permit no escapes or trailing
/// content.
fn parse_os_release(input: &str) -> Result<(String, String), String> {
    if input.len() > MAX_OS_RELEASE_LEN {
        return Err("os-release exceeds 65536 bytes".to_owned());
    }
    if input.chars().any(|c| c != '\n' && c.is_control()) {
        return Err("os-release contains NUL or an unsupported control character".to_owned());
    }

    let mut id = None;
    let mut version_id = None;

    for line in input.split('\n') {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(raw) = line.strip_prefix("ID=") {
            if id.is_some() {
                return Err("os-release contains duplicate ID keys".to_owned());
            }
            id = Some(parse_os_release_value(raw, "ID")?);
        } else if let Some(raw) = line.strip_prefix("VERSION_ID=") {
            if version_id.is_some() {
                return Err("os-release contains duplicate VERSION_ID keys".to_owned());
            }
            version_id = Some(parse_os_release_value(raw, "VERSION_ID")?);
        } else if let Some((name, _)) = line.split_once('=') {
            if matches!(name.trim(), "ID" | "VERSION_ID") {
                return Err("malformed selected os-release assignment".to_owned());
            }
        } else if matches!(line.trim(), "ID" | "VERSION_ID") {
            return Err("malformed selected os-release assignment".to_owned());
        }
    }

    let id = id.ok_or_else(|| "os-release is missing ID".to_owned())?;
    let version_id = version_id.ok_or_else(|| "os-release is missing VERSION_ID".to_owned())?;
    Ok((id, version_id))
}

fn parse_os_release_value(raw: &str, key: &str) -> Result<String, String> {
    let value = if let Some(rest) = raw.strip_prefix('"') {
        rest.strip_suffix('"')
            .ok_or_else(|| format!("{key} has an unterminated double quote"))?
    } else if let Some(rest) = raw.strip_prefix('\'') {
        rest.strip_suffix('\'')
            .ok_or_else(|| format!("{key} has an unterminated single quote"))?
    } else {
        raw
    };
    validate_identifier(key, value)?;
    Ok(value.to_owned())
}

fn validate_identifier(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_IDENTIFIER_LEN {
        return Err(format!("{field} must contain 1..=80 ASCII bytes"));
    }
    if !value.bytes().all(is_identifier_byte) {
        return Err(format!(
            "{field} contains characters outside [A-Za-z0-9._-]"
        ));
    }
    Ok(())
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const KERNEL: &str = "7.0.0-38-generic";
    const LIBC: &str = "glibc 2.43";
    const OS_RELEASE: &str =
        "NAME=Ubuntu\nID=ubuntu\nVERSION_ID=\"26.04\"\nPRETTY_NAME=\"Ubuntu 26.04 LTS\"\n";

    fn observe(
        machine: &str,
        kernel_release: &str,
        libc_report: &str,
        os_release: &str,
    ) -> Result<LinuxHost, String> {
        LinuxHost::from_observations(machine, kernel_release, libc_report, os_release, [3, 14, 4])
    }

    fn observe_with(os_release: &str) -> Result<LinuxHost, String> {
        observe("x86_64", KERNEL, LIBC, os_release)
    }

    fn qualified_host() -> LinuxHost {
        observe("x86_64", KERNEL, LIBC, OS_RELEASE)
            .expect("qualified Ubuntu observation must parse")
    }

    #[test]
    fn accepts_qualified_ubuntu_2604_host() {
        let host = qualified_host();
        assert_eq!(
            host,
            LinuxHost {
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                version: [7, 0, 0],
                python: [3, 14, 4],
                kernel_release: "7.0.0-38-generic".to_owned(),
                libc: "glibc".to_owned(),
                libc_version: [2, 43],
                distribution_id: "ubuntu".to_owned(),
                distribution_version: "26.04".to_owned(),
            }
        );
        assert_eq!(host.validate(), Ok(()));
    }

    #[test]
    fn accepts_only_one_trailing_lf_on_observations() {
        let host = observe("x86_64\n", "7.0.0-38-generic\n", "glibc 2.43\n", OS_RELEASE)
            .expect("single trailing LF is permitted");
        assert_eq!(host.arch, "x86_64");
        assert!(observe("x86_64\n\n", KERNEL, LIBC, OS_RELEASE).is_err());
        assert!(observe("x86_64", "7.0.0-38-generic\n\n", LIBC, OS_RELEASE).is_err());
        assert!(observe("x86_64", KERNEL, "glibc 2.43\n\n", OS_RELEASE).is_err());
    }

    #[test]
    fn rejects_bad_kernel_suffixes_overflow_and_version_mismatch() {
        for kernel in [
            "7.0.0-38 generic",
            "7.0.0-38-generic!",
            "7.0.0generic",
            "4294967296.0.0",
        ] {
            assert!(
                observe("x86_64", kernel, LIBC, OS_RELEASE).is_err(),
                "kernel release unexpectedly accepted: {kernel}"
            );
        }

        let mut host = qualified_host();
        host.version = [7, 0, 1];
        assert!(host.validate().is_err());
    }

    #[test]
    fn rejects_missing_and_duplicate_selected_os_release_fields() {
        for os_release in [
            "VERSION_ID=26.04\n",
            "ID=ubuntu\n",
            "ID=ubuntu\nID=ubuntu\nVERSION_ID=26.04\n",
            "ID=ubuntu\nVERSION_ID=26.04\nVERSION_ID=26.04\n",
        ] {
            assert!(observe_with(os_release).is_err());
        }
    }

    #[test]
    fn rejects_unsafe_or_non_simple_quote_syntax() {
        for os_release in [
            "ID=\"ubuntu\nVERSION_ID=26.04\n",
            "ID='ubuntu'trailing\nVERSION_ID=26.04\n",
            "ID=\"$(id)\"\nVERSION_ID=26.04\n",
            "ID=ubuntu\nVERSION_ID=\"26.04\" # comment\n",
            "ID=ubuntu\nVERSION_ID='26.04\n",
        ] {
            assert!(observe_with(os_release).is_err());
        }
    }

    #[test]
    fn rejects_unsupported_architecture_and_libc() {
        assert!(observe("arm64", KERNEL, LIBC, OS_RELEASE).is_err());
        assert!(observe("x86_64", KERNEL, "musl 1.2.5", OS_RELEASE).is_err());
        assert!(observe("aarch64", KERNEL, "glibc 2.43.1", OS_RELEASE).is_err());

        let mut host = qualified_host();
        host.libc = "musl".to_owned();
        assert!(host.validate().is_err());
    }
}

#![forbid(unsafe_code)]
//! Standalone read-only native macOS/Linux verifier. No Python or catalogue.
use rdc_selected_manifest_review::{
    authenticate_linux_manifest, authenticate_manifest,
    linux_host::{from_observations, LinuxHost},
    MacHost, MAX_MANIFEST,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read,
    path::{Component, Path},
    process::Command,
};

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(reason.into())
    }
}

// Owner-controlled static local paths, as for the existing installer review.
// File pins and signature, not these path checks, authenticate the bytes.
fn read_regular(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    require(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "absolute non-traversing input path required",
    )?;
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(parent).map_err(|_| "input parent unavailable")?;
        require(
            m.is_dir() && !m.file_type().is_symlink(),
            "nonlocal or symlink input parent",
        )?;
    }
    let before = fs::symlink_metadata(path).map_err(|_| "input unavailable")?;
    require(
        before.is_file()
            && !before.file_type().is_symlink()
            && before.len() > 0
            && before.len() <= limit as u64,
        "invalid input file",
    )?;
    let file = fs::File::open(path).map_err(|_| "input open failed")?;
    let opened = file.metadata().map_err(|_| "input metadata unavailable")?;
    require(
        opened.is_file() && same_file(&before, &opened),
        "input changed before read",
    )?;
    let mut data = Vec::new();
    (&file)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "input read failed")?;
    require(
        data.len() == before.len() as usize
            && same_file(
                &before,
                &file.metadata().map_err(|_| "input metadata unavailable")?,
            )
            && same_file(
                &before,
                &fs::symlink_metadata(path).map_err(|_| "input path changed")?,
            ),
        "input changed during read",
    )?;
    Ok(data)
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.mode() == b.mode()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.is_file() == b.is_file() && a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn version(s: &str, exact: bool) -> Result<[u32; 3], String> {
    let mut v = [0; 3];
    let mut n = 0;
    for (i, p) in s.split('.').enumerate() {
        require(
            i < 3 && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()),
            "invalid version",
        )?;
        v[i] = p.parse().map_err(|_| "invalid version component")?;
        n += 1;
    }
    require(!exact || n == 3, "expected three version components")?;
    Ok(v)
}

fn os_command(path: &str, args: &[&str]) -> Result<std::process::Output, String> {
    let r = Command::new(path)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .output()
        .map_err(|_| "native host probe failed")?;
    require(
        r.stdout.len() <= 1024 && r.stderr.len() <= 1024,
        "native probe output exceeds bound",
    )?;
    Ok(r)
}

fn output_text(r: std::process::Output) -> Result<String, String> {
    require(
        r.status.success() && r.stderr.is_empty(),
        "native host probe failed",
    )?;
    Ok(String::from_utf8(r.stdout)
        .map_err(|_| "invalid native probe output")?
        .trim()
        .to_owned())
}

fn macos_host(python: [u32; 3]) -> Result<MacHost, String> {
    require(
        cfg!(target_os = "macos") && cfg!(target_pointer_width = "64"),
        "only native 64-bit macOS qualified",
    )?;
    let machine = output_text(os_command("/usr/bin/uname", &["-m"])?)?;
    let build_arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => return Err("unsupported native architecture".into()),
    };
    require(machine == build_arch, "architecture observation differs")?;
    let translated = os_command("/usr/sbin/sysctl", &["-n", "sysctl.proc_translated"])?;
    if translated.status.success() {
        require(
            output_text(translated)? == "0",
            "translated process rejected",
        )?;
    } else {
        require(
            build_arch == "x86_64"
                && translated.stdout.is_empty()
                && String::from_utf8_lossy(&translated.stderr).contains("unknown oid")
                && String::from_utf8_lossy(&translated.stderr).contains("sysctl.proc_translated"),
            "unable to establish native process",
        )?;
    }
    let arm = os_command("/usr/sbin/sysctl", &["-n", "hw.optional.arm64"])?;
    if arm.status.success() {
        require(
            output_text(arm)? == if build_arch == "arm64" { "1" } else { "0" },
            "native CPU capabilities differ",
        )?;
    } else {
        require(
            build_arch == "x86_64"
                && arm.stdout.is_empty()
                && String::from_utf8_lossy(&arm.stderr).contains("unknown oid")
                && String::from_utf8_lossy(&arm.stderr).contains("hw.optional.arm64"),
            "unable to establish native CPU",
        )?;
    }
    let os_version = output_text(os_command("/usr/bin/sw_vers", &["-productVersion"])?)?;
    Ok(MacHost {
        os: "macos".into(),
        arch: build_arch.into(),
        version: version(&os_version, false)?,
        python,
    })
}

fn linux_report(path: &str, args: &[&str]) -> Result<String, String> {
    let r = os_command(path, args)?;
    require(
        r.status.success() && r.stderr.is_empty(),
        "Linux host probe failed",
    )?;
    let text = String::from_utf8(r.stdout).map_err(|_| "invalid Linux host report")?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

fn linux_host(python: [u32; 3]) -> Result<LinuxHost, String> {
    require(
        cfg!(target_os = "linux") && cfg!(target_env = "gnu") && cfg!(target_pointer_width = "64"),
        "only 64-bit glibc Linux supported",
    )?;
    require(
        linux_report("/usr/bin/uname", &["-s"])? == "Linux",
        "kernel family differs",
    )?;
    let machine = linux_report("/usr/bin/uname", &["-m"])?;
    require(
        matches!(std::env::consts::ARCH, "x86_64" | "aarch64") && machine == std::env::consts::ARCH,
        "architecture observation differs",
    )?;
    let kernel = linux_report("/usr/bin/uname", &["-r"])?;
    let libc = os_command("/usr/bin/getconf", &["GNU_LIBC_VERSION"])?;
    require(
        libc.status.success() && libc.stderr.is_empty(),
        "glibc observation failed",
    )?;
    let libc_report = String::from_utf8(libc.stdout).map_err(|_| "invalid libc report")?;
    // os-release convention: /etc/os-release takes precedence. Permit only
    // the conventional vendor-file symlink, not arbitrary redirected paths.
    let path = Path::new("/etc/os-release");
    let vendor = Path::new("/usr/lib/os-release");
    let actual = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            require(
                fs::canonicalize(path).map_err(|_| "os-release symlink unavailable")? == vendor,
                "unexpected os-release symlink target",
            )?;
            vendor
        }
        Ok(_) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vendor,
        Err(_) => return Err("os-release metadata unavailable".into()),
    };
    let data = read_regular(actual, 65536)?;
    let os_release = String::from_utf8(data).map_err(|_| "invalid os-release encoding")?;
    from_observations(&machine, &kernel, &libc_report, &os_release, python)
}

fn run() -> Result<(), String> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let flags = [
        "--manifest",
        "--manifest-sha256",
        "--release",
        "--signature",
        "--review-public-key",
        "--trusted-review-key-sha256",
        "--expected-python",
    ];
    require(
        args.len() == flags.len() * 2 || args.len() == (flags.len() + 1) * 2,
        "expected exact seven named inputs",
    )?;
    let mut values = BTreeMap::new();
    for pair in args.chunks_exact(2) {
        let k = pair[0].to_str().ok_or("invalid option")?;
        require(
            (flags.contains(&k) || k == "--payload-directory")
                && values.insert(k, &pair[1]).is_none(),
            "unknown or duplicate option",
        )?;
    }
    let get = |k: &str| {
        values
            .get(k)
            .copied()
            .ok_or_else(|| "missing required option".to_owned())
    };
    let text = |k: &str| {
        get(k)?
            .to_str()
            .ok_or_else(|| "invalid text option".to_owned())
    };
    let python = version(text("--expected-python")?, true)?;
    let raw = read_regular(Path::new(get("--manifest")?), MAX_MANIFEST)?;
    let sig = read_regular(Path::new(get("--signature")?), 64)?;
    let key = read_regular(Path::new(get("--review-public-key")?), 32)?;
    let pin = text("--manifest-sha256")?;
    let release = text("--release")?;
    let key_pin = text("--trusted-review-key-sha256")?;
    let selection = if cfg!(target_os = "macos") {
        authenticate_manifest(
            &raw,
            pin,
            release,
            &macos_host(python)?,
            &sig,
            &key,
            key_pin,
        )?
    } else if cfg!(target_os = "linux") {
        authenticate_linux_manifest(
            &raw,
            pin,
            release,
            &linux_host(python)?,
            &sig,
            &key,
            key_pin,
        )?
    } else {
        return Err("unsupported native verifier platform".into());
    };
    let mut result = if let Some(directory) = values.get("--payload-directory") {
        selection.verify_payload_directory(Path::new(directory))?
    } else {
        selection.into_report()
    };
    result["native_os_cpu_verified"] = true.into();
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|_| "review output error")?
    );
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("Native selected manifest review rejected: {e}");
        std::process::exit(2);
    }
}

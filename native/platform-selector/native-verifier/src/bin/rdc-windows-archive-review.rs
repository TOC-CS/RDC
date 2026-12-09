#![forbid(unsafe_code)]
//! Portable pre-execution verification of one Windows development archive.
use rdc_selected_manifest_review::windows_archive::{
    authenticate_descriptor, MAX_ARCHIVE, MAX_DESCRIPTOR,
};
use rdc_selected_manifest_review::windows_compact_archive;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File, Metadata},
    io::Read,
    path::{Component, Path},
};

fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(reason.into())
    }
}

#[cfg(windows)]
fn ordinary(m: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 == 0 && !m.file_type().is_symlink()
}
#[cfg(not(windows))]
fn ordinary(m: &Metadata) -> bool {
    !m.file_type().is_symlink()
}

#[cfg(unix)]
fn same(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (
        a.dev(),
        a.ino(),
        a.mode(),
        a.len(),
        a.mtime(),
        a.mtime_nsec(),
        a.ctime(),
        a.ctime_nsec(),
    ) == (
        b.dev(),
        b.ino(),
        b.mode(),
        b.len(),
        b.mtime(),
        b.mtime_nsec(),
        b.ctime(),
        b.ctime_nsec(),
    )
}
#[cfg(windows)]
fn same(a: &Metadata, b: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    (
        a.file_attributes(),
        a.file_size(),
        a.creation_time(),
        a.last_write_time(),
    ) == (
        b.file_attributes(),
        b.file_size(),
        b.creation_time(),
        b.last_write_time(),
    )
}
#[cfg(not(any(unix, windows)))]
fn same(a: &Metadata, b: &Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn open_regular(path: &Path, limit: u64) -> Result<(File, Metadata), String> {
    require(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "absolute non-traversing input required",
    )?;
    #[cfg(windows)]
    {
        use std::path::Prefix;
        require(
            matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_))),
            "ordinary drive-letter path required",
        )?;
        require(
            path.components().all(|c| match c {
                Component::Normal(n) => n
                    .to_str()
                    .is_some_and(|s| !s.contains(':') && !s.ends_with(['.', ' '])),
                Component::Prefix(_) | Component::RootDir => true,
                _ => false,
            }),
            "unsupported Windows path component",
        )?;
    }
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(parent).map_err(|_| "input parent unavailable")?;
        require(m.is_dir() && ordinary(&m), "nonordinary input parent")?;
    }
    let before = fs::symlink_metadata(path).map_err(|_| "input unavailable")?;
    require(
        before.is_file() && ordinary(&before) && before.len() > 0 && before.len() <= limit,
        "invalid regular input",
    )?;
    let file = File::open(path).map_err(|_| "input open failed")?;
    let opened = file.metadata().map_err(|_| "input metadata unavailable")?;
    require(
        opened.is_file() && ordinary(&opened) && same(&before, &opened),
        "input changed",
    )?;
    Ok((file, before))
}
fn unchanged(path: &Path, file: &File, before: &Metadata) -> Result<(), String> {
    let a = file.metadata().map_err(|_| "input metadata unavailable")?;
    let b = fs::symlink_metadata(path).map_err(|_| "input path changed")?;
    require(
        ordinary(&a) && ordinary(&b) && same(before, &a) && same(before, &b),
        "input changed during review",
    )
}
fn small(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let (file, before) = open_regular(path, limit as u64)?;
    let mut data = Vec::new();
    (&file)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "input read failed")?;
    require(data.len() == before.len() as usize, "input length differs")?;
    unchanged(path, &file, &before)?;
    Ok(data)
}
fn run() -> Result<(), String> {
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Compact V2 is opt-in. Default V1 invocation remains exactly six pairs.
    let compact = args.first().is_some_and(|x| x == "--compact-v2");
    if compact {
        args.remove(0);
    }
    let flags = [
        "--descriptor",
        "--descriptor-sha256",
        "--signature",
        "--review-public-key",
        "--trusted-review-key-sha256",
        "--archive",
    ];
    require(
        args.len() == flags.len() * 2,
        "exact six named inputs required",
    )?;
    let mut values = BTreeMap::new();
    for pair in args.chunks_exact(2) {
        let k = pair[0].to_str().ok_or("invalid flag")?;
        require(
            flags.contains(&k) && values.insert(k, &pair[1]).is_none(),
            "unknown or duplicate option",
        )?;
    }
    let get = |k: &str| {
        values
            .get(k)
            .copied()
            .ok_or_else(|| "missing input".to_owned())
    };
    let text = |k: &str| {
        get(k)?
            .to_str()
            .ok_or_else(|| "invalid text input".to_owned())
    };
    let raw = small(Path::new(get("--descriptor")?), MAX_DESCRIPTOR)?;
    let sig = small(Path::new(get("--signature")?), 64)?;
    let key = small(Path::new(get("--review-public-key")?), 32)?;
    // Do not open the archive until the exact descriptor is authenticated.
    let path = Path::new(get("--archive")?);
    let result = if compact {
        let selection = windows_compact_archive::authenticate_descriptor(
            &raw,
            text("--descriptor-sha256")?,
            &sig,
            &key,
            text("--trusted-review-key-sha256")?,
        )?;
        let (file, before) = open_regular(path, MAX_ARCHIVE)?;
        let report = selection.verify_archive(&file)?;
        unchanged(path, &file, &before)?;
        report
    } else {
        let selection = authenticate_descriptor(
            &raw,
            text("--descriptor-sha256")?,
            &sig,
            &key,
            text("--trusted-review-key-sha256")?,
        )?;
        let (file, before) = open_regular(path, MAX_ARCHIVE)?;
        let report = selection.verify_archive(&file)?;
        unchanged(path, &file, &before)?;
        report
    };
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|_| "report serialization failed")?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Windows archive development review rejected: {e}");
        std::process::exit(2);
    }
}

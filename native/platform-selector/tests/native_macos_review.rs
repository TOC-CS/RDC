use rdc_platform_selector::native_macos_review::review;
use sha2::{Digest, Sha256};

fn le32(n: u32) -> [u8; 4] {
    n.to_le_bytes()
}
fn le64(n: u64) -> [u8; 8] {
    n.to_le_bytes()
}
fn cmd(kind: u32, body: &[u8]) -> Vec<u8> {
    let size = (8 + body.len() + 7) & !7;
    let mut out = Vec::new();
    out.extend(le32(kind));
    out.extend(le32(size as u32));
    out.extend(body);
    out.resize(size, 0);
    out
}
fn named(kind: u32, name: &str, offset: u32) -> Vec<u8> {
    let mut body = le32(offset).to_vec();
    body.resize(offset as usize - 8, 0);
    body.extend(name.as_bytes());
    body.push(0);
    cmd(kind, &body)
}
fn version(platform: u32, min: u32, sdk: u32) -> Vec<u8> {
    let mut body = Vec::new();
    for n in [platform, min, sdk, 0] {
        body.extend(le32(n));
    }
    cmd(0x32, &body)
}
fn default_commands() -> Vec<Vec<u8>> {
    let mut main = le64(32).to_vec();
    main.extend(le64(0));
    vec![
        version(1, 0x000b0000, 0x001b0200),
        named(0xe, "/usr/lib/dyld", 12),
        named(0xc, "/usr/lib/libSystem.B.dylib", 24),
        cmd(0x80000028, &main),
    ]
}
fn executable(cpu: u32, subtype: u32, commands: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [
        0xfeedfacf,
        cpu,
        subtype,
        2,
        commands.len() as u32,
        commands.iter().map(Vec::len).sum::<usize>() as u32,
        0,
        0,
    ] {
        out.extend(le32(n));
    }
    for c in commands {
        out.extend(c);
    }
    out
}
fn pin(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn inspect(data: &[u8], arch: &str) -> Result<serde_json::Value, String> {
    review(data, &pin(data), arch, [11, 0, 0])
}
fn arm(commands: &[Vec<u8>]) -> Vec<u8> {
    executable(0x0100000c, 0, commands)
}
#[test]
fn exact_arm64_and_intel_thin_metadata_only() {
    for (cpu, subtype, arch) in [(0x0100000c, 0, "arm64"), (0x01000007, 3, "x86_64")] {
        let data = executable(cpu, subtype, &default_commands());
        let out = inspect(&data, arch).unwrap();
        assert_eq!(out["architecture"], arch);
        assert_eq!(out["minimum_macos"], serde_json::json!([11, 0, 0]));
        assert_eq!(out["sdk"], serde_json::json!([27, 2, 0]));
        assert_eq!(
            out["dependencies"],
            serde_json::json!(["/usr/lib/libSystem.B.dylib"])
        );
        assert_eq!(out["signature_verified"], false);
        assert_eq!(out["install_authorized"], false);
        assert_eq!(out["production_release_qualified"], false);
    }
}
#[test]
fn pinned_bytes_and_exact_architecture_required() {
    let data = arm(&default_commands());
    assert!(review(&data, &"0".repeat(64), "arm64", [11, 0, 0]).is_err());
    assert!(inspect(&data, "x86_64").is_err());
    assert!(inspect(&data, "arm64e").is_err());
    assert!(inspect(&executable(0x0100000c, 2, &default_commands()), "arm64").is_err());
    assert!(review(&data, &pin(&data).to_uppercase(), "arm64", [11, 0, 0]).is_err());
}
#[test]
fn malformed_or_non_executable_header_rejected() {
    let original = arm(&default_commands());
    for len in [0, 12, 31, original.len() - 1] {
        assert!(inspect(&original[..len], "arm64").is_err());
    }
    for (offset, replacement) in [
        (0, 0xcafebabe),
        (12, 6),
        (16, u32::MAX),
        (20, u32::MAX),
        (28, 1),
    ] {
        let mut data = original.clone();
        data[offset..offset + 4].copy_from_slice(&le32(replacement));
        assert!(inspect(&data, "arm64").is_err());
    }
}
#[test]
fn invalid_command_size_and_count_rejected() {
    let original = arm(&default_commands());
    for size in [0, 4, 9, u32::MAX] {
        let mut data = original.clone();
        data[36..40].copy_from_slice(&le32(size));
        assert!(inspect(&data, "arm64").is_err());
    }
    let mut data = original.clone();
    data[16..20].copy_from_slice(&le32(3));
    assert!(inspect(&data, "arm64").is_err());
}
#[test]
fn platform_and_deployment_floor_checked() {
    for (platform, min, sdk) in [
        (2, 0x000b0000, 0x001b0200),
        (1, 0x000c0000, 0x001b0200),
        (1, 0, 0x001b0200),
        (1, 0x000b0000, 0x000a0000),
    ] {
        let mut commands = default_commands();
        commands[0] = version(platform, min, sdk);
        assert!(inspect(&arm(&commands), "arm64").is_err());
    }
    let mut commands = default_commands();
    commands.push(commands[0].clone());
    assert!(inspect(&arm(&commands), "arm64").is_err());
    let mut commands = default_commands();
    commands.remove(0);
    assert!(inspect(&arm(&commands), "arm64").is_err());
}
#[test]
fn legacy_macos_minimum_supported_without_mixing_formats() {
    let mut commands = default_commands();
    let mut body = le32(0x000a0f00).to_vec();
    body.extend(le32(0x000b0000));
    commands[0] = cmd(0x24, &body);
    let data = executable(0x01000007, 3, &commands);
    assert_eq!(
        inspect(&data, "x86_64").unwrap()["minimum_macos"],
        serde_json::json!([10, 15, 0])
    );
    commands.push(version(1, 0x000b0000, 0x001b0200));
    assert!(inspect(&executable(0x01000007, 3, &commands), "x86_64").is_err());
}
#[test]
fn rejects_unexpected_runtime_paths_and_load_commands() {
    for name in [
        "@rpath/libbad.dylib",
        "/tmp/libbad.dylib",
        "/usr/lib/../local/x",
        "/usr/lib//x",
        "relative.dylib",
        "/usr/lib/",
    ] {
        let mut commands = default_commands();
        commands[2] = named(0xc, name, 24);
        assert!(inspect(&arm(&commands), "arm64").is_err(), "{name}");
    }
    let mut commands = default_commands();
    commands.push(named(0x8000001c, "/tmp", 12)); // LC_RPATH
    assert!(inspect(&arm(&commands), "arm64").is_err());
    let mut commands = default_commands();
    commands.push(cmd(0xdeadbeef, &[]));
    assert!(inspect(&arm(&commands), "arm64").is_err());
}
#[test]
fn malformed_named_commands_and_signature_ranges_rejected() {
    let mut commands = default_commands();
    commands[2][8..12].copy_from_slice(&le32(4));
    assert!(inspect(&arm(&commands), "arm64").is_err());
    let mut commands = default_commands();
    let mut body = le32(u32::MAX).to_vec();
    body.extend(le32(16));
    commands.push(cmd(0x1d, &body));
    assert!(inspect(&arm(&commands), "arm64").is_err());
}
#[test]
fn signature_presence_is_not_trust() {
    let mut commands = default_commands();
    let mut body = le32(0).to_vec();
    body.extend(le32(16));
    commands.push(cmd(0x1d, &body));
    let offset = 32 + commands.iter().map(Vec::len).sum::<usize>();
    let last = commands.last_mut().unwrap();
    last[8..12].copy_from_slice(&le32(offset as u32));
    let mut data = arm(&commands);
    data.extend([1; 16]);
    let out = inspect(&data, "arm64").unwrap();
    assert_eq!(out["signature_blob_present"], true);
    assert_eq!(out["signature_verified"], false);
    assert_eq!(out["native_execution_verified"], false);
}

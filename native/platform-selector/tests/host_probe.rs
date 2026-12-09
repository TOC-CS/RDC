use rdc_platform_selector::host_probe::{macos_observation, observe_macos};
use rdc_platform_selector::plan;
use serde_json::{json, Value};
use std::path::Path;

const DISK: &str = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 104857600 1000 90000000 1% /Volumes/Local Data\n";
const MEMORY: &str = "17179869184\n";

fn observed(machine: &str, arm: Option<&str>, translated: Option<&str>) -> Value {
    macos_observation("12.7.6\n", machine, arm, translated, MEMORY, DISK).unwrap()
}
#[test]
fn physical_intel_and_apple_silicon() {
    assert_eq!(
        observed("x86_64", None, None),
        json!({
        "os":"macos","arch":"x86_64","version":[12,7,6],"bits":64,
        "abi":"darwin","abi_version":null,"ram_mib":16384,"disk_mib":87890})
    );
    let arm = observed("arm64", Some("1\n"), Some("0"));
    assert_eq!(arm["arch"], "aarch64");
    assert_eq!(arm["bits"], 64);
}
#[test]
fn translated_process_selects_native_arm() {
    let host = observed("x86_64", Some("1"), Some("1"));
    assert_eq!(host["arch"], "aarch64");
    assert_eq!(host["bits"], 64);
}
#[test]
fn surrounding_whitespace_is_accepted_without_guessing() {
    let v = macos_observation(
        " 12.7.6\n",
        " x86_64\n",
        Some(" 1\n"),
        Some("1\n"),
        " 17179869184\n",
        DISK,
    )
    .unwrap();
    assert_eq!(v["arch"], "aarch64");
    assert_eq!(v["ram_mib"], 16384);
}

#[test]
fn incompatible_or_ambiguous_cpu_facts_are_rejected() {
    for (m, a, t) in [
        ("arm64", None, None),
        ("arm64", Some("0"), Some("0")),
        ("arm64", Some("1"), Some("1")),
        ("x86_64", Some("1"), None),
        ("x86_64", Some("1"), Some("0")),
        ("x86_64", None, Some("1")),
        ("x86_64", Some("0"), Some("1")),
        ("i386", None, None),
        ("x86_64", Some("2"), None),
        ("arm64", Some("true"), Some("0")),
        ("x86_64", None, Some("-1")),
        ("arm64", Some("1"), Some("no")),
        ("x86_64", Some(""), None),
        ("arm64", Some("1"), Some("0 0")),
    ] {
        assert!(
            macos_observation("12.7.6", m, a, t, MEMORY, DISK).is_err(),
            "{m} {a:?} {t:?}"
        );
    }
}
#[test]
fn version_components_are_strict() {
    for version in [
        "",
        "12..6",
        "12.7.",
        "12.-1",
        "12. 7",
        "12.7.6.1.2",
        "+12",
        "4294967296",
        "12\n7",
        "version 12",
    ] {
        assert!(
            macos_observation(version, "x86_64", None, None, MEMORY, DISK).is_err(),
            "{version:?}"
        );
    }
    for version in ["10.12", "12", "26.6.2", "12.7.6.1", " 12.7.6\n"] {
        assert!(macos_observation(version, "x86_64", None, None, MEMORY, DISK).is_ok());
    }
}
#[test]
fn memory_uses_integer_floor_and_no_overflow() {
    for memory in ["", "0", "-1", "+1", "1 0", "18446744073709551616", "1.5"] {
        assert!(macos_observation("12", "x86_64", None, None, memory, DISK).is_err());
    }
    let host = macos_observation("12", "x86_64", None, None, "1048577", DISK).unwrap();
    assert_eq!(host["ram_mib"], 1);
}
#[test]
fn disk_must_be_one_local_volume() {
    for report in [
        "bad header\n/dev/disk3s5 1000 1 999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 1 999 1% relative",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n//server/share 1000 1 999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk 1000 1 999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disks0 1000 1 999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3foo 1000 1 999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 1 -999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 x 999 1% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 1 999 x% /",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 1 999 1% /\n/dev/disk2 1000 1 999 1% /extra",
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 1 999 1%",
    ] {
        assert!(macos_observation("12","x86_64",None,None,MEMORY,report).is_err(),"{report}");
    }
    let zero="Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000 1000 0 100% /";
    assert_eq!(
        macos_observation("12", "x86_64", None, None, MEMORY, zero).unwrap()["disk_mib"],
        0
    );
}
#[test]
fn planner_accepts_observation_without_install_authority() {
    let manifest: Value = serde_json::from_str(include_str!("../planned-targets.json")).unwrap();
    let intel = plan(&observed("x86_64", None, None), &manifest).unwrap();
    assert_eq!(intel["target"]["id"], "macos-x86-64-compat");
    assert_eq!(intel["install_authorized"], false);
    let arm = plan(&observed("x86_64", Some("1"), Some("1")), &manifest).unwrap();
    assert_eq!(arm["target"]["arch"], "aarch64");
    assert_eq!(arm["install_authorized"], false);
}
#[test]
fn invalid_destination_fails() {
    assert!(observe_macos(Path::new("/nonexistent-rdc-probe-fixture")).is_err());
}
#[cfg(not(target_os = "macos"))]
#[test]
fn unsupported_platform_does_not_guess() {
    assert!(observe_macos(Path::new(".")).is_err());
}

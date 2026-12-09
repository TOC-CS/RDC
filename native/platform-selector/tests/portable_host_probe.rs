use rdc_platform_selector::{
    plan,
    portable_host_probe::{linux_observation, windows_observation},
};
use serde_json::{json, Value};
fn matrix() -> Value {
    serde_json::from_str(include_str!("../planned-targets.json")).unwrap()
}
#[test]
fn actual_linux_host_shape_matches_existing_planner() {
    let h = linux_observation(
        "x86_64",
        "7.0.0-38-generic",
        "glibc 2.43",
        "16777216",
        "104857600",
        64,
    )
    .unwrap();
    assert_eq!(
        h,
        json!({"os":"linux","arch":"x86_64","version":[7,0,0],"bits":64,"abi":"glibc","abi_version":[2,43],"ram_mib":16384,"disk_mib":102400})
    );
    let p = plan(&h, &matrix()).unwrap();
    assert_eq!(p["target"]["id"], "linux-x86-64-glibc-standard");
    assert_eq!(p["install_authorized"], false);
}
#[test]
fn linux_abi_and_architecture_remain_distinct() {
    for (machine, arch, bits) in [
        ("aarch64", "aarch64", 64),
        ("i686", "x86", 32),
        ("armv7l", "armv7", 32),
        ("riscv64", "riscv64", 64),
        ("ppc64le", "powerpc64", 64),
    ] {
        let h = linux_observation(machine, "6.6.0", "glibc 2.31", "4096", "8192", bits).unwrap();
        assert_eq!(h["arch"], arch);
        assert_eq!(h["bits"], bits);
    }
    let h = linux_observation("aarch64", "6.6.0", "musl 1.2", "1048576", "1048576", 64).unwrap();
    assert_eq!(h["abi"], "musl");
    assert_eq!(
        plan(&h, &matrix()).unwrap()["target"]["id"],
        "linux-aarch64-musl-lite"
    );
}
#[test]
fn linux_kernel_suffix_and_numeric_bounds() {
    for version in [
        "",
        "6",
        "6.6",
        "6..0",
        "6.6.-1",
        "6.6.4294967296",
        "6.6.0-",
        "6.6.0-;bad",
        "6.6.0-foo bar",
        "6.6.0-foo\n",
        "6.6.0///",
    ] {
        assert!(
            linux_observation("x86_64", version, "glibc 2.43", "1024", "1024", 64).is_err(),
            "{version:?}"
        );
    }
    for value in ["0", "+1", "-1", "1.2", "18446744073709551616", "1 2"] {
        assert!(
            linux_observation("x86_64", "7.0.0", "glibc 2.43", value, "1024", 64).is_err(),
            "{value}"
        );
    }
    assert_eq!(
        linux_observation("x86_64", "7.0.0", "glibc 2.43", "1025", "0", 64).unwrap()["disk_mib"],
        0
    );
}
#[test]
fn unknown_libc_or_mixed_width_cannot_select_package() {
    for libc in [
        "unknown",
        "glibc 2",
        "glibc 2.3.4",
        "glibc  2.43",
        "musl +1.2",
        "glibc 2.4294967296",
    ] {
        assert!(
            linux_observation("x86_64", "7.0.0", libc, "1024", "1024", 64).is_err(),
            "{libc}"
        );
    }
    assert!(linux_observation("x86_64", "7.0.0", "glibc 2.43", "1024", "1024", 32).is_err());
    assert!(linux_observation("unknown", "7.0.0", "glibc 2.43", "1024", "1024", 64).is_err());
}
#[test]
fn windows_native_observation_maps_existing_targets() {
    for (machine, id, bits) in [
        ("AMD64", "windows-x86-64-standard", 64),
        ("ARM64", "windows-aarch64-standard", 64),
        ("x86", "windows-x86-10-lite", 32),
    ] {
        let h = windows_observation(
            machine,
            bits,
            "10",
            "0",
            "26100",
            "17179869184",
            "107374182400",
        )
        .unwrap();
        assert_eq!(h["abi"], "win32");
        assert!(h["abi_version"].is_null());
        assert_eq!(h["ram_mib"], 16384);
        let p = plan(&h, &matrix()).unwrap();
        assert_eq!(p["target"]["id"], id);
        assert_eq!(p["install_authorized"], false);
    }
}
#[test]
fn windows_version_memory_and_native_width_checks() {
    assert!(windows_observation("AMD64", 32, "10", "0", "26100", "1048576", "1048576").is_err());
    assert!(windows_observation("ARM64", 32, "10", "0", "26100", "1048576", "1048576").is_err());
    assert!(windows_observation("x86", 64, "10", "0", "26100", "1048576", "1048576").is_err());
    for build in ["0", "-1", "4294967296", "10.0", "foo"] {
        assert!(windows_observation("AMD64", 64, "10", "0", build, "1048576", "1048576").is_err());
    }
    assert!(windows_observation("AMD64", 64, "10", "0", "26100", "0", "1048576").is_err());
    assert!(windows_observation("ia64", 64, "10", "0", "26100", "1048576", "1048576").is_err());
    let h = windows_observation("x86", 32, "6", "1", "7601", "1073741824", "1073741824").unwrap();
    assert_eq!(
        plan(&h, &matrix()).unwrap()["target"]["id"],
        "windows-x86-legacy-lite"
    );
}

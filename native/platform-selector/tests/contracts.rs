use rdc_platform_selector::plan;
use serde_json::{json, Value};

fn matrix() -> Value {
    serde_json::from_str(include_str!("../planned-targets.json")).unwrap()
}
fn host(os: &str, arch: &str, abi: &str, version: Value, av: Value, ram: u64, disk: u64) -> Value {
    let bits = if matches!(arch, "x86" | "armv7") {
        32
    } else {
        64
    };
    json!({"os":os,"arch":arch,"version":version,"bits":bits,"abi":abi,
        "abi_version":av,"ram_mib":ram,"disk_mib":disk})
}
fn selected(h: Value, m: Value) -> Value {
    let v = plan(&h, &m).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["mode"], "planning_only");
    assert_eq!(v["install_authorized"], false);
    assert_eq!(v.as_object().unwrap().len(), 5);
    if v["target"].is_null() {
        assert_eq!(v["reason"], "no_compatible_target");
    } else {
        assert_eq!(v["reason"], "planned_target");
        assert_eq!(v["target"]["status"], "planned");
    }
    v["target"].clone()
}
#[test]
fn older_intel_mac_selects_lite() {
    let h = host(
        "macos",
        "x86_64",
        "darwin",
        json!([10, 13, 6]),
        Value::Null,
        1024,
        512,
    );
    assert_eq!(selected(h, matrix())["id"], "macos-intel-legacy-lite");
}
#[test]
fn modern_intel_and_apple_silicon_remain_distinct() {
    for arch in ["x86_64", "aarch64"] {
        let h = host(
            "macos",
            arch,
            "darwin",
            json!([15, 0]),
            Value::Null,
            8192,
            4096,
        );
        assert_eq!(selected(h, matrix())["arch"], arch);
    }
}
#[test]
fn windows_7_x86_legacy_and_windows_11_x64() {
    let old = host(
        "windows",
        "x86",
        "win32",
        json!([6, 1, 7601]),
        Value::Null,
        1024,
        512,
    );
    assert_eq!(selected(old, matrix())["id"], "windows-x86-legacy-lite");
    let modern = host(
        "windows",
        "x86_64",
        "win32",
        json!([10, 0, 26100]),
        Value::Null,
        8192,
        4096,
    );
    assert_eq!(selected(modern, matrix())["id"], "windows-x86-64-standard");
}
#[test]
fn windows_10_old_builds_and_32bit() {
    for (arch, v) in [
        ("x86", json!([10, 0, 10240])),
        ("x86_64", json!([10, 0, 17763])),
        ("aarch64", json!([10, 0, 16299])),
    ] {
        let h = host("windows", arch, "win32", v, Value::Null, 1024, 512);
        assert_eq!(selected(h, matrix())["edition"], "lite");
    }
}
#[test]
fn windows_arm64_no_x64_substitution() {
    let h = host(
        "windows",
        "aarch64",
        "win32",
        json!([10, 0, 26100]),
        Value::Null,
        8192,
        4096,
    );
    assert_eq!(selected(h, matrix())["id"], "windows-aarch64-standard");
}
#[test]
fn linux_libc_family_and_minimum() {
    let musl = host(
        "linux",
        "x86_64",
        "musl",
        json!([6, 6]),
        json!([1, 2, 5]),
        8192,
        4096,
    );
    assert_eq!(selected(musl, matrix())["id"], "linux-x86-64-musl-lite");
    let older = host(
        "linux",
        "x86_64",
        "glibc",
        json!([6, 6]),
        json!([2, 28]),
        8192,
        4096,
    );
    assert_eq!(selected(older, matrix())["id"], "linux-x86-64-glibc-compat");
    let unknown = host(
        "linux",
        "x86_64",
        "glibc",
        json!([6, 6]),
        Value::Null,
        8192,
        4096,
    );
    assert!(selected(unknown, matrix()).is_null());
}
#[test]
fn resource_limits_and_version_ranges() {
    let little = host(
        "macos",
        "x86_64",
        "darwin",
        json!([15, 0]),
        Value::Null,
        2048,
        512,
    );
    assert_eq!(selected(little, matrix())["edition"], "compatibility");
    let tiny = host(
        "macos",
        "x86_64",
        "darwin",
        json!([10, 15]),
        Value::Null,
        512,
        128,
    );
    assert!(selected(tiny, matrix()).is_null());
    let ancient = host(
        "macos",
        "x86_64",
        "darwin",
        json!([10, 11, 9]),
        Value::Null,
        8192,
        4096,
    );
    assert!(selected(ancient, matrix()).is_null());
}
#[test]
fn mobile_and_chromeos_are_companion_only() {
    for (os, abi, v) in [
        ("ios", "ios", json!([17, 0])),
        ("ipados", "ios", json!([16, 0])),
        ("android", "android", json!([13, 0])),
        ("chromeos", "none", json!([120, 0])),
    ] {
        let h = host(os, "aarch64", abi, v, Value::Null, 4096, 2048);
        assert_eq!(selected(h, matrix())["edition"], "companion");
    }
}
#[test]
fn additional_cpu_candidates() {
    for arch in ["x86", "armv7", "riscv64", "powerpc64"] {
        let h = host(
            "linux",
            arch,
            "glibc",
            json!([6, 6]),
            json!([2, 34]),
            1024,
            512,
        );
        assert_eq!(selected(h, matrix())["arch"], arch);
    }
}
#[test]
fn deterministic_tie_and_preserved_entry() {
    let h = host(
        "macos",
        "x86_64",
        "darwin",
        json!([15]),
        Value::Null,
        8192,
        4096,
    );
    let mut m = matrix();
    let mut entry = m["targets"][0].clone();
    entry["id"] = json!("aaa-possible");
    m["targets"].as_array_mut().unwrap().push(entry.clone());
    assert_eq!(selected(h.clone(), m.clone()), entry);
    m["targets"].as_array_mut().unwrap().reverse();
    assert_eq!(selected(h, m), entry);
}
#[test]
fn malformed_hosts_fail_closed() {
    let good = host(
        "macos",
        "x86_64",
        "darwin",
        json!([15, 0]),
        Value::Null,
        4096,
        2048,
    );
    for (key, value) in [
        ("arch", json!("mips")),
        ("os", json!("unknown")),
        ("abi", json!("musl")),
        ("bits", json!(32)),
        ("version", json!([])),
        ("version", json!([1, 2, 3, 4, 5])),
        ("version", json!([4294967296u64])),
        ("version", json!(["15"])),
        ("ram_mib", json!(-1)),
        ("disk_mib", json!(1.5)),
        ("abi_version", json!([])),
    ] {
        let mut h = good.clone();
        h[key] = value;
        assert!(plan(&h, &matrix()).is_err(), "{key}");
    }
    let mut extra = good.clone();
    extra["release_qualified"] = json!(true);
    assert!(plan(&extra, &matrix()).is_err());
    let mut absent = good;
    absent.as_object_mut().unwrap().remove("bits");
    assert!(plan(&absent, &matrix()).is_err());
}
#[test]
fn every_manifest_row_is_validated_before_selection() {
    let h = host(
        "macos",
        "x86_64",
        "darwin",
        json!([15]),
        Value::Null,
        8192,
        4096,
    );
    for (key, value) in [
        ("status", json!("released")),
        ("id", json!("../artifact")),
        ("edition", json!("full")),
        ("os", json!("invalid")),
        ("min_version", json!([])),
        ("max_version", json!([1])),
        ("min_ram_mib", json!(-1)),
        ("arch", json!("mips")),
        ("abi", json!("win32")),
        ("min_abi_version", json!([1, "2"])),
    ] {
        let mut m = matrix();
        let n = m["targets"].as_array().unwrap().len() - 1;
        m["targets"][n][key] = value;
        assert!(plan(&h, &m).is_err(), "{key}");
    }
    let mut m = matrix();
    let duplicate = m["targets"][0].clone();
    m["targets"].as_array_mut().unwrap().push(duplicate);
    assert!(plan(&h, &m).is_err());
    let mut m = matrix();
    m["targets"][0]["url"] = json!("https://invalid.example");
    assert!(plan(&h, &m).is_err());
    let mut m = matrix();
    m["schema"] = json!(2);
    assert!(plan(&h, &m).is_err());
}
#[test]
fn bounds_and_unknown_abi_versions() {
    let h = host(
        "macos",
        "x86_64",
        "darwin",
        json!([15]),
        Value::Null,
        8192,
        4096,
    );
    let mut m = matrix();
    m["targets"] = Value::Array(
        (0..129)
            .map(|i| {
                let mut t = m["targets"][0].clone();
                t["id"] = json!(format!("target-{i}"));
                t
            })
            .collect(),
    );
    assert!(plan(&h, &m).is_err());
    let mut m = matrix();
    m["targets"][0]["min_abi_version"] = json!([1]);
    assert!(plan(&h, &m).is_err());
}
#[test]
fn empty_matrix_and_zero_padded_version_order() {
    let h = host(
        "macos",
        "x86_64",
        "darwin",
        json!([14]),
        Value::Null,
        8192,
        4096,
    );
    assert_eq!(selected(h.clone(), matrix())["id"], "macos-x86-64-standard");
    assert!(selected(h, json!({"schema":1,"targets":[]})).is_null());
}
#[test]
fn every_planned_target_has_a_self_matching_fixture() {
    let m = matrix();
    for t in m["targets"].as_array().unwrap() {
        let h = host(
            t["os"].as_str().unwrap(),
            t["arch"].as_str().unwrap(),
            t["abi"].as_str().unwrap(),
            t["min_version"].clone(),
            t["min_abi_version"].clone(),
            t["min_ram_mib"].as_u64().unwrap(),
            t["min_disk_mib"].as_u64().unwrap(),
        );
        assert_eq!(selected(h, json!({"schema":1,"targets":[t]})), *t);
    }
}

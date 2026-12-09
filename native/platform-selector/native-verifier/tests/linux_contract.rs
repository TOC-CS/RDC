use rdc_selected_manifest_review::{
    linux_host::{from_observations, LinuxHost},
    review_linux_manifest, sha256_hex, DOMAIN,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};

const OS_RELEASE: &str = "NAME=\"Ubuntu\"\nID=ubuntu\nVERSION_ID=\"26.04\"\n";
fn host() -> LinuxHost {
    LinuxHost {
        os: "linux".into(),
        arch: "x86_64".into(),
        version: [7, 0, 0],
        python: [3, 14, 4],
        kernel_release: "7.0.0-38-generic".into(),
        libc: "glibc".into(),
        libc_version: [2, 43],
        distribution_id: "ubuntu".into(),
        distribution_version: "26.04".into(),
    }
}
fn manifest() -> Value {
    json!({"schema":1,"scope":"offline_runtime_development_candidate","host":host(),
        "files":[{"name":"rdc_agent_workspace-1.0-py3-none-any.whl","bytes":20,"sha256":"a".repeat(64)},
                 {"name":"runtime.lock","bytes":10,"sha256":"b".repeat(64)},
                 {"name":"dep-1.0-py3-none-any.whl","bytes":30,"sha256":"c".repeat(64)}],
        "releases":[{"id":"baseline","revision":"d".repeat(40),"wheel":"rdc_agent_workspace-1.0-py3-none-any.whl",
          "lock":"runtime.lock","files":["runtime.lock","rdc_agent_workspace-1.0-py3-none-any.whl","dep-1.0-py3-none-any.whl"]}],
        "publisher_identity_verified":false,"production_release_qualified":false})
}
fn signed(raw: &[u8], expected: &LinuxHost) -> Result<Value, String> {
    let key = Ed25519KeyPair::from_seed_unchecked(&[43u8; 32]).unwrap();
    let msg = [DOMAIN, raw].concat();
    review_linux_manifest(
        raw,
        &sha256_hex(raw),
        "baseline",
        expected,
        key.sign(&msg).as_ref(),
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )
}
#[test]
fn exact_observed_linux_contract() {
    assert_eq!(
        from_observations(
            "x86_64",
            "7.0.0-38-generic",
            "glibc 2.43\n",
            OS_RELEASE,
            [3, 14, 4]
        )
        .unwrap(),
        host()
    );
}
#[test]
fn exact_linux_signed_manifest() {
    let r = signed(&serde_json::to_vec(&manifest()).unwrap(), &host()).unwrap();
    assert_eq!(
        r["scope"],
        "signed_selected_manifest_native_development_review"
    );
    assert_eq!(r["host"], json!(host()));
    assert_eq!(r["release"], "baseline");
    assert_eq!(r["selected_payload_files"], 3);
    assert_eq!(r["selected_payload_bytes"], 60);
    assert_eq!(r["signature_verified_under_pinned_key"], true);
    for k in [
        "python_requirement_observed",
        "publisher_identity_verified",
        "production_release_qualified",
        "install_authorized",
    ] {
        assert_eq!(r[k], false);
    }
}
#[test]
fn signed_host_mismatch_and_unknown_fields_rejected() {
    let raw = serde_json::to_vec(&manifest()).unwrap();
    let mut expected = host();
    expected.distribution_version = "24.04".into();
    assert!(signed(&raw, &expected).is_err());
    let mut expected = host();
    expected.libc_version = [2, 39];
    assert!(signed(&raw, &expected).is_err());
    let mut expected = host();
    expected.python = [3, 14, 10];
    assert!(signed(&raw, &expected).is_err());
    let mut v = manifest();
    v["host"]["libc"] = json!("musl");
    assert!(signed(&serde_json::to_vec(&v).unwrap(), &host()).is_err());
    let mut v = manifest();
    v["host"]["extra"] = json!(true);
    assert!(signed(&serde_json::to_vec(&v).unwrap(), &host()).is_err());
    let text = String::from_utf8(raw).unwrap();
    let bad = text.replacen(
        "\"libc\":\"glibc\"",
        "\"libc\":\"glibc\",\"libc\":\"glibc\"",
        1,
    );
    assert_ne!(bad, text);
    assert!(signed(bad.as_bytes(), &host()).is_err());
}
#[test]
fn unsupported_linux_observations_rejected() {
    for kernel in [
        "7.0",
        "7.0.0/evil",
        "7.0.0-foo bar",
        "4294967296.0.0",
        "7.0.0\nother",
    ] {
        assert!(
            from_observations("x86_64", kernel, "glibc 2.43\n", OS_RELEASE, [3, 14, 4]).is_err(),
            "{kernel}"
        );
    }
    for (arch, libc) in [
        ("i386", "glibc 2.43"),
        ("x86_64", "musl 1.2"),
        ("x86_64", "glibc 2.43.1"),
        ("x86_64", "glibc 2.43\nextra"),
    ] {
        assert!(from_observations(arch, "7.0.0-38-generic", libc, OS_RELEASE, [3, 14, 4]).is_err());
    }
    for release in [
        "ID=ubuntu\n",
        "VERSION_ID=26.04\n",
        "ID=ubuntu\nID=ubuntu\nVERSION_ID=26.04\n",
        "ID=ubuntu\nVERSION_ID=26.04\nVERSION_ID=26.04\n",
        "ID=ubuntu\n ID=other\nVERSION_ID=26.04\n",
        "ID=ubuntu\nVERSION_ID =24.04\nVERSION_ID=26.04\n",
        "ID=$(id)\nVERSION_ID=26.04\n",
        "ID='ubuntu\"\nVERSION_ID=26.04\n",
        "ID=ubuntu\nVERSION_ID=\"26.04\" extra\n",
        "ID=ubuntu\0\nVERSION_ID=26.04\n",
    ] {
        assert!(
            from_observations(
                "x86_64",
                "7.0.0-38-generic",
                "glibc 2.43",
                release,
                [3, 14, 4]
            )
            .is_err(),
            "{release:?}"
        );
    }
}
#[test]
fn linux_host_kernel_version_must_match() {
    let mut h = host();
    h.version = [7, 0, 1];
    assert!(h.validate().is_err());
    let mut h = host();
    h.kernel_release = "7.0.0-foo/bar".into();
    assert!(h.validate().is_err());
    assert!(host().validate().is_ok());
}
#[test]
#[ignore = "explicit retained artifact fixture supplied by installer qualification"]
fn retained_linux_manifest() {
    let raw = std::fs::read(
        std::env::var_os("RDC_RETAINED_LINUX_MANIFEST").expect("exact reviewed fixture path"),
    )
    .unwrap();
    assert_eq!(
        sha256_hex(&raw),
        "00026d6f4971df2a0d8a872b7c568cded1d008ab6f5ec2bb8f3bc0e691187e96"
    );
    let r = signed(&raw, &host()).unwrap();
    assert_eq!(r["selected_payload_files"], 32);
    assert_eq!(r["selected_payload_bytes"], 13027441);
    assert_eq!(r["install_authorized"], false);
}

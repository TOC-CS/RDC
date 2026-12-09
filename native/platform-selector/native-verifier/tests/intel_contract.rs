use rdc_selected_manifest_review::{review_manifest, sha256_hex, MacHost, DOMAIN};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

#[test]
#[ignore = "explicit retained artifact fixture supplied by installer qualification"]
fn retained_intel_manifest() {
    let raw = std::fs::read(
        std::env::var_os("RDC_RETAINED_INTEL_MANIFEST").expect("exact reviewed fixture path"),
    )
    .unwrap();
    let manifest_pin = "ab1f3b8dbacaef4a8d1aeff83ee118fb6d011be561795e406fc8800f7af0dd11";
    assert_eq!(sha256_hex(&raw), manifest_pin);
    let host = MacHost {
        os: "macos".into(),
        arch: "x86_64".into(),
        version: [12, 7, 6],
        python: [3, 14, 10],
    };
    // Synthetic test signing key. This fixture grants no publisher authority.
    let key = Ed25519KeyPair::from_seed_unchecked(&[44u8; 32]).unwrap();
    let signature = key.sign(&[DOMAIN, raw.as_slice()].concat());
    let public = key.public_key().as_ref();
    let key_pin = sha256_hex(public);
    let report = review_manifest(
        &raw,
        manifest_pin,
        "native",
        &host,
        signature.as_ref(),
        public,
        &key_pin,
    )
    .unwrap();
    assert_eq!(report["host"], json!(host));
    assert_eq!(report["selected_payload_files"], 30);
    assert_eq!(report["selected_payload_bytes"], 14_467_003);
    assert_eq!(report["signature_verified_under_pinned_key"], true);
    for field in [
        "python_requirement_observed",
        "publisher_identity_verified",
        "production_release_qualified",
        "install_authorized",
    ] {
        assert_eq!(report[field], false);
    }
    assert!(report.get("native_os_cpu_verified").is_none());
    for wrong in [
        MacHost {
            arch: "arm64".into(),
            ..host.clone()
        },
        MacHost {
            version: [12, 7, 5],
            ..host.clone()
        },
        MacHost {
            python: [3, 14, 7],
            ..host.clone()
        },
    ] {
        assert!(review_manifest(
            &raw,
            manifest_pin,
            "native",
            &wrong,
            signature.as_ref(),
            public,
            &key_pin
        )
        .is_err());
    }
    assert!(review_manifest(
        &raw,
        manifest_pin,
        "baseline",
        &host,
        signature.as_ref(),
        public,
        &key_pin
    )
    .is_err());
}

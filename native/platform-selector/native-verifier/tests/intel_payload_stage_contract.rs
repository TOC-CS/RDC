use rdc_selected_manifest_review::{authenticate_manifest, sha256_hex, MacHost};
use serde_json::json;
use std::{fs, path::PathBuf};

#[test]
#[ignore = "explicit retained signed Intel bundle and reviewed public QA inputs required"]
fn retained_signed_intel_payload() {
    let bundle = PathBuf::from(std::env::var_os("RDC_RETAINED_INTEL_BUNDLE").unwrap());
    let packet = PathBuf::from(std::env::var_os("RDC_RETAINED_INTEL_SIGNATURE_PACKET").unwrap());
    let raw = fs::read(bundle.join("manifest.json")).unwrap();
    let sig = fs::read(packet.join("manifest.sig")).unwrap();
    let key = fs::read(packet.join("review-public.bin")).unwrap();
    let manifest_pin = "ab1f3b8dbacaef4a8d1aeff83ee118fb6d011be561795e406fc8800f7af0dd11";
    let key_pin = "2043b68b4f5ef3c69715b2fa832c0db6701d3f5c11a83398703a824cfe605c4b";
    assert_eq!(sha256_hex(&raw), manifest_pin);
    assert_eq!(sha256_hex(&key), key_pin);
    assert_eq!(
        sha256_hex(&sig),
        "777af5369fb9edb4dc55d9b93890862756ac90ffd7585b8d892ec7be6dda4eca"
    );
    let host = MacHost {
        os: "macos".into(),
        arch: "x86_64".into(),
        version: [12, 7, 6],
        python: [3, 14, 10],
    };
    let selection =
        authenticate_manifest(&raw, manifest_pin, "native", &host, &sig, &key, key_pin).unwrap();
    let report = selection
        .verify_payload_directory(&bundle.join("files"))
        .unwrap();
    assert_eq!(report["host"], json!(host));
    assert_eq!(report["payload_inventory_verified"], true);
    assert_eq!(report["verified_payload_files"], 30);
    assert_eq!(report["verified_payload_bytes"], 14_467_003);
    assert_eq!(report["signature_verified_under_pinned_key"], true);
    for name in [
        "install_authorized",
        "production_release_qualified",
        "publisher_identity_verified",
        "python_requirement_observed",
    ] {
        assert_eq!(report[name], false);
    }
    assert!(report.get("native_os_cpu_verified").is_none());
    assert!(selection.verify_payload_directory(&bundle).is_err());
    let mut changed = sig;
    changed[0] ^= 1;
    assert!(
        authenticate_manifest(&raw, manifest_pin, "native", &host, &changed, &key, key_pin,)
            .is_err()
    );
}

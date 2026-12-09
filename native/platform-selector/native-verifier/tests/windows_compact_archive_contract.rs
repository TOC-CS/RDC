use rdc_selected_manifest_review::{
    sha256_hex,
    windows_compact_archive::{authenticate_descriptor, DOMAIN},
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use std::io::{Cursor, Read};

const ARCHIVE: &[u8] = b"synthetic archive content";
fn descriptor() -> Value {
    json!({
        "schema":2,"scope":"windows_x64_compact_archive_development_review",
        "os":"windows","arch":"x86_64","python":[3,14,10],
        "runtime_source_revision":"e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3",
        "archive_sha256":sha256_hex(ARCHIVE),"archive_bytes":ARCHIVE.len(),
        "manifest_sha256":"a".repeat(64),
        "source_archive_sha256":"5478f9372e6e93a579a31c20274dbb82f0ed6295cf9b0504f88dd075159a8890",
        "source_manifest_sha256":"2e8e8a451331f061cd6c072147509a9dde62bcca2f1bf6aa3f56a14d267e9dc8",
        "source_runtime_sha256":"cc28026a650970cc1570bb127312f1f9634eb67abfe157ae6ca1acbbc627d091",
        "source_runtime_members":2208,"omitted_html_documentation_members":629,
        "archive_members":36,"locked_distributions":32,"runtime_members":1579,
        "native_execution_verified":false,"publisher_identity_verified":false,
        "production_release_qualified":false,"install_authorized":false
    })
}
fn signed(raw: &[u8], content: &[u8]) -> Result<Value, String> {
    let key = Ed25519KeyPair::from_seed_unchecked(&[45u8; 32]).unwrap();
    let sig = key.sign(&[DOMAIN, raw].concat());
    authenticate_descriptor(
        raw,
        &sha256_hex(raw),
        sig.as_ref(),
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )?
    .verify_archive(Cursor::new(content))
}
fn check(v: Value) -> Result<Value, String> {
    signed(&serde_json::to_vec(&v).unwrap(), ARCHIVE)
}
#[test]
fn exact_signed_archive() {
    let r = check(descriptor()).unwrap();
    assert_eq!(
        r["scope"],
        "windows_x64_signed_compact_archive_development_review"
    );
    assert_eq!(r["archive_sha256"], sha256_hex(ARCHIVE));
    assert_eq!(r["archive_bytes"], ARCHIVE.len());
    assert_eq!(r["signature_verified_under_pinned_key"], true);
    assert_eq!(r["archive_digest_verified"], true);
    assert_eq!(r["target_arch"], "x86_64");
    assert_eq!(r["declared_source_runtime_members"], 2208);
    assert_eq!(r["declared_runtime_members"], 1579);
    assert_eq!(r["declared_omitted_html_documentation_members"], 629);
    assert_eq!(r["intended_python"], json!([3, 14, 10]));
    for field in [
        "native_windows_host_observed",
        "native_execution_verified",
        "python_requirement_observed",
        "inner_archive_inventory_verified",
        "publisher_identity_verified",
        "production_release_qualified",
        "install_authorized",
    ] {
        assert_eq!(r[field], false);
    }
}
#[test]
fn rejects_wrong_bytes_or_trailing_or_truncated_archive() {
    let raw = serde_json::to_vec(&descriptor()).unwrap();
    for data in [
        b"modified archive bytes".as_slice(),
        &ARCHIVE[..ARCHIVE.len() - 1],
        &[ARCHIVE, b"x"].concat(),
    ] {
        assert!(signed(&raw, data).is_err());
    }
}
#[test]
fn signed_but_invalid_target_or_source_or_authority_refused() {
    for (field, value) in [
        ("os", json!("linux")),
        ("arch", json!("aarch64")),
        ("python", json!([3, 14, 7])),
        ("source_archive_sha256", json!("0".repeat(64))),
        ("source_manifest_sha256", json!("0".repeat(64))),
        ("runtime_source_revision", json!("b".repeat(40))),
        ("archive_members", json!(42)),
        ("locked_distributions", json!(31)),
        ("runtime_members", json!(1578)),
        ("source_runtime_members", json!(2207)),
        ("omitted_html_documentation_members", json!(628)),
        ("source_runtime_sha256", json!("0".repeat(64))),
        ("schema", json!(1)),
        (
            "scope",
            json!("windows_x64_selected_archive_development_review"),
        ),
        ("archive_bytes", json!(0)),
        ("archive_bytes", json!(64 * 1024 * 1024 + 1)),
        ("manifest_sha256", json!("A".repeat(64))),
        ("native_execution_verified", json!(true)),
        ("publisher_identity_verified", json!(true)),
        ("production_release_qualified", json!(true)),
        ("install_authorized", json!(true)),
    ] {
        let mut v = descriptor();
        v[field] = value;
        assert!(check(v).is_err(), "{field}");
    }
}
#[test]
fn rejects_duplicates_unknowns_and_wrong_types() {
    let raw = serde_json::to_string(&descriptor()).unwrap();
    for bad in [
        raw.replacen("\"schema\":2", "\"schema\":2,\"schema\":2", 1),
        raw.replacen("\"schema\":2", "\"schema\":true", 1),
        raw.replacen("\"schema\":2", "\"schema\":2,\"catalog\":[]", 1),
        raw.replacen("\"archive_members\":36", "\"archive_members\":36.0", 1),
    ] {
        assert_ne!(raw, bad);
        assert!(signed(bad.as_bytes(), ARCHIVE).is_err());
    }
    assert!(check(json!([])).is_err());
}
#[test]
fn independent_pins_and_signature_domain_required() {
    let raw = serde_json::to_vec(&descriptor()).unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[45u8; 32]).unwrap();
    let other = Ed25519KeyPair::from_seed_unchecked(&[46u8; 32]).unwrap();
    let sig = key.sign(&[DOMAIN, &raw].concat());
    let wrong = key.sign(&[rdc_selected_manifest_review::DOMAIN, &raw].concat());
    let pk = key.public_key().as_ref();
    let pin = sha256_hex(&raw);
    let kp = sha256_hex(pk);
    for (p, s, k, h) in [
        (
            "0000000000000000000000000000000000000000000000000000000000000000",
            sig.as_ref(),
            pk,
            kp.as_str(),
        ),
        (pin.as_str(), wrong.as_ref(), pk, kp.as_str()),
        (
            pin.as_str(),
            sig.as_ref(),
            other.public_key().as_ref(),
            kp.as_str(),
        ),
        (pin.as_str(), &sig.as_ref()[..63], pk, kp.as_str()),
        (
            pin.as_str(),
            sig.as_ref(),
            pk,
            "0000000000000000000000000000000000000000000000000000000000000000",
        ),
    ] {
        assert!(authenticate_descriptor(&raw, p, s, k, h).is_err());
    }
}
#[test]
fn reads_are_bounded_and_reader_failure_rejected() {
    struct Limited(Cursor<Vec<u8>>);
    impl Read for Limited {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            assert!(b.len() <= 65536);
            self.0.read(b)
        }
    }
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read failed"))
        }
    }
    let bytes = vec![b'x'; 200000];
    let mut v = descriptor();
    v["archive_bytes"] = json!(bytes.len());
    v["archive_sha256"] = json!(sha256_hex(&bytes));
    let raw = serde_json::to_vec(&v).unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[45u8; 32]).unwrap();
    let sig = key.sign(&[DOMAIN, &raw].concat());
    let a = authenticate_descriptor(
        &raw,
        &sha256_hex(&raw),
        sig.as_ref(),
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )
    .unwrap();
    assert!(a.verify_archive(Limited(Cursor::new(bytes))).is_ok());
    assert!(a.verify_archive(Broken).is_err());
}

#[test]
fn compact_and_legacy_domains_do_not_cross() {
    let raw = serde_json::to_vec(&descriptor()).unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[45u8; 32]).unwrap();
    let pk = key.public_key().as_ref();
    let pin = sha256_hex(&raw);
    let kp = sha256_hex(pk);
    let legacy_signature =
        key.sign(&[rdc_selected_manifest_review::windows_archive::DOMAIN, &raw].concat());
    assert!(authenticate_descriptor(&raw, &pin, legacy_signature.as_ref(), pk, &kp).is_err());
    let compact_signature = key.sign(&[DOMAIN, &raw].concat());
    assert!(
        rdc_selected_manifest_review::windows_archive::authenticate_descriptor(
            &raw,
            &pin,
            compact_signature.as_ref(),
            pk,
            &kp
        )
        .is_err()
    );
}

use rdc_selected_manifest_review::{review_manifest, sha256_hex, MacHost, DOMAIN};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};

fn host() -> MacHost {
    MacHost {
        os: "macos".into(),
        arch: "arm64".into(),
        version: [26, 6, 2],
        python: [3, 14, 7],
    }
}
fn manifest() -> Value {
    json!({"schema":1,"scope":"offline_runtime_development_candidate","host":host(),
        "files":[{"name":"rdc_agent_workspace-1.0-py3-none-any.whl","bytes":20,"sha256":"a".repeat(64)},
                 {"name":"runtime.lock","bytes":10,"sha256":"b".repeat(64)},
                 {"name":"dep-1.0-py3-none-any.whl","bytes":30,"sha256":"c".repeat(64)}],
        "releases":[{"id":"native","revision":"d".repeat(40),"wheel":"rdc_agent_workspace-1.0-py3-none-any.whl",
          "lock":"runtime.lock","files":["runtime.lock","rdc_agent_workspace-1.0-py3-none-any.whl","dep-1.0-py3-none-any.whl"]}],
        "publisher_identity_verified":false,"production_release_qualified":false})
}
fn signed(raw: &[u8], expected: &MacHost, release: &str) -> Result<Value, String> {
    let key = Ed25519KeyPair::from_seed_unchecked(&[42u8; 32]).unwrap();
    let msg = [DOMAIN, raw].concat();
    review_manifest(
        raw,
        &sha256_hex(raw),
        release,
        expected,
        key.sign(&msg).as_ref(),
        key.public_key().as_ref(),
        &sha256_hex(key.public_key().as_ref()),
    )
}
fn check(v: Value) -> Result<Value, String> {
    signed(&serde_json::to_vec(&v).unwrap(), &host(), "native")
}
#[test]
fn exact_signed_selected_manifest() {
    let r = check(manifest()).unwrap();
    assert_eq!(
        r["scope"],
        "signed_selected_manifest_native_development_review"
    );
    assert_eq!(r["host"], json!(host()));
    assert_eq!(r["release"], "native");
    assert_eq!(r["signature_verified_under_pinned_key"], true);
    assert_eq!(r["selected_payload_files"], 3);
    assert_eq!(r["selected_payload_bytes"], 60);
    assert_eq!(r["python_requirement_observed"], false);
    for k in [
        "publisher_identity_verified",
        "production_release_qualified",
        "install_authorized",
    ] {
        assert_eq!(r[k], false);
    }
    assert!(r.get("files").is_none());
}
#[test]
fn signature_domain_key_and_independent_pins() {
    let raw = serde_json::to_vec(&manifest()).unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[42u8; 32]).unwrap();
    let other = Ed25519KeyPair::from_seed_unchecked(&[43u8; 32]).unwrap();
    let pubkey = key.public_key().as_ref();
    let pin = sha256_hex(&raw);
    let kp = sha256_hex(pubkey);
    let sig = key.sign(&[DOMAIN, raw.as_slice()].concat());
    assert!(review_manifest(&raw, &pin, "native", &host(), sig.as_ref(), pubkey, &kp).is_ok());
    let wrong = key.sign(&[b"RDC-CANDIDATE-CATALOG-V1\x00".as_slice(), raw.as_slice()].concat());
    for (m, p, s, k, h) in [
        (
            raw.as_slice(),
            pin.as_str(),
            wrong.as_ref(),
            pubkey,
            kp.as_str(),
        ),
        (
            raw.as_slice(),
            pin.as_str(),
            sig.as_ref(),
            other.public_key().as_ref(),
            kp.as_str(),
        ),
        (
            raw.as_slice(),
            "0000000000000000000000000000000000000000000000000000000000000000",
            sig.as_ref(),
            pubkey,
            kp.as_str(),
        ),
        (
            raw.as_slice(),
            pin.as_str(),
            &sig.as_ref()[..63],
            pubkey,
            kp.as_str(),
        ),
        (
            raw.as_slice(),
            pin.as_str(),
            sig.as_ref(),
            &pubkey[..31],
            kp.as_str(),
        ),
    ] {
        assert!(review_manifest(m, p, "native", &host(), s, k, h).is_err());
    }
    let changed = [raw.as_slice(), b" "].concat();
    assert!(review_manifest(
        &changed,
        &sha256_hex(&changed),
        "native",
        &host(),
        sig.as_ref(),
        pubkey,
        &kp
    )
    .is_err());
}
#[test]
fn signed_wrong_host_or_release_is_rejected() {
    let raw = serde_json::to_vec(&manifest()).unwrap();
    let mut wrong = host();
    wrong.arch = "x86_64".into();
    assert!(signed(&raw, &wrong, "native").is_err());
    assert!(signed(&raw, &host(), "baseline").is_err());
    wrong = host();
    wrong.python = [3, 14, 10];
    assert!(signed(&raw, &wrong, "native").is_err());
    let mut invalid = manifest();
    invalid["host"]["os"] = json!("linux");
    assert!(check(invalid).is_err());
}
#[test]
fn reject_duplicate_unknown_or_wrong_type_fields_even_if_signed() {
    let raw = serde_json::to_string(&manifest()).unwrap();
    for bad in [
        raw.replacen("\"schema\":1", "\"schema\":1,\"schema\":1", 1),
        raw.replacen("\"os\":\"macos\"", "\"os\":\"macos\",\"os\":\"macos\"", 1),
        raw.replacen("\"bytes\":20", "\"bytes\":20,\"bytes\":20", 1),
        raw.replacen(
            "\"id\":\"native\"",
            "\"id\":\"native\",\"id\":\"native\"",
            1,
        ),
        raw.replacen("\"schema\":1", "\"schema\":true", 1),
        raw.replacen("\"bytes\":20", "\"bytes\":true", 1),
        raw.replacen("\"schema\":1", "\"schema\":1,\"catalog\":[]", 1),
        raw.replacen("\"schema\":1", "\"schema\":1,\"unknown\":null", 1),
    ] {
        assert_ne!(raw, bad);
        assert!(signed(bad.as_bytes(), &host(), "native").is_err(), "{bad}");
    }
}
#[test]
fn reject_incomplete_extra_duplicate_and_multiple_release() {
    let mut v = manifest();
    let copy = v["releases"][0].clone();
    v["releases"].as_array_mut().unwrap().push(copy);
    assert!(check(v).is_err());
    let mut v = manifest();
    v["releases"][0]["files"].as_array_mut().unwrap().pop();
    assert!(check(v).is_err());
    let mut v = manifest();
    let copy = v["files"][0].clone();
    v["files"].as_array_mut().unwrap().push(copy);
    assert!(check(v).is_err());
    let mut v = manifest();
    let copy = v["releases"][0]["files"][0].clone();
    v["releases"][0]["files"].as_array_mut().unwrap().push(copy);
    assert!(check(v).is_err());
    let mut v = manifest();
    v["releases"][0]["lock"] = json!("dep-1.0-py3-none-any.whl");
    assert!(check(v).is_err());
    let mut v = manifest();
    v["files"][2]["name"] = json!("DEP-1.0-py3-none-any.whl");
    v["files"][0]["name"] = json!("dep-1.0-py3-none-any.whl");
    assert!(check(v).is_err());
}
#[test]
fn reject_unsafe_names_and_invalid_bounds() {
    for name in [
        "../other.whl",
        "foo..bar.whl",
        "CON.whl",
        "LPT9.whl",
        "/other.whl",
        "bad\\file.whl",
        "bad+.whl",
        "x.txt",
        "é.whl",
    ] {
        let mut v = manifest();
        v["files"][2]["name"] = json!(name);
        v["releases"][0]["files"][2] = json!(name);
        assert!(check(v).is_err(), "{name}");
    }
    for bytes in [0, 268435457, 134217728] {
        let mut v = manifest();
        v["files"][2]["bytes"] = json!(bytes);
        assert!(check(v).is_err());
    }
    for field in [
        "publisher_identity_verified",
        "production_release_qualified",
    ] {
        let mut v = manifest();
        v[field] = json!(true);
        assert!(check(v).is_err());
    }
    let mut v = manifest();
    v["releases"][0]["revision"] = json!("A".repeat(40));
    assert!(check(v).is_err());
    assert!(signed(&vec![b' '; 524289], &host(), "native").is_err());
}
#[test]
fn reject_positional_structs_and_wrong_object_shapes() {
    let mut v = manifest();
    v["host"] = json!(["macos", "arm64", [26, 6, 2], [3, 14, 7]]);
    assert!(check(v).is_err());
    let mut v = manifest();
    v["files"][0] = json!([
        "rdc_agent_workspace-1.0-py3-none-any.whl",
        20,
        "a".repeat(64)
    ]);
    assert!(check(v).is_err());
    let mut v = manifest();
    let r = v["releases"][0].clone();
    v["releases"][0] = json!([r["id"], r["revision"], r["wheel"], r["lock"], r["files"]]);
    assert!(check(v).is_err());
}

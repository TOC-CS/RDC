use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, ProfileError, Support, MAX_CAPABILITIES,
    PROFILE_SCHEMA,
};
const HOST: [u8; 32] = [1; 32];
const TARGET: [u8; 32] = [2; 32];
fn cap(id: &str, version: u16, support: Support) -> CapabilityProfile {
    CapabilityProfile {
        id: id.into(),
        version,
        support,
    }
}
fn native() -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: HOST,
        target: HOST,
        mode: ConnectionMode::NativePeer,
        os_family: "FutureOS".into(),
        os_version: "1.2 beta".into(),
        architecture: "custom64".into(),
        device_family: "Computer".into(),
        adapter_id: None,
        capabilities: vec![
            cap("camera.preview", 2, Support::Qualified),
            cap("native.input", 1, Support::Unavailable),
            cap("video.stream", 1, Support::ReferenceOnly),
        ],
    }
}
#[test]
fn unknown_platform_is_metadata_not_automatic_support() {
    let p = native();
    assert_eq!(p.validate(HOST), Ok(()));
    assert_eq!(p.qualified_version(HOST, "camera.preview"), Ok(Some(2)));
    assert_eq!(p.qualified_version(HOST, "native.input"), Ok(None));
    assert_eq!(p.qualified_version(HOST, "video.stream"), Ok(None));
    assert_eq!(p.qualified_version(HOST, "filesystem.write"), Ok(None));
}
#[test]
fn adapter_modes_distinguish_transport_host_and_target() {
    for mode in [
        ConnectionMode::DirectAdapter,
        ConnectionMode::CompanionBridge,
    ] {
        let mut p = native();
        p.mode = mode;
        p.target = TARGET;
        p.adapter_id = Some("vendor.protocol-v1".into());
        assert_eq!(p.validate(HOST), Ok(()));
        assert_eq!(p.validate(TARGET), Err(ProfileError::Identity));
        p.target = HOST;
        assert_eq!(p.validate(HOST), Err(ProfileError::ConnectionMode));
        p.target = TARGET;
        p.adapter_id = None;
        assert_eq!(p.validate(HOST), Err(ProfileError::ConnectionMode));
    }
    let mut p = native();
    p.target = TARGET;
    assert_eq!(p.validate(HOST), Err(ProfileError::ConnectionMode));
    p.target = HOST;
    p.adapter_id = Some("bridge".into());
    assert_eq!(p.validate(HOST), Err(ProfileError::ConnectionMode));
}
#[test]
fn identity_and_schema_are_checked_before_lookup() {
    let mut p = native();
    assert_eq!(
        p.qualified_version(TARGET, "camera.preview"),
        Err(ProfileError::Identity)
    );
    p.transport_peer = [0; 32];
    p.target = [0; 32];
    assert_eq!(p.validate([0; 32]), Err(ProfileError::Identity));
    p = native();
    p.target = [0; 32];
    assert_eq!(p.validate(HOST), Err(ProfileError::Identity));
    p = native();
    p.schema_version = PROFILE_SCHEMA + 1;
    assert_eq!(
        p.qualified_version(HOST, "camera.preview"),
        Err(ProfileError::Schema)
    );
}
#[test]
fn labels_are_bounded_and_reject_ambiguous_or_control_data() {
    for bad in [
        "".to_string(),
        " a".into(),
        "a ".into(),
        ".a".into(),
        "bad\nname".into(),
        "x\0y".into(),
        "a/b".into(),
        "é".into(),
        "a".repeat(65),
    ] {
        let mut p = native();
        p.os_family = bad.clone();
        assert_eq!(p.validate(HOST), Err(ProfileError::Metadata));
        let mut p = native();
        p.os_version = bad.clone();
        assert_eq!(p.validate(HOST), Err(ProfileError::Metadata));
        let mut p = native();
        p.architecture = bad.clone();
        assert_eq!(p.validate(HOST), Err(ProfileError::Metadata));
        let mut p = native();
        p.device_family = bad;
        assert_eq!(p.validate(HOST), Err(ProfileError::Metadata));
    }
    let mut p = native();
    p.os_family = "A".repeat(64);
    p.os_version = "14.1 beta+1".into();
    assert_eq!(p.validate(HOST), Ok(()));
}
#[test]
fn identifiers_and_requested_capabilities_are_canonical() {
    for bad in [
        "".to_string(),
        "A".into(),
        ".a".into(),
        "a.".into(),
        "a..b".into(),
        "a-_b".into(),
        "a/b".into(),
        "a b".into(),
        "a\nb".into(),
        "é".into(),
        "a".repeat(65),
    ] {
        let mut p = native();
        p.capabilities = vec![cap(&bad, 1, Support::Qualified)];
        assert_eq!(p.validate(HOST), Err(ProfileError::Capability));
        assert_eq!(
            native().qualified_version(HOST, &bad),
            Err(ProfileError::Capability)
        );
        let mut p = native();
        p.mode = ConnectionMode::DirectAdapter;
        p.target = TARGET;
        p.adapter_id = Some(bad);
        assert!(p.validate(HOST).is_err());
    }
    let mut p = native();
    p.capabilities = vec![cap(&"a".repeat(64), 1, Support::Qualified)];
    assert_eq!(p.validate(HOST), Ok(()));
}
#[test]
fn rejects_zero_version_duplicate_out_of_order_or_excess_profiles() {
    let mut p = native();
    p.capabilities[0].version = 0;
    assert_eq!(p.validate(HOST), Err(ProfileError::Capability));
    let mut p = native();
    p.capabilities.insert(1, p.capabilities[0].clone());
    assert_eq!(p.validate(HOST), Err(ProfileError::Capability));
    let mut p = native();
    p.capabilities.swap(0, 1);
    assert_eq!(p.validate(HOST), Err(ProfileError::Capability));
    let mut p = native();
    p.capabilities = (0..=MAX_CAPABILITIES)
        .map(|i| cap(&format!("cap.{i:03}"), 1, Support::Qualified))
        .collect();
    assert_eq!(p.validate(HOST), Err(ProfileError::Capability));
    p.capabilities.pop();
    assert_eq!(p.validate(HOST), Ok(()));
}
#[test]
fn lookup_validates_entire_profile_and_does_not_grant() {
    let mut p = native();
    p.capabilities[2].version = 0;
    assert_eq!(
        p.qualified_version(HOST, "camera.preview"),
        Err(ProfileError::Capability)
    );
    let mut p = native();
    p.capabilities.clear();
    assert_eq!(p.qualified_version(HOST, "camera.preview"), Ok(None));
    let mut p = native();
    p.capabilities[0].support = Support::ReferenceOnly;
    assert_eq!(p.qualified_version(HOST, "camera.preview"), Ok(None));
}

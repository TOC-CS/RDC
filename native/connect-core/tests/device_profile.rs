use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, ProfileError, Support, MAX_CAPABILITIES,
    PROFILE_SCHEMA,
};
use rdc_connect_core::PeerId;

const AUTHENTICATED_PEER: u8 = 7;

fn peer(fill: u8) -> PeerId {
    [fill; 32]
}

fn capability(id: &str, version: u16, support: Support) -> CapabilityProfile {
    CapabilityProfile {
        id: id.to_owned(),
        version,
        support,
    }
}

fn native_profile() -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: peer(AUTHENTICATED_PEER),
        target: peer(AUTHENTICATED_PEER),
        mode: ConnectionMode::NativePeer,
        os_family: "NebulaOS".to_owned(),
        os_version: "24.1-preview".to_owned(),
        architecture: "arm64e".to_owned(),
        device_family: "Field Sensor+ 2".to_owned(),
        adapter_id: None,
        capabilities: vec![
            capability("alpha.one", 1, Support::Qualified),
            capability("beta.two", 2, Support::ReferenceOnly),
            capability("gamma.three", 3, Support::Unavailable),
        ],
    }
}

fn adapter_profile(mode: ConnectionMode) -> DeviceProfile {
    let mut profile = native_profile();
    profile.mode = mode;
    profile.target = peer(8);
    profile.adapter_id = Some("vendor.adapter-1".to_owned());
    profile
}

#[test]
fn accepts_unknown_future_metadata_and_native_profiles() {
    let profile = native_profile();

    assert_eq!(profile.validate(peer(AUTHENTICATED_PEER)), Ok(()));
    assert_eq!(
        profile.qualified_version(peer(AUTHENTICATED_PEER), "alpha.one"),
        Ok(Some(1))
    );
}

#[test]
fn accepts_native_direct_adapter_and_companion_bridge_modes() {
    let native = native_profile();
    let direct = adapter_profile(ConnectionMode::DirectAdapter);
    let companion = adapter_profile(ConnectionMode::CompanionBridge);

    assert_eq!(native.validate(peer(AUTHENTICATED_PEER)), Ok(()));
    assert_eq!(direct.validate(peer(AUTHENTICATED_PEER)), Ok(()));
    assert_eq!(companion.validate(peer(AUTHENTICATED_PEER)), Ok(()));
    assert_ne!(native.mode, direct.mode);
    assert_ne!(native.mode, companion.mode);
    assert_ne!(direct.mode, companion.mode);
}

#[test]
fn rejects_wrong_authenticated_peer_and_zero_peer_ids() {
    let profile = native_profile();

    assert_eq!(
        profile.validate(peer(AUTHENTICATED_PEER + 1)),
        Err(ProfileError::Identity)
    );

    let mut zero_transport = profile.clone();
    zero_transport.transport_peer = [0; 32];
    assert_eq!(
        zero_transport.validate([0; 32]),
        Err(ProfileError::Identity)
    );

    let mut zero_target = profile;
    zero_target.target = [0; 32];
    assert_eq!(
        zero_target.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Identity)
    );
}

#[test]
fn rejects_unknown_schema_versions() {
    let mut profile = native_profile();
    profile.schema_version = PROFILE_SCHEMA + 1;

    assert_eq!(
        profile.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Schema)
    );
}

#[test]
fn rejects_inconsistent_connection_modes() {
    let mut native_target = native_profile();
    native_target.target = peer(8);
    assert_eq!(
        native_target.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::ConnectionMode)
    );

    let mut native_adapter = native_profile();
    native_adapter.adapter_id = Some("vendor.adapter-1".to_owned());
    assert_eq!(
        native_adapter.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::ConnectionMode)
    );

    for mode in [
        ConnectionMode::DirectAdapter,
        ConnectionMode::CompanionBridge,
    ] {
        let mut same_target = native_profile();
        same_target.mode = mode;
        same_target.adapter_id = Some("vendor.adapter-1".to_owned());
        assert_eq!(
            same_target.validate(peer(AUTHENTICATED_PEER)),
            Err(ProfileError::ConnectionMode)
        );

        let mut missing_adapter = adapter_profile(mode);
        missing_adapter.adapter_id = None;
        assert_eq!(
            missing_adapter.validate(peer(AUTHENTICATED_PEER)),
            Err(ProfileError::ConnectionMode)
        );
    }
}

#[test]
fn rejects_invalid_metadata_labels() {
    let long_label = format!("A{}", "a".repeat(64));
    let invalid_labels = [
        "",
        " FutureOS",
        "-FutureOS",
        "Future/OS",
        "FutureOS ",
        "Future\nOS",
        "Futureös",
        long_label.as_str(),
    ];

    for label in invalid_labels {
        let mut profile = native_profile();
        profile.os_family = label.to_owned();
        assert_eq!(
            profile.validate(peer(AUTHENTICATED_PEER)),
            Err(ProfileError::Metadata),
            "invalid os_family label {label:?} was accepted"
        );
    }

    let mut profile = native_profile();
    profile.os_version.clear();
    assert_eq!(
        profile.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Metadata)
    );

    profile.os_version = "24.1".to_owned();
    profile.architecture = "arm64!".to_owned();
    assert_eq!(
        profile.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Metadata)
    );

    profile.architecture = "arm64".to_owned();
    profile.device_family = "Sensor\t".to_owned();
    assert_eq!(
        profile.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Metadata)
    );

    let mut boundary = native_profile();
    boundary.os_family = format!("A{}", "a".repeat(63));
    assert_eq!(boundary.validate(peer(AUTHENTICATED_PEER)), Ok(()));
}

#[test]
fn rejects_invalid_adapter_identifiers() {
    let long_identifier = format!("a{}", "b".repeat(64));
    let invalid_identifiers = [
        "",
        ".leading",
        "Uppercase",
        "has space",
        "two..dots",
        "mixed.-separators",
        "trailing.",
        "trailing-",
        "trailing_",
        "nonascii-é",
        "slash/id",
        long_identifier.as_str(),
    ];

    for id in invalid_identifiers {
        let mut profile = adapter_profile(ConnectionMode::DirectAdapter);
        profile.adapter_id = Some(id.to_owned());
        assert!(
            profile.validate(peer(AUTHENTICATED_PEER)).is_err(),
            "invalid adapter id {id:?} was accepted"
        );
    }

    let mut boundary = adapter_profile(ConnectionMode::CompanionBridge);
    boundary.adapter_id = Some(format!("0{}", "a".repeat(63)));
    assert_eq!(boundary.validate(peer(AUTHENTICATED_PEER)), Ok(()));
}

#[test]
fn rejects_invalid_capability_identifiers_and_versions() {
    let long_identifier = format!("a{}", "b".repeat(64));
    let invalid_identifiers = [
        "",
        ".leading",
        "Uppercase",
        "has space",
        "two..dots",
        "mixed.-separators",
        "trailing.",
        "trailing-",
        "trailing_",
        "nonascii-é",
        "slash/id",
        long_identifier.as_str(),
    ];

    for id in invalid_identifiers {
        let mut profile = native_profile();
        profile.capabilities = vec![capability(id, 1, Support::Qualified)];
        assert_eq!(
            profile.validate(peer(AUTHENTICATED_PEER)),
            Err(ProfileError::Capability),
            "invalid capability id {id:?} was accepted"
        );
    }

    for support in [
        Support::Qualified,
        Support::Unavailable,
        Support::ReferenceOnly,
    ] {
        let mut profile = native_profile();
        profile.capabilities = vec![capability("valid.id", 0, support)];
        assert_eq!(
            profile.validate(peer(AUTHENTICATED_PEER)),
            Err(ProfileError::Capability)
        );
    }
}

#[test]
fn enforces_capability_limit_and_strict_identifier_order() {
    let mut profile = native_profile();
    profile.capabilities = (0..MAX_CAPABILITIES)
        .map(|index| capability(&format!("cap{index:03}"), 1, Support::Qualified))
        .collect();
    assert_eq!(profile.validate(peer(AUTHENTICATED_PEER)), Ok(()));

    profile
        .capabilities
        .push(capability("cap064", 1, Support::Qualified));
    assert_eq!(
        profile.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Capability)
    );

    let mut duplicate = native_profile();
    duplicate.capabilities = vec![
        capability("same.id", 1, Support::Qualified),
        capability("same.id", 2, Support::Unavailable),
    ];
    assert_eq!(
        duplicate.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Capability)
    );

    let mut out_of_order = native_profile();
    out_of_order.capabilities = vec![
        capability("zeta", 1, Support::Qualified),
        capability("alpha", 1, Support::Qualified),
    ];
    assert_eq!(
        out_of_order.validate(peer(AUTHENTICATED_PEER)),
        Err(ProfileError::Capability)
    );
}

#[test]
fn qualified_versions_require_validation_and_qualified_support() {
    let profile = native_profile();

    assert_eq!(
        profile.qualified_version(peer(AUTHENTICATED_PEER), "alpha.one"),
        Ok(Some(1))
    );
    assert_eq!(
        profile.qualified_version(peer(AUTHENTICATED_PEER), "beta.two"),
        Ok(None)
    );
    assert_eq!(
        profile.qualified_version(peer(AUTHENTICATED_PEER), "gamma.three"),
        Ok(None)
    );
    assert_eq!(
        profile.qualified_version(peer(AUTHENTICATED_PEER), "missing.id"),
        Ok(None)
    );

    for id in ["", "Alpha.one", "alpha..one", "alpha.one."] {
        assert_eq!(
            profile.qualified_version(peer(AUTHENTICATED_PEER), id),
            Err(ProfileError::Capability)
        );
    }

    assert_eq!(
        profile.qualified_version(peer(AUTHENTICATED_PEER + 1), "alpha.one"),
        Err(ProfileError::Identity)
    );

    let mut invalid_profile = profile;
    invalid_profile.schema_version = PROFILE_SCHEMA + 1;
    assert_eq!(
        invalid_profile.qualified_version(peer(AUTHENTICATED_PEER), "alpha.one"),
        Err(ProfileError::Schema)
    );
}

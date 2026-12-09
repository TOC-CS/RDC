use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, ProfileError, Support, MAX_CAPABILITIES,
    PROFILE_SCHEMA,
};
use rdc_connect_core::offer_wire::{decode_offer, encode_offer, OfferError, MAX_OFFER_LEN};
use rdc_connect_core::session_exchange::SessionOffer;
use rdc_connect_core::{PeerId, PROTOCOL};

const AUTHENTICATED: PeerId = [0x11; 32];
const TARGET: PeerId = [0x22; 32];
const OTHER: PeerId = [0x33; 32];
const NONCE: [u8; 32] = [0x5a; 32];

const SCHEMA_OFFSET: usize = 38;
const TRANSPORT_PEER_OFFSET: usize = 40;
const TARGET_OFFSET: usize = 72;
const MODE_OFFSET: usize = 104;
const OS_FAMILY_LEN_OFFSET: usize = 105;
const OS_FAMILY_OFFSET: usize = 106;
const ADAPTER_LEN_OFFSET: usize = 123;
const ADAPTER_OFFSET: usize = 124;
const CAPABILITY_COUNT_OFFSET: usize = 131;
const FIRST_CAPABILITY_ID_LEN_OFFSET: usize = 132;
const FIRST_CAPABILITY_ID_OFFSET: usize = 133;
const FIRST_CAPABILITY_VERSION_OFFSET: usize = 134;
const FIRST_CAPABILITY_SUPPORT_OFFSET: usize = 136;
const SECOND_CAPABILITY_ID_OFFSET: usize = 138;

fn profile_for(mode: ConnectionMode) -> DeviceProfile {
    let (target, adapter_id) = match mode {
        ConnectionMode::NativePeer => (AUTHENTICATED, None),
        ConnectionMode::DirectAdapter => (TARGET, Some("adapter".to_owned())),
        ConnectionMode::CompanionBridge => (TARGET, Some("companion.bridge".to_owned())),
    };

    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: AUTHENTICATED,
        target,
        mode,
        os_family: "linux".to_owned(),
        os_version: "1".to_owned(),
        architecture: "x86_64".to_owned(),
        device_family: "pc".to_owned(),
        adapter_id,
        capabilities: vec![
            CapabilityProfile {
                id: "a".to_owned(),
                version: 1,
                support: Support::Qualified,
            },
            CapabilityProfile {
                id: "b".to_owned(),
                version: 2,
                support: Support::ReferenceOnly,
            },
        ],
    }
}

fn offer_for(mode: ConnectionMode) -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: NONCE,
        profile: profile_for(mode),
    }
}

fn target_for(mode: ConnectionMode) -> PeerId {
    match mode {
        ConnectionMode::NativePeer => AUTHENTICATED,
        ConnectionMode::DirectAdapter | ConnectionMode::CompanionBridge => TARGET,
    }
}

fn direct_bytes() -> Vec<u8> {
    encode_offer(
        &offer_for(ConnectionMode::DirectAdapter),
        AUTHENTICATED,
        TARGET,
    )
    .unwrap()
}

#[test]
fn round_trips_native_direct_and_bridge_offers() {
    for mode in [
        ConnectionMode::NativePeer,
        ConnectionMode::DirectAdapter,
        ConnectionMode::CompanionBridge,
    ] {
        let offer = offer_for(mode);
        let target = target_for(mode);
        let encoded = encode_offer(&offer, AUTHENTICATED, target).unwrap();
        assert!(encoded.len() <= MAX_OFFER_LEN);

        let decoded = decode_offer(&encoded, AUTHENTICATED, target).unwrap();
        assert_eq!(decoded, offer);
        assert_eq!(
            encode_offer(&decoded, AUTHENTICATED, target).unwrap(),
            encoded
        );
    }
}

#[test]
fn accepts_the_exact_maximum_length_encoding() {
    assert_eq!(MAX_OFFER_LEN, 4783);

    let mut profile = profile_for(ConnectionMode::DirectAdapter);
    profile.os_family = "a".repeat(64);
    profile.os_version = "a".repeat(64);
    profile.architecture = "a".repeat(64);
    profile.device_family = "a".repeat(64);
    profile.adapter_id = Some("b".repeat(64));
    profile.capabilities = (0..MAX_CAPABILITIES)
        .map(|index| CapabilityProfile {
            id: format!("{index:064}"),
            version: 1,
            support: Support::Qualified,
        })
        .collect();

    let offer = SessionOffer {
        protocol: PROTOCOL,
        nonce: NONCE,
        profile,
    };
    let encoded = encode_offer(&offer, AUTHENTICATED, TARGET).unwrap();
    assert_eq!(encoded.len(), MAX_OFFER_LEN);

    let decoded = decode_offer(&encoded, AUTHENTICATED, TARGET).unwrap();
    assert_eq!(decoded, offer);
    assert_eq!(
        encode_offer(&decoded, AUTHENTICATED, TARGET).unwrap(),
        encoded
    );
}

#[test]
fn rejects_truncation_bad_lengths_and_trailing_bytes() {
    let encoded = direct_bytes();

    for end in 0..encoded.len() {
        assert_eq!(
            decode_offer(&encoded[..end], AUTHENTICATED, TARGET),
            Err(OfferError::Length),
            "truncation at {end}"
        );
    }

    let mut trailing = encoded.clone();
    trailing.push(0);
    assert_eq!(
        decode_offer(&trailing, AUTHENTICATED, TARGET),
        Err(OfferError::Length)
    );

    let oversized = vec![0_u8; MAX_OFFER_LEN + 1];
    assert_eq!(
        decode_offer(&oversized, AUTHENTICATED, TARGET),
        Err(OfferError::Length)
    );

    for (offset, value) in [
        (OS_FAMILY_LEN_OFFSET, 0_u8),
        (ADAPTER_LEN_OFFSET, 65_u8),
        (CAPABILITY_COUNT_OFFSET, 65_u8),
        (FIRST_CAPABILITY_ID_LEN_OFFSET, 0_u8),
        (FIRST_CAPABILITY_ID_LEN_OFFSET, 65_u8),
    ] {
        let mut malformed = encoded.clone();
        malformed[offset] = value;
        assert_eq!(
            decode_offer(&malformed, AUTHENTICATED, TARGET),
            Err(OfferError::Length),
            "offset {offset}, value {value}"
        );
    }
}

#[test]
fn rejects_bad_magic_protocol_nonce_and_tags() {
    let encoded = direct_bytes();

    let mut bad = encoded.clone();
    bad[..4].copy_from_slice(b"NOPE");
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Magic)
    );

    let mut bad = encoded.clone();
    bad[4..6].copy_from_slice(&(PROTOCOL + 1).to_be_bytes());
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Protocol)
    );

    let mut bad = encoded.clone();
    bad[6..38].fill(0);
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Nonce)
    );

    let mut bad = encoded.clone();
    bad[MODE_OFFSET] = 3;
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Tag)
    );

    let mut bad = encoded.clone();
    bad[FIRST_CAPABILITY_SUPPORT_OFFSET] = 3;
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Tag)
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.protocol = PROTOCOL + 1;
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Protocol)
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.nonce = [0; 32];
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Nonce)
    );

    let mut unavailable = encoded;
    unavailable[FIRST_CAPABILITY_SUPPORT_OFFSET] = 1;
    let decoded = decode_offer(&unavailable, AUTHENTICATED, TARGET).unwrap();
    assert_eq!(
        decoded.profile.capabilities[0].support,
        Support::Unavailable
    );
}

#[test]
fn enforces_peer_and_target_pins() {
    let offer = offer_for(ConnectionMode::DirectAdapter);
    let encoded = direct_bytes();

    assert_eq!(
        encode_offer(&offer, OTHER, TARGET),
        Err(OfferError::Profile(ProfileError::Identity))
    );
    assert_eq!(
        decode_offer(&encoded, OTHER, TARGET),
        Err(OfferError::Profile(ProfileError::Identity))
    );

    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, OTHER),
        Err(OfferError::Target)
    );
    assert_eq!(
        decode_offer(&encoded, AUTHENTICATED, OTHER),
        Err(OfferError::Target)
    );

    let mut bad = encoded.clone();
    bad[TRANSPORT_PEER_OFFSET..TRANSPORT_PEER_OFFSET + 32].copy_from_slice(&OTHER);
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Identity))
    );

    let mut bad = encoded;
    bad[TARGET_OFFSET..TARGET_OFFSET + 32].copy_from_slice(&OTHER);
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Target)
    );

    let native = offer_for(ConnectionMode::NativePeer);
    let native_bytes = encode_offer(&native, AUTHENTICATED, AUTHENTICATED).unwrap();
    assert_eq!(
        encode_offer(&native, AUTHENTICATED, OTHER),
        Err(OfferError::Target)
    );
    assert_eq!(
        decode_offer(&native_bytes, AUTHENTICATED, OTHER),
        Err(OfferError::Target)
    );
}

#[test]
fn maps_invalid_profile_fields_to_profile_errors() {
    let encoded = direct_bytes();

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.schema_version = PROFILE_SCHEMA + 1;
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Schema))
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.os_family = " linux".to_owned();
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Metadata))
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.adapter_id = Some("Invalid".to_owned());
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Metadata))
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.adapter_id = None;
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::ConnectionMode))
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.capabilities[0].version = 0;
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.capabilities[0].id = "A".to_owned();
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );

    let mut bad = encoded.clone();
    bad[SCHEMA_OFFSET..SCHEMA_OFFSET + 2].copy_from_slice(&(PROFILE_SCHEMA + 1).to_be_bytes());
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Schema))
    );

    let mut bad = encoded.clone();
    bad[OS_FAMILY_OFFSET..OS_FAMILY_OFFSET + 5].copy_from_slice(b"linu ");
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Metadata))
    );

    let mut bad = encoded.clone();
    bad[ADAPTER_OFFSET..ADAPTER_OFFSET + 7].copy_from_slice(b"Invalid");
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Metadata))
    );

    let mut bad = encoded;
    bad[FIRST_CAPABILITY_VERSION_OFFSET..FIRST_CAPABILITY_VERSION_OFFSET + 2]
        .copy_from_slice(&0_u16.to_be_bytes());
    assert_eq!(
        decode_offer(&bad, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );
}

#[test]
fn rejects_invalid_utf8_text() {
    let encoded = direct_bytes();

    for offset in [OS_FAMILY_OFFSET, ADAPTER_OFFSET, FIRST_CAPABILITY_ID_OFFSET] {
        let mut bad = encoded.clone();
        bad[offset] = 0xff;
        assert_eq!(
            decode_offer(&bad, AUTHENTICATED, TARGET),
            Err(OfferError::Text),
            "offset {offset}"
        );
    }
}

#[test]
fn rejects_duplicate_and_out_of_order_capabilities() {
    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.capabilities[1].id = "a".to_owned();
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );

    let mut offer = offer_for(ConnectionMode::DirectAdapter);
    offer.profile.capabilities.swap(0, 1);
    assert_eq!(
        encode_offer(&offer, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );

    let encoded = direct_bytes();

    let mut duplicate = encoded.clone();
    duplicate[SECOND_CAPABILITY_ID_OFFSET] = b'a';
    assert_eq!(
        decode_offer(&duplicate, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );

    let mut out_of_order = encoded;
    out_of_order[FIRST_CAPABILITY_ID_OFFSET] = b'b';
    out_of_order[SECOND_CAPABILITY_ID_OFFSET] = b'a';
    assert_eq!(
        decode_offer(&out_of_order, AUTHENTICATED, TARGET),
        Err(OfferError::Profile(ProfileError::Capability))
    );
}

use rdc_connect_core::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA,
};
use rdc_connect_core::offer_wire::{decode_offer, encode_offer, MAX_OFFER_LEN};
use rdc_connect_core::session_exchange::SessionOffer;
use rdc_connect_core::PROTOCOL;

fn maximum_bridge() -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [3; 32],
        profile: DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: [1; 32],
            target: [2; 32],
            mode: ConnectionMode::CompanionBridge,
            os_family: "A".repeat(64),
            os_version: "B".repeat(64),
            architecture: "C".repeat(64),
            device_family: "D".repeat(64),
            adapter_id: Some("e".repeat(64)),
            capabilities: (0..64)
                .map(|n| CapabilityProfile {
                    id: format!("c{n:02}{}", "x".repeat(61)),
                    version: n + 1,
                    support: match n % 3 {
                        0 => Support::Qualified,
                        1 => Support::Unavailable,
                        _ => Support::ReferenceOnly,
                    },
                })
                .collect(),
        },
    }
}

#[test]
fn maximum_frame_matches_independent_layout() {
    let offer = maximum_bridge();
    let frame = encode_offer(&offer, [1; 32], [2; 32]).unwrap();
    assert_eq!(MAX_OFFER_LEN, 4783);
    assert_eq!(frame.len(), MAX_OFFER_LEN);
    assert_eq!(&frame[..4], b"SOF1");
    assert_eq!(&frame[4..6], &PROTOCOL.to_be_bytes());
    assert_eq!(&frame[6..38], &[3; 32]);
    assert_eq!(&frame[38..40], &PROFILE_SCHEMA.to_be_bytes());
    assert_eq!(&frame[40..72], &[1; 32]);
    assert_eq!(&frame[72..104], &[2; 32]);
    assert_eq!(frame[104], 2);
    assert_eq!(frame[430], 64);
    assert_eq!(decode_offer(&frame, [1; 32], [2; 32]).unwrap(), offer);
    assert!(decode_offer(&[frame.as_slice(), &[0]].concat(), [1; 32], [2; 32]).is_err());
    for i in 0..frame.len() {
        assert!(
            decode_offer(&frame[..i], [1; 32], [2; 32]).is_err(),
            "truncated at {i}"
        );
    }
}

#[test]
fn malformed_length_count_tags_and_text_fail_closed() {
    let frame = encode_offer(&maximum_bridge(), [1; 32], [2; 32]).unwrap();
    for (position, invalid) in [
        (0, 0),
        (104, 3),
        (105, 65),
        (106, 255),
        (365, 65),
        (430, 65),
        (431, 0),
        (498, 3),
    ] {
        let mut changed = frame.clone();
        changed[position] = invalid;
        assert!(
            decode_offer(&changed, [1; 32], [2; 32]).is_err(),
            "accepted invalid byte at {position}"
        );
    }
}

#[test]
fn untrusted_claims_do_not_override_independent_peer_or_target() {
    let frame = encode_offer(&maximum_bridge(), [1; 32], [2; 32]).unwrap();
    assert!(decode_offer(&frame, [2; 32], [2; 32]).is_err());
    assert!(decode_offer(&frame, [1; 32], [1; 32]).is_err());
    let mut invalid = maximum_bridge();
    invalid.profile.capabilities.swap(0, 1);
    assert!(encode_offer(&invalid, [1; 32], [2; 32]).is_err());
    invalid.profile.capabilities.swap(0, 1);
    invalid.profile.capabilities[1] = invalid.profile.capabilities[0].clone();
    assert!(encode_offer(&invalid, [1; 32], [2; 32]).is_err());
}

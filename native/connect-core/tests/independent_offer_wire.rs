use rdc_connect_core::device_profile::{ConnectionMode, DeviceProfile, PROFILE_SCHEMA};
use rdc_connect_core::offer_wire::{decode_offer, encode_offer, MAX_OFFER_LEN};
use rdc_connect_core::session_exchange::SessionOffer;
use rdc_connect_core::PROTOCOL;

fn native() -> SessionOffer {
    SessionOffer {
        protocol: PROTOCOL,
        nonce: [3; 32],
        profile: DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: [1; 32],
            target: [1; 32],
            mode: ConnectionMode::NativePeer,
            os_family: "macOS".into(),
            os_version: "12.7.6".into(),
            architecture: "x86_64".into(),
            device_family: "desktop".into(),
            adapter_id: None,
            capabilities: vec![],
        },
    }
}

#[test]
fn canonical_roundtrip_and_exact_boundary() {
    let offer = native();
    let frame = encode_offer(&offer, [1; 32], [1; 32]).unwrap();
    assert_eq!(&frame[..4], b"SOF1");
    assert!(frame.len() <= MAX_OFFER_LEN);
    assert_eq!(decode_offer(&frame, [1; 32], [1; 32]).unwrap(), offer);
    for n in 0..frame.len() {
        assert!(decode_offer(&frame[..n], [1; 32], [1; 32]).is_err());
    }
    let mut tail = frame.clone();
    tail.push(0);
    assert!(decode_offer(&tail, [1; 32], [1; 32]).is_err());
    assert!(decode_offer(&frame, [2; 32], [1; 32]).is_err());
    assert!(decode_offer(&frame, [1; 32], [2; 32]).is_err());
}

#[test]
fn zero_nonce_and_invalid_protocol_are_rejected() {
    let mut offer = native();
    offer.nonce = [0; 32];
    assert!(encode_offer(&offer, [1; 32], [1; 32]).is_err());
    offer.nonce = [3; 32];
    offer.protocol = PROTOCOL + 1;
    assert!(encode_offer(&offer, [1; 32], [1; 32]).is_err());
}

use rdc_connect_core::resource_intent::{
    IntentState, IntentTable, ResourceIntent, MAX_INTENTS, RECORD_LEN,
};
use rdc_connect_core::runtime_admission::{Resources, WorkClass, WorkDemand, WorkMode};
use sha2::{Digest, Sha256};

fn intent(n: u128) -> ResourceIntent {
    ResourceIntent {
        store_scope: [1; 32],
        physical_device: [2; 32],
        peer: [3; 32],
        target: [4; 32],
        authority_generation: u64::MAX - 1,
        route_id: [5; 32],
        session_id: [6; 32],
        route_generation: u64::MAX,
        original_id: n.to_be_bytes(),
        payload_digest: [7; 32],
        demand: WorkDemand {
            local: Resources {
                work_units: 0x100000001,
                buffered_bytes: 0x200000002,
                expensive_ops: 1,
            },
            hub: Resources {
                work_units: 0x300000003,
                buffered_bytes: 0x400000004,
                expensive_ops: 0,
            },
            class: WorkClass {
                id: 0xBEEF,
                mode: WorkMode::Expensive,
            },
        },
        state: IntentState::Prepared,
        response_digest: [0; 32],
    }
}
fn seal(bytes: &mut [u8]) {
    let n = bytes.len() - 32;
    let digest = Sha256::digest(&bytes[..n]);
    bytes[n..].copy_from_slice(&digest);
}
#[test]
fn full_width_resource_identity_and_demand_roundtrip_canonical() {
    let a = intent(1);
    let mut b = intent(2);
    b.state = IntentState::ResponseWritten;
    b.response_digest = [0xAA; 32];
    b.demand.class.mode = WorkMode::Exclusive;
    b.demand.local.expensive_ops = 0;
    let table = IntentTable::new(vec![b.clone(), a.clone()]).unwrap();
    let bytes = table.encode().unwrap();
    assert_eq!(bytes.len(), 16 + 2 * RECORD_LEN + 32);
    assert_eq!(
        IntentTable::decode(&bytes).unwrap().records(),
        &[a.clone(), b.clone()]
    );
    assert_eq!(
        IntentTable::new(vec![a, b]).unwrap().encode().unwrap(),
        bytes
    );
    let empty = IntentTable::new(vec![]).unwrap();
    assert!(IntentTable::decode(&empty.encode().unwrap())
        .unwrap()
        .records()
        .is_empty());
}
#[test]
fn reject_duplicate_original_even_when_route_and_demand_differ() {
    let a = intent(1);
    let mut b = a.clone();
    b.route_id = [10; 32];
    b.demand.class.id = 4000;
    assert!(IntentTable::new(vec![a.clone(), b]).is_err());
    assert!(IntentTable::new(vec![a.clone(), a]).is_err());
}
#[test]
fn reject_invalid_identity_state_and_unrepresentable_demand() {
    let base = intent(1);
    let mut bad = base.clone();
    bad.route_generation = 0;
    assert!(IntentTable::new(vec![bad]).is_err());
    let mut bad = base.clone();
    bad.store_scope = [0; 32];
    assert!(IntentTable::new(vec![bad]).is_err());
    let mut bad = base.clone();
    bad.authority_generation = 0;
    assert!(IntentTable::new(vec![bad]).is_err());
    let mut bad = base.clone();
    bad.state = IntentState::ResponseWritten;
    assert!(IntentTable::new(vec![bad]).is_err());
    let mut bad = base.clone();
    bad.response_digest = [9; 32];
    assert!(IntentTable::new(vec![bad]).is_err());
    let mut bad = base.clone();
    bad.demand.hub.expensive_ops = 1;
    assert!(IntentTable::new(vec![bad]).is_err());
    let mut bad = base;
    bad.demand.local.work_units = u64::MAX;
    assert!(IntentTable::new(vec![bad]).is_err());
}
#[test]
fn reject_truncation_tampering_unknown_version_and_reserved_flags() {
    let bytes = IntentTable::new(vec![intent(1)]).unwrap().encode().unwrap();
    for n in [0, 8, 16, bytes.len() - 1] {
        assert!(IntentTable::decode(&bytes[..n]).is_err());
    }
    let mut bad = bytes.clone();
    bad[25] ^= 1;
    assert!(IntentTable::decode(&bad).is_err());
    let mut bad = bytes.clone();
    bad[7] ^= 1;
    seal(&mut bad);
    assert!(IntentTable::decode(&bad).is_err());
    let mut bad = bytes.clone();
    bad[15] = 1;
    seal(&mut bad);
    assert!(IntentTable::decode(&bad).is_err());
    let mut bad = bytes;
    bad.push(0);
    assert!(IntentTable::decode(&bad).is_err());
}
#[test]
fn reject_noncanonical_order_and_resealed_duplicate_records() {
    let bytes = IntentTable::new(vec![intent(1), intent(2)])
        .unwrap()
        .encode()
        .unwrap();
    let mut bad = bytes.clone();
    bad[16..16 + RECORD_LEN].copy_from_slice(&bytes[16 + RECORD_LEN..16 + 2 * RECORD_LEN]);
    bad[16 + RECORD_LEN..16 + 2 * RECORD_LEN].copy_from_slice(&bytes[16..16 + RECORD_LEN]);
    seal(&mut bad);
    assert!(IntentTable::decode(&bad).is_err());
    let mut bad = bytes.clone();
    bad[16 + RECORD_LEN..16 + 2 * RECORD_LEN].copy_from_slice(&bytes[16..16 + RECORD_LEN]);
    seal(&mut bad);
    assert!(IntentTable::decode(&bad).is_err());
}
#[test]
fn bound_record_count_before_decoding_and_reject_mixed_store_scope() {
    let full = IntentTable::new((1..=MAX_INTENTS as u128).map(intent).collect()).unwrap();
    let bytes = full.encode().unwrap();
    assert!(bytes.len() < 512 * 1024);
    assert_eq!(IntentTable::decode(&bytes).unwrap(), full);
    assert!(IntentTable::new((1..=MAX_INTENTS as u128 + 1).map(intent).collect()).is_err());
    let mut bad = bytes;
    bad[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
    seal(&mut bad);
    assert!(IntentTable::decode(&bad).is_err());
    let a = intent(1);
    let mut b = intent(2);
    b.store_scope = [9; 32];
    assert!(IntentTable::new(vec![a, b]).is_err());
}

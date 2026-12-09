//! Disposable near-limit paired fixture. No actual network or production store.
use super::*;
use rdc_connect_core::{snapshot, Action, Request, Start};
use std::collections::BTreeMap;

#[test]
fn inbound_journal_byte_capacity_refuses_without_poisoning() {
    const LIMIT: usize = 512 * 1024;
    const COUNT: usize = 4096;
    const INITIAL_JOURNAL: u64 = 3000;
    const CLAIM_BYTES: usize = 89;
    const INBOUND_BYTES: usize = 107;
    let dir = Temp::new();
    let mut local = DurableCore::create(&dir.0, A, COUNT).unwrap();
    add_manager_pair(&mut local, B, Generation(3));
    let floors = BTreeMap::from([(B, Generation(3))]);
    let authority = local
        .check_paired_peer(B, Generation(3), pin(B), PROTOCOL)
        .unwrap()
        .unwrap()
        .digest();
    let mut core = snapshot::decode(&dir.snapshot(), A).unwrap();
    drop(local);
    core.resume_pairing(CLOCK, &floors).unwrap();
    let session = core
        .open_paired(B, Generation(3), pin(B), PROTOCOL)
        .unwrap();
    let request = |n: u64, action| {
        let id = u128::from(n).to_be_bytes();
        Request {
            id,
            digest: Sha256::digest(id).into(),
            action,
        }
    };
    // Pairing is write-only. Preserve one historical denied operation.
    let denied = request(1, Action::Read);
    assert_eq!(core.begin(session, denied), Start::Known(Outcome::Denied));
    for n in 2..=INITIAL_JOURNAL {
        let Start::Dispatch(dispatch) = core.begin(session, request(n, Action::Write(n))) else {
            panic!("valid fixture journal reservation");
        };
        assert_eq!(core.complete(dispatch), Outcome::Value(n));
    }
    let base = snapshot::encode(&core).unwrap();
    assert!(base.starts_with(b"RDCCSNP2"));
    let count = (LIMIT - INBOUND_BYTES - 16 - 32 - base.len()) / CLAIM_BYTES;
    assert!(count > 0 && count < COUNT);
    let mut bytes = b"RDCCSNP3".to_vec();
    bytes.extend_from_slice(&(base.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(count as u32).to_le_bytes());
    bytes.extend_from_slice(&base);
    for n in 0..count as u128 {
        let mut record = [0u8; CLAIM_BYTES];
        record[..16].copy_from_slice(&(100_000 + n).to_be_bytes());
        record[16..48].copy_from_slice(&B);
        record[48..56].copy_from_slice(&3u64.to_be_bytes());
        record[56..88].copy_from_slice(&authority.0);
        record[88] = 3;
        bytes.extend_from_slice(&record);
    }
    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);
    assert!(bytes.len() + INBOUND_BYTES <= LIMIT);
    assert!(bytes.len() + 2 * INBOUND_BYTES > LIMIT);
    assert_eq!(
        snapshot::encode(&snapshot::decode(&bytes, A).unwrap()).unwrap(),
        bytes
    );
    fs::write(dir.0.join("state"), &bytes).unwrap();
    let mut local = DurableCore::open(&dir.0, A).unwrap();
    local.resume_pairing(CLOCK, &floors).unwrap().unwrap();
    let anchor = local.outbound_checkpoint().unwrap();
    assert_eq!(anchor.count as usize, count);
    let session = local
        .open_paired(B, Generation(3), pin(B), PROTOCOL)
        .unwrap()
        .unwrap();
    let last = request(INITIAL_JOURNAL + 1, Action::Write(7001));
    let Start::Dispatch(dispatch) = local.begin(session, last).unwrap() else {
        panic!("last byte-admissible request");
    };
    assert_eq!(local.complete(dispatch).unwrap(), Outcome::Value(7001));
    let full = dir.snapshot();
    assert_eq!(full.len(), bytes.len() + INBOUND_BYTES);
    assert!(full.len() + INBOUND_BYTES > LIMIT);

    let fresh = request(INITIAL_JOURNAL + 2, Action::Write(7002));
    let refusal = local.begin(session, fresh);
    assert!(
        matches!(refusal, Ok(Start::Known(Outcome::Full))),
        "fresh byte-exhausted journal request must refuse without poisoning: {refusal:?}"
    );
    // A fresh denial would also allocate a journal entry. It must return
    // Full, not fabricate a persistent denial that cannot be stored.
    let fresh_denied = request(INITIAL_JOURNAL + 3, Action::Read);
    assert_eq!(
        local.begin(session, fresh_denied).unwrap(),
        Start::Known(Outcome::Full)
    );
    assert_eq!(local.recover(session, fresh.id).unwrap(), Outcome::Unknown);
    assert_eq!(
        local.begin(session, last).unwrap(),
        Start::Known(Outcome::Value(7001))
    );
    let mut conflicting = last;
    conflicting.digest = [7; 32];
    assert_eq!(
        local.begin(session, conflicting).unwrap(),
        Start::Known(Outcome::Conflict)
    );
    assert_eq!(
        local.begin(session, denied).unwrap(),
        Start::Known(Outcome::Denied)
    );
    assert!(local.close(session).unwrap());
    assert_eq!(
        local.begin(session, fresh).unwrap(),
        Start::Known(Outcome::Closed)
    );
    assert_eq!(local.value().unwrap(), 7001);
    assert!(local.verify_outbound_checkpoint(anchor).unwrap());
    assert_eq!(dir.snapshot(), full);
    drop(local);

    let mut reopened = DurableCore::open(&dir.0, A).unwrap();
    reopened.resume_pairing(CLOCK, &floors).unwrap().unwrap();
    let session = reopened
        .open_paired(B, Generation(3), pin(B), PROTOCOL)
        .unwrap()
        .unwrap();
    assert_eq!(
        reopened.recover(session, last.id).unwrap(),
        Outcome::Value(7001)
    );
    assert_eq!(
        reopened.begin(session, fresh).unwrap(),
        Start::Known(Outcome::Full)
    );
    assert_eq!(reopened.value().unwrap(), 7001);
    assert!(reopened.verify_outbound_checkpoint(anchor).unwrap());
    assert_eq!(dir.snapshot(), full);
    println!(
        "INBOUND_CAPACITY_GREEN bytes={} remaining={} claims={} journal={}",
        full.len(),
        LIMIT - full.len(),
        count,
        INITIAL_JOURNAL + 1
    );
}

use super::*;
use crate::managed_connection::resource_tests::{host, setup, CountIo};
use crate::runtime_admission::{AdmissionError, Resources, WorkClass, WorkDemand, WorkMode};
use std::sync::atomic::Ordering;
const PEER: PeerId = [22; 32];
fn demand() -> WorkDemand {
    WorkDemand {
        local: Resources {
            work_units: 1,
            buffered_bytes: 512,
            expensive_ops: 1,
        },
        hub: Resources::default(),
        class: WorkClass {
            id: 1,
            mode: WorkMode::Expensive,
        },
    }
}
#[test]
fn one_manager_cannot_switch_host_budget_on_reconnect() {
    let mut m = ConnectionManager::<CountIo>::new([11; 32], 2, 8, 8).unwrap();
    let (c, w, peer) = setup(Some(Outcome::Value(9)));
    m.slots.insert(
        PEER,
        Slot {
            state: SlotState::Live(Box::new(c)),
            authority_digest: None,
        },
    );
    let h = host(true);
    m.bind_read_admission(PEER, h.clone(), [42; 32], [43; 32], 1, demand())
        .unwrap();
    m.slots.remove(&PEER);
    assert_eq!(w.load(Ordering::Relaxed), 0);
    assert_eq!(peer.join().unwrap(), 0);
    let (c, w, peer) = setup(Some(Outcome::Value(9)));
    m.slots.insert(
        PEER,
        Slot {
            state: SlotState::Live(Box::new(c)),
            authority_digest: None,
        },
    );
    assert!(
        matches!(m.bind_read_admission(PEER,host(true),[42;32],[44;32],2,demand()),Err(ManagerError::Managed(e)) if matches!(*e,ManagedError::Admission(AdmissionError::BindingMismatch)))
    );
    m.bind_read_admission(PEER, h, [42; 32], [44; 32], 2, demand())
        .unwrap();
    assert_eq!(w.load(Ordering::Relaxed), 0);
    drop(m);
    assert_eq!(peer.join().unwrap(), 0);
}

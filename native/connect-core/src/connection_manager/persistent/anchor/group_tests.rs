//! Independent fixture anchor tests; no durable external backend or dispatch.
use super::*;
use crate::{
    connection_manager::persistent::{PersistentConnectionManager, PersistentError},
    durable::batch_storage_tests::{paired, Fixture, A, B},
    outbound_claims::ClaimKind,
    session_stream::DeadlineIo,
};
use std::{
    io::{self, Read, Write},
    panic::{catch_unwind, AssertUnwindSafe},
};

#[derive(Clone, Copy)]
enum Fault {
    None,
    Uncertain,
    StaleReadback,
    PanicBefore,
    PanicAfter,
    LostCapability,
    PanicCapability,
    StaleBegin,
    PanicReadback,
}

struct TestAnchor {
    checkpoint: ClaimCheckpoint,
    support: bool,
    single_calls: usize,
    group_calls: usize,
    capability_calls: usize,
    load_calls: usize,
    fault: Fault,
}

impl TestAnchor {
    fn new(checkpoint: ClaimCheckpoint) -> Self {
        Self {
            checkpoint,
            support: true,
            single_calls: 0,
            group_calls: 0,
            capability_calls: 0,
            load_calls: 0,
            fault: Fault::None,
        }
    }
}

impl ClaimAnchor for TestAnchor {
    fn load(&mut self, local: PeerId) -> Result<ClaimCheckpoint, AnchorError> {
        assert_eq!(local, A);
        self.load_calls += 1;
        if matches!(self.fault, Fault::PanicReadback) && self.group_calls > 0 {
            panic!("fixture readback panic");
        }
        if matches!(self.fault, Fault::StaleBegin) && self.load_calls == 2 {
            let mut stale = self.checkpoint;
            stale.digest[0] ^= 1;
            return Ok(stale);
        }
        Ok(self.checkpoint)
    }

    fn compare_and_advance(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
    ) -> Result<(), AnchorError> {
        assert_eq!(local, A);
        self.single_calls += 1;
        if self.checkpoint != expected || expected.count.checked_add(1) != Some(next.count) {
            return Err(AnchorError::Conflict);
        }
        self.checkpoint = next;
        Ok(())
    }

    fn group_advance(&mut self, additional: u32) -> Option<&mut dyn GroupClaimAnchor> {
        self.capability_calls += 1;
        if matches!(self.fault, Fault::PanicCapability) {
            panic!("fixture capability panic");
        }
        if matches!(self.fault, Fault::LostCapability) && self.capability_calls > 1 {
            return None;
        }
        if self.support && (2..=16).contains(&additional) {
            Some(self)
        } else {
            None
        }
    }
}

impl GroupClaimAnchor for TestAnchor {
    fn compare_and_advance_group(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
        additional: u32,
    ) -> Result<(), AnchorError> {
        assert_eq!(local, A);
        self.group_calls += 1;
        assert!(self.support && (2..=16).contains(&additional));
        assert_eq!(expected.count.checked_add(additional), Some(next.count));
        if self.checkpoint != expected {
            return Err(AnchorError::Conflict);
        }
        match self.fault {
            Fault::Uncertain => {
                self.checkpoint = next;
                return Err(AnchorError::Uncertain);
            }
            Fault::StaleReadback => return Ok(()),
            Fault::PanicBefore => panic!("fixture before CAS"),
            Fault::PanicAfter => {
                self.checkpoint = next;
                panic!("fixture after CAS");
            }
            Fault::None | Fault::PanicReadback => {}
            Fault::LostCapability | Fault::PanicCapability | Fault::StaleBegin => {
                panic!("unexpected group CAS")
            }
        }
        self.checkpoint = next;
        Ok(())
    }
}

struct LegacyAnchor(ClaimCheckpoint);
impl ClaimAnchor for LegacyAnchor {
    fn load(&mut self, _: PeerId) -> Result<ClaimCheckpoint, AnchorError> {
        Ok(self.0)
    }
    fn compare_and_advance(
        &mut self,
        _: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
    ) -> Result<(), AnchorError> {
        assert_eq!(self.0, expected);
        assert_eq!(expected.count.checked_add(1), Some(next.count));
        self.0 = next;
        Ok(())
    }
}

struct NeverIo;
impl Read for NeverIo {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("no transport allowed")
    }
}
impl Write for NeverIo {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        panic!("no transport allowed")
    }
    fn flush(&mut self) -> io::Result<()> {
        panic!("no transport allowed")
    }
}
impl DeadlineIo for NeverIo {
    fn check_deadline(&mut self) -> io::Result<()> {
        panic!("no transport allowed")
    }
}

#[test]
fn exact_group_advances_once_and_preserves_single_contract() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let first = store.outbound_checkpoint().unwrap();
    let mut backend = TestAnchor::new(first);
    let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
    gate.begin_group(&store, &[5, 3, 4], B, digest).unwrap();
    assert!(!gate.is_ready());
    store
        .reserve_outbound_claims(&[5, 3, 4], B, digest, ClaimKind::Read, 32)
        .unwrap()
        .unwrap();
    gate.finish(&store).unwrap();
    assert!(gate.is_ready());
    gate.begin(&store).unwrap();
    store
        .reserve_outbound_claim(6, B, digest, ClaimKind::Connect, 32)
        .unwrap()
        .unwrap();
    gate.finish(&store).unwrap();
    assert!(gate.is_ready());
    assert_eq!((backend.single_calls, backend.group_calls), (1, 1));
    assert_eq!(backend.checkpoint, store.outbound_checkpoint().unwrap());
    assert_eq!(backend.checkpoint.count, 4);
    assert_eq!(
        store
            .outbound_claims()
            .unwrap()
            .iter()
            .map(|c| c.original_id)
            .collect::<Vec<_>>(),
        vec![5, 3, 4, 6]
    );
    let anchor = backend.checkpoint;
    drop(store);
    let store = DurableCore::open(&dir.0, A).unwrap();
    assert!(store.verify_outbound_checkpoint(anchor).unwrap());
}

#[test]
fn wrong_order_wrong_ids_and_wrong_kind_never_advance_group_anchor() {
    for (ids, kind) in [
        (vec![3, 2], ClaimKind::Read),
        (vec![2, 4], ClaimKind::Read),
        (vec![2], ClaimKind::Connect),
    ] {
        let dir = Fixture::new();
        let (mut store, digest) = paired(&dir);
        let initial = store.outbound_checkpoint().unwrap();
        let mut backend = TestAnchor::new(initial);
        let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
        gate.begin_group(&store, &[2, 3], B, digest).unwrap();
        store
            .reserve_outbound_claims(&ids, B, digest, kind, 32)
            .unwrap()
            .unwrap();
        assert_eq!(gate.finish(&store), Err(AnchorError::Conflict));
        assert!(!gate.is_ready());
        assert_eq!(gate.finish(&store), Err(AnchorError::Invalid));
        assert_eq!((backend.single_calls, backend.group_calls), (0, 0));
        assert_eq!(backend.checkpoint, initial);
    }
    // Same count and IDs with a different kind must also be refused.
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let mut backend = TestAnchor::new(store.outbound_checkpoint().unwrap());
    let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
    gate.begin_group(&store, &[2, 3], B, digest).unwrap();
    for id in [2, 3] {
        store
            .reserve_outbound_claim(id, B, digest, ClaimKind::Connect, 32)
            .unwrap()
            .unwrap();
    }
    assert_eq!(gate.finish(&store), Err(AnchorError::Conflict));
    assert_eq!(backend.group_calls, 0);
}

#[test]
fn unsupported_legacy_anchor_and_stale_checkpoint_refuse_before_mutation() {
    let dir = Fixture::new();
    let (store, digest) = paired(&dir);
    let first = store.outbound_checkpoint().unwrap();
    let mut legacy = LegacyAnchor(first);
    let mut gate = AnchorGate::new(&store, A, &mut legacy).unwrap();
    assert_eq!(
        gate.begin_group(&store, &[2, 3], B, digest),
        Err(AnchorError::Invalid)
    );
    assert!(!gate.is_ready());
    assert_eq!(legacy.0, first);
    assert_eq!(store.outbound_checkpoint().unwrap(), first);
    let mut backend = TestAnchor::new(first);
    let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
    gate.abort();
    assert_eq!(
        gate.begin_group(&store, &[2, 3], B, digest),
        Err(AnchorError::Invalid)
    );
    assert_eq!(backend.group_calls, 0);
}

#[test]
fn group_anchor_uncertain_stale_and_panic_fail_closed_without_retry() {
    for fault in [
        Fault::Uncertain,
        Fault::StaleReadback,
        Fault::PanicBefore,
        Fault::PanicAfter,
    ] {
        let dir = Fixture::new();
        let (mut store, digest) = paired(&dir);
        let first = store.outbound_checkpoint().unwrap();
        let mut backend = TestAnchor::new(first);
        backend.fault = fault;
        let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
        gate.begin_group(&store, &[2, 3], B, digest).unwrap();
        store
            .reserve_outbound_claims(&[2, 3], B, digest, ClaimKind::Read, 32)
            .unwrap()
            .unwrap();
        let result = catch_unwind(AssertUnwindSafe(|| gate.finish(&store)));
        match fault {
            Fault::Uncertain => assert_eq!(result.unwrap(), Err(AnchorError::Uncertain)),
            Fault::StaleReadback => assert_eq!(result.unwrap(), Err(AnchorError::Conflict)),
            _ => assert!(result.is_err()),
        }
        assert!(!gate.is_ready());
        assert_eq!(gate.finish(&store), Err(AnchorError::Invalid));
        assert_eq!(gate.cancel_unpublished(&store), Err(AnchorError::Invalid));
        assert_eq!(backend.group_calls, 1);
        assert_eq!(store.outbound_claims().unwrap().len(), 2);
    }
}

#[test]
fn owner_group_consumes_all_ids_and_never_grants_dispatch() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let mut backend = TestAnchor::new(store.outbound_checkpoint().unwrap());
    let mut owner =
        PersistentConnectionManager::<NeverIo>::new_anchored(&mut store, A, 1, 4, 4, &mut backend)
            .unwrap();
    owner
        .reserve_many(&[5, 3, 4], B, digest, ClaimKind::Read)
        .unwrap();
    assert_eq!(
        owner.manager.originals.iter().copied().collect::<Vec<_>>(),
        vec![3, 4, 5]
    );
    assert!(matches!(
        owner.reserve_many(&[6, 5], B, digest, ClaimKind::Read),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert!(matches!(
        owner.reserve_many(&[6, 7], B, digest, ClaimKind::Read),
        Err(PersistentError::HistoryFull)
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 3);
    assert!(matches!(
        owner.read(B, 5),
        Err(PersistentError::DuplicateOriginal)
    ));
    let anchor = owner.checkpoint().unwrap();
    drop(owner);
    assert_eq!(backend.group_calls, 1);
    assert_eq!(backend.single_calls, 0);
    assert_eq!(backend.checkpoint, anchor);
    assert_eq!(store.outbound_claims().unwrap().len(), 3);
}

#[test]
fn deterministic_group_refusal_cancels_only_when_both_checkpoints_unchanged() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let first = store.outbound_checkpoint().unwrap();
    let mut backend = TestAnchor::new(first);
    let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
    gate.begin_group(&store, &[2, 3], B, digest).unwrap();
    assert_eq!(
        store.reserve_outbound_claims(&[2, 3], B, digest, ClaimKind::Read, 1),
        Ok(Err(crate::outbound_claims::ClaimError::Full))
    );
    gate.cancel_unpublished(&store).unwrap();
    assert!(gate.is_ready());
    gate.begin_group(&store, &[2, 3], B, digest).unwrap();
    store
        .reserve_outbound_claims(&[2, 3], B, digest, ClaimKind::Read, 32)
        .unwrap()
        .unwrap();
    assert_eq!(gate.cancel_unpublished(&store), Err(AnchorError::Conflict));
    assert!(!gate.is_ready());
    assert_eq!(backend.group_calls, 0);
    assert_eq!(backend.checkpoint, first);
}

#[test]
fn typed_capability_loss_after_publication_is_terminal_without_cas() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let first = store.outbound_checkpoint().unwrap();
    let mut backend = TestAnchor::new(first);
    backend.fault = Fault::LostCapability;
    let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
    gate.begin_group(&store, &[2, 3], B, digest).unwrap();
    store
        .reserve_outbound_claims(&[2, 3], B, digest, ClaimKind::Read, 32)
        .unwrap()
        .unwrap();
    assert_eq!(gate.finish(&store), Err(AnchorError::Invalid));
    assert!(!gate.is_ready());
    assert_eq!(gate.finish(&store), Err(AnchorError::Invalid));
    assert_eq!(gate.cancel_unpublished(&store), Err(AnchorError::Invalid));
    assert_eq!(
        (
            backend.capability_calls,
            backend.group_calls,
            backend.single_calls
        ),
        (2, 0, 0)
    );
    assert_eq!(backend.checkpoint, first);
    assert_eq!(store.outbound_claims().unwrap().len(), 2);
    assert!(matches!(
        AnchorGate::new(&store, A, &mut backend),
        Err(AnchorError::Conflict)
    ));
}

#[test]
fn capability_panic_and_stale_begin_do_not_consume_local_originals() {
    for fault in [Fault::PanicCapability, Fault::StaleBegin] {
        let dir = Fixture::new();
        let (store, digest) = paired(&dir);
        let first = store.outbound_checkpoint().unwrap();
        let mut backend = TestAnchor::new(first);
        backend.fault = fault;
        let mut gate = AnchorGate::new(&store, A, &mut backend).unwrap();
        let result = catch_unwind(AssertUnwindSafe(|| {
            gate.begin_group(&store, &[2, 3], B, digest)
        }));
        if matches!(fault, Fault::PanicCapability) {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), Err(AnchorError::Conflict));
        }
        assert!(!gate.is_ready());
        assert_eq!(
            gate.begin_group(&store, &[2, 3], B, digest),
            Err(AnchorError::Invalid)
        );
        assert_eq!(gate.cancel_unpublished(&store), Err(AnchorError::Invalid));
        assert_eq!((backend.group_calls, backend.single_calls), (0, 0));
        assert_eq!(backend.checkpoint, first);
        assert_eq!(store.outbound_checkpoint().unwrap(), first);
    }
}

#[test]
fn success_readback_panic_blocks_owner_and_retains_consumed_group() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let first = store.outbound_checkpoint().unwrap();
    let mut backend = TestAnchor::new(first);
    backend.fault = Fault::PanicReadback;
    let mut owner =
        PersistentConnectionManager::<NeverIo>::new_anchored(&mut store, A, 1, 8, 8, &mut backend)
            .unwrap();
    let result = catch_unwind(AssertUnwindSafe(|| {
        owner.reserve_many(&[2, 3], B, digest, ClaimKind::Read)
    }));
    assert!(result.is_err());
    assert!(matches!(
        owner.reserve_many(&[4, 5], B, digest, ClaimKind::Read),
        Err(PersistentError::Anchor(AnchorError::Uncertain))
    ));
    assert!(matches!(
        owner.read(B, 2),
        Err(PersistentError::Anchor(AnchorError::Uncertain))
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 2);
    drop(owner);
    assert_eq!(backend.group_calls, 1);
    assert_eq!(backend.single_calls, 0);
    assert_eq!(backend.checkpoint, store.outbound_checkpoint().unwrap());
    assert_eq!(store.outbound_claims().unwrap().len(), 2);
}

#[test]
fn actual_file_group_owner_consumes_ordered_originals_and_reopens() {
    use crate::durable::claim_anchor::FileClaimAnchor;
    let dir = Fixture::new();
    let ext = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let mut backend = FileClaimAnchor::provision_empty(&store, &ext.0).unwrap();
    let mut owner = PersistentConnectionManager::<NeverIo>::new_file_anchored(
        &mut store,
        A,
        1,
        32,
        8,
        &mut backend,
    )
    .unwrap();
    owner
        .reserve_many(&[5, 3, 4], B, digest, ClaimKind::Read)
        .unwrap();
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 3);
    assert!(matches!(
        owner.reserve_many(&[6, 3], B, digest, ClaimKind::Read),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert!(matches!(
        owner.read(B, 3),
        Err(PersistentError::DuplicateOriginal)
    ));
    owner
        .reserve_many(&[7], B, digest, ClaimKind::Connect)
        .unwrap();
    let final_checkpoint = owner.checkpoint().unwrap();
    assert_eq!(final_checkpoint.count, 4);
    drop(owner);
    assert_eq!(backend.load(A).unwrap(), final_checkpoint);
    drop(backend);
    let claims = store.outbound_claims().unwrap();
    assert_eq!(
        claims.iter().map(|c| c.original_id).collect::<Vec<_>>(),
        vec![5, 3, 4, 7]
    );
    drop(store);
    let mut store = DurableCore::open(&dir.0, A).unwrap();
    let mut backend = FileClaimAnchor::open(&store, &ext.0).unwrap();
    let mut owner = PersistentConnectionManager::<NeverIo>::new_file_anchored(
        &mut store,
        A,
        1,
        32,
        8,
        &mut backend,
    )
    .unwrap();
    assert!(matches!(
        owner.reserve_many(&[8, 5], B, digest, ClaimKind::Read),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert_eq!(owner.checkpoint().unwrap(), final_checkpoint);
}

#[test]
fn actual_file_group_anchor_rejects_older_valid_snapshot() {
    use crate::durable::claim_anchor::FileClaimAnchor;
    let dir = Fixture::new();
    let ext = Fixture::new();
    let (mut store, digest) = paired(&dir);
    let old = std::fs::read(dir.0.join("state")).unwrap();
    let mut backend = FileClaimAnchor::provision_empty(&store, &ext.0).unwrap();
    let mut owner = PersistentConnectionManager::<NeverIo>::new_file_anchored(
        &mut store,
        A,
        1,
        32,
        8,
        &mut backend,
    )
    .unwrap();
    owner
        .reserve_many(&[20, 21, 22], B, digest, ClaimKind::Read)
        .unwrap();
    drop(owner);
    drop(backend);
    drop(store);
    std::fs::write(dir.0.join("state"), old).unwrap();
    let mut store = DurableCore::open(&dir.0, A).unwrap();
    let mut backend = FileClaimAnchor::open(&store, &ext.0).unwrap();
    assert!(matches!(
        PersistentConnectionManager::<NeverIo>::new_file_anchored(
            &mut store,
            A,
            1,
            32,
            8,
            &mut backend
        ),
        Err(PersistentError::Anchor(AnchorError::Conflict))
    ));
}

#[test]
fn actual_file_group_invalid_delta_owner_and_stale_expected_do_not_mutate() {
    use crate::durable::claim_anchor::FileClaimAnchor;
    let dir = Fixture::new();
    let ext = Fixture::new();
    let (store, _) = paired(&dir);
    let mut backend = FileClaimAnchor::provision_empty(&store, &ext.0).unwrap();
    let first = ClaimCheckpoint::empty(A);
    let next = ClaimCheckpoint {
        count: 3,
        digest: [7; 32],
    };
    let before = std::fs::read(ext.0.join("state")).unwrap();
    assert!(backend.group_advance(1).is_none());
    assert!(backend.group_advance(17).is_none());
    for (local, expected, n) in [
        (B, first, 3),
        (A, first, 0),
        (A, first, 1),
        (A, first, 2),
        (A, first, 17),
    ] {
        assert!(backend
            .compare_and_advance_group(local, expected, next, n)
            .is_err());
    }
    assert!(backend.compare_and_advance(A, first, next).is_err());
    assert_eq!(std::fs::read(ext.0.join("state")).unwrap(), before);
    backend
        .compare_and_advance_group(A, first, next, 3)
        .unwrap();
    let after = std::fs::read(ext.0.join("state")).unwrap();
    assert_eq!(
        backend.compare_and_advance_group(A, first, next, 3),
        Err(AnchorError::Conflict)
    );
    assert_eq!(std::fs::read(ext.0.join("state")).unwrap(), after);
    assert_eq!(backend.load(A).unwrap(), next);
}

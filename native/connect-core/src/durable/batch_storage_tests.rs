//! Independent storage tests for the bounded claim primitive.
use super::*;
use crate::{
    outbound_claims::{ClaimError, ClaimKind},
    pairing::{
        self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
        AdapterVerifiedTranscript, AuthorityAction, AuthorityRecordDigest,
        Capability as PairingCapability, CapabilitySet, ClockEpoch, Generation, InvitationKind,
        InvitationTerms, LeafPin, LocalOwnerApproval, LocalOwnerDecision, MonotonicTime, Nonce,
        OfferInvitation, TargetId,
    },
};
use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt};

pub(crate) const A: PeerId = [0x42; 32];
pub(crate) const B: PeerId = [0x43; 32];
const CLOCK: ClockEpoch = ClockEpoch([5; 32]);
const LP: LeafPin = LeafPin([11; 32]);
const RP: LeafPin = LeafPin([12; 32]);
pub(crate) struct Fixture(pub(crate) PathBuf, FileId);
impl Fixture {
    pub(crate) fn new() -> Self {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        for _ in 0..256 {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("rdc-claim-profile-{}-{seq}", process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let m = fs::symlink_metadata(&path).unwrap();
                    return Self(path, FileId::from_metadata(&m));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("private fixture: {e}"),
            }
        }
        panic!("fixture allocation exhausted");
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(m) = fs::symlink_metadata(&self.0) {
            if check_directory_metadata(&m).is_ok() && FileId::from_metadata(&m) == self.1 {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
}
pub(crate) fn paired(dir: &Fixture) -> (DurableCore, AuthorityRecordDigest) {
    FAILPOINT.with(|p| p.set(None));
    let mut store = DurableCore::create(&dir.0, A, 256).unwrap();
    store.configure_pairing(B, LP, CLOCK).unwrap().unwrap();
    let mut caps = CapabilitySet::empty();
    caps.insert(PairingCapability::ReadFixture);
    let terms = InvitationTerms {
        nonce: Nonce([91; 32]),
        local_leaf_pin: LP,
        remote_peer: pairing::PeerId(B),
        remote_leaf_pin: RP,
        target: TargetId(A),
        generation: Generation(3),
        capabilities: caps,
        expires_at: MonotonicTime(1000),
        clock_epoch: CLOCK,
    };
    let invitation_id = terms.invitation_id(pairing::PeerId(A));
    let claims = terms.transcript_claims(pairing::PeerId(A));
    let digest = claims.digest();
    for action in [
        PairingAction::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms,
            now: MonotonicTime(30),
        }),
        PairingAction::BindTranscript {
            invitation_id,
            transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
            now: MonotonicTime(31),
        },
        PairingAction::RecordLocalOwnerDecision {
            invitation_id,
            decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
                invitation_id,
                digest,
                caps,
            )),
        },
        PairingAction::RecordRemoteApproval {
            invitation_id,
            approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
                invitation_id,
                digest,
                caps,
            ),
        },
    ] {
        store.pairing_handle(B, action).unwrap().unwrap();
    }
    let progress = store
        .pairing_handle(
            B,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(32),
            },
        )
        .unwrap()
        .unwrap();
    let install = match progress.local_change {
        Some(AuthorityAction::Install(install)) => *install,
        other => panic!("missing local install: {other:?}"),
    };
    store
        .pairing_handle(
            B,
            PairingAction::RecordRemoteCommit {
                ticket: install.ticket,
                acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                    install.ticket,
                    install.record.digest(),
                ),
            },
        )
        .unwrap()
        .unwrap();
    let approved = store
        .check_paired_peer(B, Generation(3), RP, crate::PROTOCOL)
        .unwrap()
        .unwrap();
    (store, approved.digest())
}

fn batch(
    store: &mut DurableCore,
    ids: &[u128],
    target: PeerId,
    digest: AuthorityRecordDigest,
    capacity: usize,
) -> Result<Result<(), ClaimError>, StoreError> {
    store.reserve_outbound_claims(ids, target, digest, ClaimKind::Read, capacity)
}

#[test]
fn bounded_group_is_byte_identical_to_individual_reservations() {
    let a = Fixture::new();
    let b = Fixture::new();
    let (mut one, da) = paired(&a);
    let (mut group, db) = paired(&b);
    assert_eq!(da, db);
    assert_eq!(one.last, group.last);
    let ids: Vec<_> = (100..116).rev().collect();
    for &id in &ids {
        one.reserve_outbound_claim(id, B, da, ClaimKind::Read, 64)
            .unwrap()
            .unwrap();
    }
    batch(&mut group, &ids, B, db, 64).unwrap().unwrap();
    assert_eq!(one.last, group.last);
    let anchor = one.outbound_checkpoint().unwrap();
    assert_eq!(anchor.count, 16);
    assert_eq!(group.outbound_checkpoint().unwrap(), anchor);
    drop(group);
    let group = DurableCore::open(&b.0, A).unwrap();
    assert!(group.verify_outbound_checkpoint(anchor).unwrap());
    assert_eq!(
        group.outbound_claims().unwrap(),
        one.outbound_claims().unwrap()
    );
    assert_eq!(
        group
            .outbound_claims()
            .unwrap()
            .iter()
            .map(|c| c.original_id)
            .collect::<Vec<_>>(),
        ids
    );
}

#[test]
fn rejected_groups_do_not_mutate_or_poison() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    store
        .reserve_outbound_claim(10, B, digest, ClaimKind::Read, 32)
        .unwrap()
        .unwrap();
    let checkpoint = store.outbound_checkpoint().unwrap();
    let original = store.last.clone();
    for (ids, capacity, expected) in [
        (vec![], 32, ClaimError::Invalid),
        (vec![11, 0], 32, ClaimError::Invalid),
        (vec![11, 11], 32, ClaimError::Duplicate),
        (vec![11, 10], 32, ClaimError::Duplicate),
        (vec![11, 12], 2, ClaimError::Full),
        ((100..117).collect(), 32, ClaimError::Invalid),
        (vec![11], 0, ClaimError::Invalid),
    ] {
        assert_eq!(
            batch(&mut store, &ids, B, digest, capacity),
            Ok(Err(expected))
        );
        assert_eq!(store.last, original);
        assert_eq!(fs::read(store.state_path()).unwrap(), original);
        assert_eq!(store.outbound_checkpoint().unwrap(), checkpoint);
    }
    for kind in [ClaimKind::Connect, ClaimKind::Reconnect] {
        assert_eq!(
            store.reserve_outbound_claims(&[11, 12], B, digest, kind, 32),
            Ok(Err(ClaimError::Invalid))
        );
    }
    assert_eq!(
        batch(&mut store, &[11, 12], [0; 32], digest, 32),
        Ok(Err(ClaimError::Invalid))
    );
    assert_eq!(
        batch(&mut store, &[11, 12], A, digest, 32),
        Ok(Err(ClaimError::Invalid))
    );
    assert_eq!(
        batch(&mut store, &[11, 12], B, AuthorityRecordDigest([7; 32]), 32),
        Ok(Err(ClaimError::AuthorityChanged))
    );
    assert_eq!(store.last, original);
    store
        .pairing_handle(
            B,
            PairingAction::Revoke {
                generation: Generation(3),
            },
        )
        .unwrap()
        .unwrap();
    let revoked = store.last.clone();
    assert_eq!(
        batch(&mut store, &[11, 12], B, digest, 32),
        Ok(Err(ClaimError::AuthorityChanged))
    );
    assert_eq!(store.last, revoked);
    assert_eq!(store.outbound_checkpoint().unwrap(), checkpoint);
}

#[test]
fn group_publication_failures_preserve_uncertainty_and_all_or_none() {
    for (point, published) in [
        (Failpoint::BeforePublish, false),
        (Failpoint::AfterPublish, true),
    ] {
        let dir = Fixture::new();
        let (mut store, digest) = paired(&dir);
        store
            .reserve_outbound_claim(1, B, digest, ClaimKind::Read, 32)
            .unwrap()
            .unwrap();
        let anchor = store.outbound_checkpoint().unwrap();
        FAILPOINT.with(|p| p.set(Some(point)));
        assert_eq!(
            batch(&mut store, &[2, 3, 4, 5, 6], B, digest, 32),
            Err(if published {
                StoreError::Uncertain
            } else {
                StoreError::Io
            })
        );
        assert_eq!(store.outbound_claims(), Err(StoreError::Poisoned));
        drop(store);
        let mut store = DurableCore::open(&dir.0, A).unwrap();
        assert!(store.verify_outbound_checkpoint(anchor).unwrap());
        let ids: Vec<_> = store
            .outbound_claims()
            .unwrap()
            .iter()
            .map(|c| c.original_id)
            .collect();
        assert_eq!(
            ids,
            if published {
                vec![1, 2, 3, 4, 5, 6]
            } else {
                vec![1]
            }
        );
        if published {
            assert_eq!(
                batch(&mut store, &[7, 3], B, digest, 32),
                Ok(Err(ClaimError::Duplicate))
            );
            assert_eq!(store.outbound_claims().unwrap().len(), 6);
        }
    }
}

#[test]
fn full_batch_byte_budget_is_checked_before_mutating() {
    use crate::outbound_claims::OutboundClaim;
    use crate::{Action, Request, Start};
    use sha2::{Digest, Sha256};
    const LIMIT: usize = 512 * 1024;
    const CAPACITY: usize = 4096;
    const RECORD: usize = 89;
    let dir = Fixture::new();
    let (local, digest) = paired(&dir);
    // Construct a valid, large journal in the disposable fixture only, then
    // reopen through the normal durable decoder. Do not publish 4096 fixture
    // writes individually merely to reach the capacity boundary.
    let mut core = snapshot::decode(&local.last, A).unwrap();
    drop(local);
    core.capacity = CAPACITY;
    let floors = std::collections::BTreeMap::from([(B, Generation(3))]);
    core.resume_pairing(CLOCK, &floors).unwrap();
    let session = core
        .open_paired(B, Generation(3), RP, crate::PROTOCOL)
        .unwrap();
    let mut final_id = [0; 16];
    for n in 1..=CAPACITY as u128 {
        final_id = n.to_be_bytes();
        let request = Request {
            id: final_id,
            digest: Sha256::digest(final_id).into(),
            action: Action::Read,
        };
        let Start::Dispatch(dispatch) = core.begin(session, request) else {
            panic!("valid fixture reservation");
        };
        assert_eq!(core.complete(dispatch), Outcome::Value(0));
    }
    let base = snapshot::encode(&core).unwrap();
    assert!(base.starts_with(b"RDCCSNP2"));
    let max_claims = (LIMIT - 16 - 32 - base.len()) / RECORD;
    assert!(max_claims > 3 && max_claims + 1 < CAPACITY);
    for n in 0..max_claims - 2 {
        core.outbound_claims.push(OutboundClaim {
            original_id: 100_000 + n as u128,
            target: B,
            generation: Generation(3),
            authority_digest: digest,
            kind: ClaimKind::Read,
        });
    }
    let seeded = snapshot::encode(&core).unwrap();
    assert!(seeded.len() + 2 * RECORD <= LIMIT && seeded.len() + 3 * RECORD > LIMIT);
    assert_eq!(
        snapshot::encode(&snapshot::decode(&seeded, A).unwrap()).unwrap(),
        seeded
    );
    fs::write(dir.0.join("state"), &seeded).unwrap();
    let mut store = DurableCore::open(&dir.0, A).unwrap();
    store.resume_pairing(CLOCK, &floors).unwrap().unwrap();
    let anchor = store.outbound_checkpoint().unwrap();
    let original = store.last.clone();
    assert_eq!(
        batch(&mut store, &[900001, 900002, 900003], B, digest, CAPACITY),
        Ok(Err(ClaimError::Full))
    );
    assert_eq!(store.outbound_checkpoint().unwrap(), anchor);
    assert_eq!(store.last, original);
    assert_eq!(fs::read(store.state_path()).unwrap(), original);
    batch(&mut store, &[900001, 900002], B, digest, CAPACITY)
        .unwrap()
        .unwrap();
    let full = store.last.clone();
    let final_anchor = store.outbound_checkpoint().unwrap();
    assert_eq!(final_anchor.count as usize, max_claims);
    assert_eq!(full.len(), original.len() + 2 * RECORD);
    assert_eq!(
        batch(&mut store, &[900003], B, digest, CAPACITY),
        Ok(Err(ClaimError::Full))
    );
    assert_eq!(store.last, full);
    assert_eq!(store.outbound_checkpoint().unwrap(), final_anchor);
    assert!(store.verify_outbound_checkpoint(anchor).unwrap());
    drop(store);
    let mut store = DurableCore::open(&dir.0, A).unwrap();
    store.resume_pairing(CLOCK, &floors).unwrap().unwrap();
    assert!(store.verify_outbound_checkpoint(final_anchor).unwrap());
    let fresh = store
        .open_paired(B, Generation(3), RP, crate::PROTOCOL)
        .unwrap()
        .unwrap();
    assert_eq!(store.recover(fresh, final_id).unwrap(), Outcome::Value(0));
    assert_eq!(
        batch(&mut store, &[900004, 900001], B, digest, CAPACITY),
        Ok(Err(ClaimError::Duplicate))
    );
    assert_eq!(store.outbound_checkpoint().unwrap(), final_anchor);
}

#[test]
fn one_original_keeps_connect_and_reconnect_semantics() {
    let dir = Fixture::new();
    let (mut store, digest) = paired(&dir);
    for (id, kind) in [
        (1, ClaimKind::Connect),
        (2, ClaimKind::Reconnect),
        (3, ClaimKind::Read),
    ] {
        store
            .reserve_outbound_claim(id, B, digest, kind, 3)
            .unwrap()
            .unwrap();
    }
    let claims = store.outbound_claims().unwrap();
    assert_eq!(
        claims.iter().map(|c| c.kind).collect::<Vec<_>>(),
        vec![ClaimKind::Connect, ClaimKind::Reconnect, ClaimKind::Read]
    );
    assert_eq!(
        store.reserve_outbound_claim(4, B, digest, ClaimKind::Read, 3),
        Ok(Err(ClaimError::Full))
    );
    assert_eq!(
        store.reserve_outbound_claim(2, B, digest, ClaimKind::Read, 3),
        Ok(Err(ClaimError::Duplicate))
    );
}

#[test]
fn independent_attached_anchor_snapshot_publication_failure_fails_closed() {
    use crate::durable::resource_anchor::FileResourceAnchor;
    for (point, published) in [
        (Failpoint::BeforePublish, false),
        (Failpoint::AfterPublish, true),
    ] {
        let dir = Fixture::new();
        let anchor_dir = Fixture::new();
        let (mut store, digest) = paired(&dir);
        store.initialize_resource_intents([81; 32]).unwrap();
        let anchor = FileResourceAnchor::provision_empty(&store, &anchor_dir.0).unwrap();
        store.attach_resource_anchor(anchor).unwrap();
        let initial = store.attached_resource_anchor_version().unwrap();
        let before = fs::read(anchor_dir.0.join("state")).unwrap();
        FAILPOINT.with(|p| p.set(Some(point)));
        assert!(store
            .reserve_outbound_claim(1, B, digest, ClaimKind::Read, 32)
            .is_err());
        assert!(store.attached_resource_anchor_version().is_err());
        assert!(store.outbound_claims().is_err());
        drop(store);
        let mut store = DurableCore::open(&dir.0, A).unwrap();
        let current = store.resource_startup_checkpoint().unwrap();
        assert_eq!(fs::read(anchor_dir.0.join("state")).unwrap(), before);
        let anchor = FileResourceAnchor::open(&store, &anchor_dir.0).unwrap();
        if published {
            assert_ne!(current, initial.checkpoint);
            assert_eq!(store.outbound_claims().unwrap().len(), 1);
            assert!(store.attach_resource_anchor(anchor).is_err());
            assert!(store.outbound_claims().is_err());
        } else {
            assert_eq!(current, initial.checkpoint);
            assert!(store.outbound_claims().unwrap().is_empty());
            store.attach_resource_anchor(anchor).unwrap();
            assert_eq!(store.attached_resource_anchor_version().unwrap(), initial);
        }
    }
}

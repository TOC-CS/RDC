//! Independent malformed-snapshot invariants. These bytes are synthetic local
//! fixtures; recomputing a checksum never establishes authority or provenance.
use rdc_connect_core::pairing::*;
use sha2::{Digest, Sha256};

#[test]
fn pending_invitation_requires_its_retained_one_use_nonce_on_restore() {
    let local = PeerId([1; 32]);
    let pin = LeafPin([2; 32]);
    let epoch = ClockEpoch([3; 32]);
    let nonce = Nonce([4; 32]);
    let mut contract = PairingContract::new_with_epoch(local, pin, epoch);
    contract
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms: InvitationTerms {
                nonce,
                local_leaf_pin: pin,
                remote_peer: PeerId([5; 32]),
                remote_leaf_pin: LeafPin([6; 32]),
                target: TargetId([7; 32]),
                generation: Generation(1),
                capabilities: CapabilitySet::empty(),
                expires_at: MonotonicTime(500),
                clock_epoch: epoch,
            },
            now: MonotonicTime(1),
        }))
        .unwrap();
    let original = contract.checkpoint().unwrap();
    PairingContract::restore(&original, local, epoch, Generation(0)).unwrap();
    // The fixed format ends with nonce count/entries, optional operation and
    // recovery, then a checksum. This fixture has exactly one retained nonce.
    let start = original.len() - (1 + 32 + 8 + 1 + 1 + 32);
    assert_eq!(original[start], 1);
    assert_eq!(&original[start + 1..start + 33], &nonce.0);
    assert_eq!(&original[original.len() - 34..original.len() - 32], &[0, 0]);
    let mut missing_nonce = original[..start].to_vec();
    missing_nonce.extend_from_slice(&[0, 0, 0]);
    let checksum = Sha256::digest(&missing_nonce);
    missing_nonce.extend_from_slice(&checksum);
    assert!(
        PairingContract::restore(&missing_nonce, local, epoch, Generation(0)).is_err(),
        "a pending invitation without its replay tombstone must be invalid"
    );
}

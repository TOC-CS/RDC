//! Independent persistence and policy acceptance for the proposed FC1 API.
//!
//! Assumed public signatures from the corrective work packet:
//! - PairingContract::new_with_epoch(local, leaf_pin, clock_epoch) -> Self
//! - checkpoint(&self) -> Result<Vec<u8>, Error>
//! - PairingContract::restore(&[u8], expected_local, clock_epoch,
//!   minimum_generation) -> Result<Self, Error>
//! - pending_authority_action() -> Option<AuthorityAction> or an equivalent
//!   borrowed view of the same original action.
//!
//! Object drop/restore is a serialization test. These fixtures make no claim
//! about real file durability, cryptographic verification, or physical peers.
//! This source has not been compiled or run by its author.

use rdc_connect_core::pairing::{
    Action, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit, AdapterVerifiedTranscript,
    AuthorityAction, AuthorityRecord, AuthorityRecordDigest, Capability, CapabilitySet, ClockEpoch,
    CommitOutcome, CommitResult, DenialReason, Event, Generation, InstallAuthority, InvitationId,
    InvitationKind, InvitationTerms, LeafPin, LocalOwnerApproval, LocalOwnerDecision,
    MonotonicTime, Nonce, OfferInvitation, PairingContract, PeerId, RecoveryObservation, TargetId,
};

const LOCAL: PeerId = PeerId([1; 32]);
const REMOTE: PeerId = PeerId([2; 32]);
const LOCAL_PIN: LeafPin = LeafPin([11; 32]);
const REMOTE_PIN: LeafPin = LeafPin([12; 32]);
const TARGET: TargetId = TargetId([7; 32]);
const EPOCH: ClockEpoch = ClockEpoch([51; 32]);
const NEXT_EPOCH: ClockEpoch = ClockEpoch([52; 32]);

fn machine() -> PairingContract {
    PairingContract::new_with_epoch(LOCAL, LOCAL_PIN, EPOCH)
}

fn terms(epoch: ClockEpoch, nonce: u8, generation: u64, expires_at: u64) -> InvitationTerms {
    InvitationTerms {
        nonce: Nonce([nonce; 32]),
        local_leaf_pin: LOCAL_PIN,
        remote_peer: REMOTE,
        remote_leaf_pin: REMOTE_PIN,
        target: TARGET,
        generation: Generation(generation),
        capabilities: CapabilitySet::from_capability(Capability::SessionView),
        expires_at: MonotonicTime(expires_at),
        clock_epoch: epoch,
    }
}

fn offer(
    core: &mut PairingContract,
    kind: InvitationKind,
    terms: InvitationTerms,
    now: u64,
) -> InvitationId {
    let transition = core
        .handle(Action::Offer(OfferInvitation {
            kind,
            terms,
            now: MonotonicTime(now),
        }))
        .expect("the positive invitation fixture must be admitted");
    assert!(transition.authority_action.is_none());
    match transition.event {
        Event::InvitationOffered { invitation_id } => invitation_id,
        event => panic!("expected one offered invitation, got {event:?}"),
    }
}

fn begin_install(core: &mut PairingContract, terms: InvitationTerms, now: u64) -> InstallAuthority {
    let invitation_id = offer(core, InvitationKind::Pairing, terms, now);
    let claims = terms.transcript_claims(LOCAL);
    let digest = claims.digest();
    core.handle(Action::BindTranscript {
        invitation_id,
        transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
        now: MonotonicTime(now + 1),
    })
    .unwrap();
    core.handle(Action::RecordLocalOwnerDecision {
        invitation_id,
        decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
            invitation_id,
            digest,
            terms.capabilities,
        )),
    })
    .unwrap();
    core.handle(Action::RecordRemoteApproval {
        invitation_id,
        approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
            invitation_id,
            digest,
            terms.capabilities,
        ),
    })
    .unwrap();
    let transition = core
        .handle(Action::Commit {
            invitation_id,
            now: MonotonicTime(now + 2),
        })
        .unwrap();
    match transition.authority_action {
        Some(AuthorityAction::Install(request)) => *request,
        action => panic!("expected one original install request, got {action:?}"),
    }
}

fn report_local_record(core: &mut PairingContract, request: &InstallAuthority) {
    let transition = core
        .handle(Action::CommitResult(CommitResult {
            ticket: request.ticket,
            outcome: CommitOutcome::Applied {
                record: Box::new(request.record.clone()),
            },
        }))
        .unwrap();
    assert!(transition.authority_action.is_none());
}

fn remote_ack(request: &InstallAuthority) -> Action {
    Action::RecordRemoteCommit {
        ticket: request.ticket,
        acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
            request.ticket,
            request.record.digest(),
        ),
    }
}

fn complete_bilateral(core: &mut PairingContract, request: &InstallAuthority) {
    report_local_record(core, request);
    let transition = core.handle(remote_ack(request)).unwrap();
    assert!(transition.authority_action.is_none());
}

fn restart(
    core: PairingContract,
    epoch: ClockEpoch,
    minimum_generation: Generation,
) -> PairingContract {
    let bytes = core
        .checkpoint()
        .expect("checkpoint should encode complete non-secret state");
    drop(core);
    PairingContract::restore(&bytes, LOCAL, epoch, minimum_generation)
        .expect("an unchanged valid checkpoint must restore")
}

fn assert_view_denied(core: &PairingContract, record: &AuthorityRecord) {
    assert!(core
        .authorize(
            record.generation,
            record.remote_peer,
            record.target,
            Capability::SessionView,
        )
        .is_err());
}

#[test]
fn pending_commit_retains_original_identity_and_waits_for_exact_remote_receipt() {
    // Missing serialized pending state must not lose the original operation,
    // invent another ticket, or promote one local write to pairing success.
    let mut core = machine();
    let request = begin_install(&mut core, terms(EPOCH, 1, 1, 1_000), 10);
    let mut restored = restart(core, EPOCH, Generation(1));
    match restored.pending_authority_action() {
        Some(AuthorityAction::Install(pending)) => {
            assert_eq!(pending.ticket, request.ticket);
            assert_eq!(pending.record, request.record);
            assert_eq!(pending.expected_previous, request.expected_previous);
        }
        action => panic!("the original pending install must survive restore: {action:?}"),
    }
    assert_view_denied(&restored, &request.record);

    // This is an adapter's observation of the original local result. The
    // test does not execute or retry the pending install action.
    report_local_record(&mut restored, &request);
    assert_view_denied(&restored, &request.record);
    let mut restored = restart(restored, EPOCH, Generation(1));
    assert_view_denied(&restored, &request.record);

    let completed = restored.handle(remote_ack(&request)).unwrap();
    assert!(completed.authority_action.is_none());
    assert_eq!(restored.active_record(), Some(&request.record));
    assert_eq!(
        restored.authorize(Generation(1), REMOTE, TARGET, Capability::SessionView),
        Ok(())
    );

    // Completed remote-receipt identity must also survive a later restart.
    let mut restored = restart(restored, EPOCH, Generation(1));
    let duplicate = restored.handle(remote_ack(&request)).unwrap();
    assert!(duplicate.authority_action.is_none());
    let conflicting = restored.handle(Action::RecordRemoteCommit {
        ticket: request.ticket,
        acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
            request.ticket,
            AuthorityRecordDigest([77; 32]),
        ),
    });
    assert!(
        conflicting.is_err(),
        "a matching ticket cannot accept another record digest"
    );
    assert_eq!(restored.active_record(), Some(&request.record));
}

#[test]
fn checkpoint_cannot_restore_below_the_external_generation_floor() {
    // The outside durable authority supplies a floor; a self-consistent older
    // checkpoint must not roll back that separately retained generation.
    let mut core = machine();
    let request = begin_install(&mut core, terms(EPOCH, 2, 2, 1_000), 10);
    complete_bilateral(&mut core, &request);
    let bytes = core.checkpoint().unwrap();
    drop(core);
    assert!(PairingContract::restore(&bytes, LOCAL, EPOCH, Generation(2)).is_ok());
    assert!(
        PairingContract::restore(&bytes, LOCAL, EPOCH, Generation(3)).is_err(),
        "a stored generation 2 must not satisfy an externally required generation 3"
    );
}

#[test]
fn checkpoint_rejects_wrong_identity_corruption_truncation_and_trailing_bytes() {
    // Restore must consume one complete integrity-checked checkpoint for the
    // expected local identity, with no permissive prefix parsing.
    let mut core = machine();
    let request = begin_install(&mut core, terms(EPOCH, 3, 1, 1_000), 10);
    complete_bilateral(&mut core, &request);
    let bytes = core.checkpoint().unwrap();
    drop(core);
    assert!(PairingContract::restore(&bytes, LOCAL, EPOCH, Generation(1)).is_ok());
    assert!(PairingContract::restore(&bytes, PeerId([9; 32]), EPOCH, Generation(1)).is_err());

    let mut corrupt = bytes.clone();
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 0x40;
    assert!(PairingContract::restore(&corrupt, LOCAL, EPOCH, Generation(1)).is_err());
    for length in [0, bytes.len() / 2, bytes.len() - 1] {
        assert!(
            PairingContract::restore(&bytes[..length], LOCAL, EPOCH, Generation(1)).is_err(),
            "a checkpoint truncated to {length} bytes must be rejected"
        );
    }
    let mut trailing = bytes;
    trailing.push(0);
    assert!(PairingContract::restore(&trailing, LOCAL, EPOCH, Generation(1)).is_err());
}

#[test]
fn changing_clock_epoch_discards_old_invitations_but_preserves_enrolled_authority() {
    // An epoch change may retire clock-bound pending invitations and reset
    // time/rate accounting. It must retain the identity, grants, generation,
    // and exact enrolled record, while refusing an old epoch's invite token.
    let mut core = machine();
    let request = begin_install(&mut core, terms(EPOCH, 4, 1, 101_000), 100_000);
    complete_bilateral(&mut core, &request);
    // Check monotonic restoration while spare rate capacity remains, so a
    // full rate window cannot accidentally hide a lost clock high watermark.
    let early_bytes = core.checkpoint().unwrap();
    let mut same_clock =
        PairingContract::restore(&early_bytes, LOCAL, EPOCH, Generation(1)).unwrap();
    assert!(same_clock
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Rotation,
            terms: terms(EPOCH, 13, 2, 1_000),
            now: MonotonicTime(1),
        }))
        .is_err());
    drop(same_clock);
    let stale_terms = terms(EPOCH, 5, 2, 101_000);
    let stale_id = offer(&mut core, InvitationKind::Rotation, stale_terms, 100_010);
    // One enrollment plus seven rotation offers fill the eight-offer window.
    for nonce in 6..12 {
        offer(
            &mut core,
            InvitationKind::Rotation,
            terms(EPOCH, nonce, 2, 101_000),
            100_010 + u64::from(nonce),
        );
    }
    assert!(core
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Rotation,
            terms: terms(EPOCH, 12, 2, 101_000),
            now: MonotonicTime(100_030),
        }))
        .is_err());
    let bytes = core.checkpoint().unwrap();
    drop(core);

    // Same-epoch restoration must also retain the exhausted rate window.
    let mut same = PairingContract::restore(&bytes, LOCAL, EPOCH, Generation(1)).unwrap();
    assert!(same
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Rotation,
            terms: terms(EPOCH, 14, 2, 101_000),
            now: MonotonicTime(100_031),
        }))
        .is_err());
    drop(same);

    let mut next = PairingContract::restore(&bytes, LOCAL, NEXT_EPOCH, Generation(1)).unwrap();
    assert_eq!(next.active_record(), Some(&request.record));
    assert_eq!(next.high_watermark(), Generation(1));
    assert_eq!(next.pending_invitations(), 0);
    assert_eq!(
        next.authorize(Generation(1), REMOTE, TARGET, Capability::SessionView),
        Ok(())
    );
    assert!(next
        .handle(Action::Commit {
            invitation_id: stale_id,
            now: MonotonicTime(1),
        })
        .is_err());
    assert!(next
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Rotation,
            terms: stale_terms,
            now: MonotonicTime(2),
        }))
        .is_err());
    let next_epoch_terms = InvitationTerms {
        clock_epoch: NEXT_EPOCH,
        ..stale_terms
    };
    assert_ne!(
        next_epoch_terms.transcript_claims(LOCAL).digest(),
        stale_terms.transcript_claims(LOCAL).digest(),
        "changing the clock epoch must change the bound approval transcript"
    );
    offer(
        &mut next,
        InvitationKind::Rotation,
        terms(NEXT_EPOCH, 15, 2, 1_000),
        3,
    );
    assert_eq!(next.active_record(), Some(&request.record));
}

#[test]
fn empty_capability_selection_remains_empty_after_restore() {
    // Deserialization must never replace an intentionally empty grant set
    // with defaults or infer privileges from an enrolled identity.
    let mut core = machine();
    let selected = InvitationTerms {
        capabilities: CapabilitySet::empty(),
        ..terms(EPOCH, 16, 1, 1_000)
    };
    let request = begin_install(&mut core, selected, 10);
    complete_bilateral(&mut core, &request);
    let restored = restart(core, EPOCH, Generation(1));
    assert_eq!(restored.active_generation(), Some(Generation(1)));
    for capability in [
        Capability::SessionView,
        Capability::SessionControl,
        Capability::FileTransfer,
        Capability::Clipboard,
    ] {
        assert_eq!(
            restored.authorize(Generation(1), REMOTE, TARGET, capability),
            Err(DenialReason::CapabilityDenied)
        );
    }
}

#[test]
fn unknown_recovery_remains_denied_after_restore_and_remote_acknowledgement() {
    // Remote persistence cannot establish a local write whose outcome is
    // still unknown. Checkpoint restoration must retain that uncertainty.
    let mut core = machine();
    let request = begin_install(&mut core, terms(EPOCH, 17, 1, 1_000), 10);
    core.handle(Action::CommitResult(CommitResult {
        ticket: request.ticket,
        outcome: CommitOutcome::Uncertain,
    }))
    .unwrap();
    let mut restored = restart(core, EPOCH, Generation(1));
    assert!(restored.is_recovery_required());
    assert_view_denied(&restored, &request.record);

    // It is safe to retain or reject the remote evidence while local state
    // is unknown. Either policy must keep authority disabled and emit no retry.
    if let Ok(remote) = restored.handle(remote_ack(&request)) {
        assert!(remote.authority_action.is_none());
    }
    assert_view_denied(&restored, &request.record);
    let unknown = restored
        .handle(Action::Recover {
            ticket: request.ticket,
            observation: RecoveryObservation::Unknown,
        })
        .unwrap();
    assert!(unknown.authority_action.is_none());
    assert!(restored.is_recovery_required());
    assert_view_denied(&restored, &request.record);
}

#[test]
fn invitation_ttl_is_bounded_in_milliseconds_at_the_exact_policy_boundary() {
    // The reviewed policy permits at most 300000 ms. Nonpositive lifetimes
    // and one millisecond beyond the limit must fail before approval.
    let mut valid = machine();
    offer(
        &mut valid,
        InvitationKind::Pairing,
        terms(EPOCH, 18, 1, 300_010),
        10,
    );
    for expires_at in [10, 300_011] {
        let mut invalid = machine();
        assert!(
            invalid
                .handle(Action::Offer(OfferInvitation {
                    kind: InvitationKind::Pairing,
                    terms: terms(EPOCH, 19, 1, expires_at),
                    now: MonotonicTime(10),
                }))
                .is_err(),
            "invalid expiry {expires_at} must not be admitted at 10 ms"
        );
        assert_eq!(invalid.pending_invitations(), 0);
    }
}

#[test]
fn cancellation_does_not_bypass_the_eight_offer_per_minute_policy() {
    // Cancelling frees pending capacity but must not reset rate accounting.
    // The next window begins at the exact 60000 ms boundary.
    let mut core = machine();
    for index in 0..8_u8 {
        let invitation_id = offer(
            &mut core,
            InvitationKind::Pairing,
            terms(EPOCH, 30 + index, 1, 300_100),
            100 + u64::from(index),
        );
        core.handle(Action::CancelInvitation { invitation_id })
            .unwrap();
    }
    assert_eq!(core.pending_invitations(), 0);
    assert!(core
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms: terms(EPOCH, 38, 1, 300_100),
            now: MonotonicTime(60_099),
        }))
        .is_err());
    offer(
        &mut core,
        InvitationKind::Pairing,
        terms(EPOCH, 39, 1, 300_100),
        60_100,
    );
}

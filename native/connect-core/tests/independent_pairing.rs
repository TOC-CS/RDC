//! Independent FC1 acceptance tests, corrective API fixture revision 2.
//!
//! These exercise the public state-machine boundary only. The adapter inputs
//! below model already authenticated facts. They provide no evidence of real
//! cryptography, OS-backed identity, persistent storage, or physical pairing.
//!
//! The original Ergo module SHA-256 is:
//! 999f9fe5e44edf84adc54a7836a97c5a580aed52f1c0143168eb98e47b7a7145
//!
//! Use this file as tests/independent_pairing.rs after exposing the candidate
//! as rdc_connect_core::pairing. For a standalone harness, replace the import
//! below with:
//!   #[path = "pairing.ergo.rs"] mod pairing;
//!   use pairing::{ ...same public imports... };
//!
//! The primary session reproduced the six original regressions. This revision
//! only adapts positive setup to the proposed clock-epoch and bilateral-commit
//! APIs. This revision has not been compiled or executed.

use rdc_connect_core::pairing::{
    Action, AdapterVerifiedContinuity, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, AuthorityRecord, Capability, CapabilitySet,
    ClockEpoch, CommitOutcome, CommitResult, ContinuityClaims, DenialReason, Error, Event,
    Generation, InstallAuthority, InvitationId, InvitationKind, InvitationTerms, LeafPin,
    LocalOwnerApproval, LocalOwnerDecision, MonotonicTime, Nonce, OfferInvitation, OperationTicket,
    PairingContract, PeerId, RecoveryObservation, RevokeOutcome, RevokeResult, TargetId,
    TranscriptClaims,
};

const LOCAL: PeerId = PeerId([1; 32]);
const REMOTE: PeerId = PeerId([2; 32]);
const LOCAL_PIN: LeafPin = LeafPin([11; 32]);
const REMOTE_PIN: LeafPin = LeafPin([12; 32]);
const TARGET: TargetId = TargetId([7; 32]);

fn machine() -> PairingContract {
    PairingContract::new(LOCAL, LOCAL_PIN)
}

fn terms(nonce: u8, generation: u64) -> InvitationTerms {
    InvitationTerms {
        nonce: Nonce([nonce; 32]),
        local_leaf_pin: LOCAL_PIN,
        remote_peer: REMOTE,
        remote_leaf_pin: REMOTE_PIN,
        target: TARGET,
        generation: Generation(generation),
        capabilities: CapabilitySet::from_capability(Capability::SessionView),
        expires_at: MonotonicTime(1_000),
        clock_epoch: ClockEpoch([0; 32]),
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
        .expect("the positive invitation fixture must be accepted");
    assert!(transition.authority_action.is_none());
    match transition.event {
        Event::InvitationOffered { invitation_id } => invitation_id,
        event => panic!("expected a pending invitation, got {event:?}"),
    }
}

fn bind(
    core: &mut PairingContract,
    local: PeerId,
    invitation_id: InvitationId,
    terms: InvitationTerms,
    now: u64,
) {
    let claims = terms.transcript_claims(local);
    let digest = claims.digest();
    core.handle(Action::BindTranscript {
        invitation_id,
        transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
        now: MonotonicTime(now),
    })
    .expect("a matching authenticated transcript must bind");
}

fn approve_both(
    core: &mut PairingContract,
    local: PeerId,
    invitation_id: InvitationId,
    terms: InvitationTerms,
) {
    let digest = terms.transcript_claims(local).digest();
    core.handle(Action::RecordLocalOwnerDecision {
        invitation_id,
        decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
            invitation_id,
            digest,
            terms.capabilities,
        )),
    })
    .expect("the exact explicit local-owner fixture must be accepted");
    core.handle(Action::RecordRemoteApproval {
        invitation_id,
        approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
            invitation_id,
            digest,
            terms.capabilities,
        ),
    })
    .expect("the exact authenticated remote-owner fixture must be accepted");
}

fn approved_invitation(
    core: &mut PairingContract,
    local: PeerId,
    kind: InvitationKind,
    terms: InvitationTerms,
    now: u64,
) -> InvitationId {
    let invitation_id = offer(core, kind, terms, now);
    bind(core, local, invitation_id, terms, now + 1);
    approve_both(core, local, invitation_id, terms);
    invitation_id
}

fn install_request(
    core: &mut PairingContract,
    invitation_id: InvitationId,
    now: u64,
) -> InstallAuthority {
    let transition = core
        .handle(Action::Commit {
            invitation_id,
            now: MonotonicTime(now),
        })
        .expect("the positive commit fixture must issue a durable request");
    match transition.authority_action {
        Some(AuthorityAction::Install(request)) => *request,
        action => panic!("expected one install request, got {action:?}"),
    }
}

fn apply_local_receipt(core: &mut PairingContract, request: &InstallAuthority) {
    core.handle(Action::CommitResult(CommitResult {
        ticket: request.ticket,
        outcome: CommitOutcome::Applied {
            record: Box::new(request.record.clone()),
        },
    }))
    .expect("the fixture reports an exact local durable record");
}

fn complete_bilateral(core: &mut PairingContract, request: &InstallAuthority) {
    apply_local_receipt(core, request);
    let completed = core
        .handle(Action::RecordRemoteCommit {
            ticket: request.ticket,
            acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                request.ticket,
                request.record.digest(),
            ),
        })
        .expect("the positive fixture supplies exact remote durable enrollment evidence");
    assert!(completed.authority_action.is_none());
}

fn enrolled(core: &mut PairingContract, terms: InvitationTerms, now: u64) -> AuthorityRecord {
    let invitation_id = approved_invitation(core, LOCAL, InvitationKind::Pairing, terms, now);
    let request = install_request(core, invitation_id, now + 2);
    complete_bilateral(core, &request);
    request.record
}

fn approved_rotation(
    core: &mut PairingContract,
    previous: &AuthorityRecord,
    next: InvitationTerms,
    now: u64,
) -> InvitationId {
    let invitation_id = approved_invitation(core, LOCAL, InvitationKind::Rotation, next, now);
    let claims = ContinuityClaims {
        old_generation: previous.generation,
        new_generation: next.generation,
        local_peer: LOCAL,
        remote_peer: previous.remote_peer,
        old_local_leaf_pin: previous.local_leaf_pin,
        new_local_leaf_pin: next.local_leaf_pin,
        old_remote_leaf_pin: previous.remote_leaf_pin,
        new_remote_leaf_pin: next.remote_leaf_pin,
        target: next.target,
        transcript_digest: next.transcript_claims(LOCAL).digest(),
    };
    core.handle(Action::BindContinuity {
        invitation_id,
        continuity: AdapterVerifiedContinuity::from_trusted_adapter(claims, [99; 32]),
    })
    .expect("the continuity fixture exactly names the current old authority");
    invitation_id
}

fn view_is_denied(core: &PairingContract, record: &AuthorityRecord) -> bool {
    core.authorize(
        record.generation,
        record.remote_peer,
        record.target,
        Capability::SessionView,
    )
    .is_err()
}

#[test]
fn expired_consumed_nonce_cannot_be_resurrected_by_clock_rollback() {
    // Break detected: pruning a live replay tombstone followed by accepting
    // an earlier time can make the exact original invitation usable again.
    let mut core = machine();
    let original = InvitationTerms {
        expires_at: MonotonicTime(40),
        ..terms(1, 1)
    };
    let invitation_id = offer(&mut core, InvitationKind::Pairing, original, 10);
    core.handle(Action::CancelInvitation { invitation_id })
        .unwrap();

    // This accepted action establishes that the clock reached the original
    // expiry. Its independent nonce keeps the normal capacity path open.
    offer(&mut core, InvitationKind::Pairing, terms(2, 1), 40);
    let replay = core.handle(Action::Offer(OfferInvitation {
        kind: InvitationKind::Pairing,
        terms: original,
        now: MonotonicTime(39),
    }));

    assert!(
        replay.is_err(),
        "a clock rollback must not resurrect the exact expired invitation: {replay:?}"
    );
    assert!(core.active_record().is_none());
}

#[test]
fn owner_denial_after_approval_prevents_the_pending_commit() {
    // Break detected: treating an earlier approval as irrevocable while the
    // invitation still has no durable commit lets a later denial be ignored.
    let mut core = machine();
    let selected = terms(3, 1);
    let invitation_id =
        approved_invitation(&mut core, LOCAL, InvitationKind::Pairing, selected, 10);
    let denial = core.handle(Action::RecordLocalOwnerDecision {
        invitation_id,
        decision: LocalOwnerDecision::Deny {
            transcript_digest: selected.transcript_claims(LOCAL).digest(),
        },
    });
    let commit = core.handle(Action::Commit {
        invitation_id,
        now: MonotonicTime(12),
    });

    assert!(
        commit.is_err(),
        "owner denial must retire the pending approval; denial={denial:?}, commit={commit:?}"
    );
}

#[test]
fn explicit_cancel_after_bilateral_approval_blocks_commit_and_replay() {
    // Preservation case: cancelling an already approved invitation must
    // leave no usable approval and must retain its one-use nonce tombstone.
    let mut core = machine();
    let selected = terms(4, 1);
    let invitation_id =
        approved_invitation(&mut core, LOCAL, InvitationKind::Pairing, selected, 10);
    let cancel = core
        .handle(Action::CancelInvitation { invitation_id })
        .unwrap();
    assert!(cancel.authority_action.is_none());
    assert!(core
        .handle(Action::Commit {
            invitation_id,
            now: MonotonicTime(12),
        })
        .is_err());
    assert!(core
        .handle(Action::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms: selected,
            now: MonotonicTime(13),
        }))
        .is_err());
    assert!(core.active_record().is_none());
}

#[test]
fn continuity_approved_for_an_old_record_cannot_skip_an_intervening_rotation() {
    // Break detected: checking continuity only when it is first attached,
    // then installing it against a different current authority at commit.
    let mut core = machine();
    let first = enrolled(&mut core, terms(5, 1), 1);
    let later = InvitationTerms {
        local_leaf_pin: LeafPin([31; 32]),
        remote_leaf_pin: LeafPin([32; 32]),
        ..terms(6, 3)
    };
    let stale_invitation = approved_rotation(&mut core, &first, later, 10);
    let intermediate = InvitationTerms {
        local_leaf_pin: LeafPin([21; 32]),
        remote_leaf_pin: LeafPin([22; 32]),
        ..terms(7, 2)
    };
    let intermediate_id = approved_rotation(&mut core, &first, intermediate, 20);
    let intermediate_install = install_request(&mut core, intermediate_id, 22);
    complete_bilateral(&mut core, &intermediate_install);

    let stale = core.handle(Action::Commit {
        invitation_id: stale_invitation,
        now: MonotonicTime(23),
    });
    assert!(
        stale.is_err(),
        "generation-1 continuity cannot authorize replacement of generation 2: {stale:?}"
    );
}

#[test]
fn rotation_approval_from_a_revoked_peer_cannot_replace_a_newly_enrolled_peer() {
    // Break detected: preserving old approved rotations across revocation
    // can restore the revoked peer after a different peer is enrolled.
    let mut core = machine();
    let first = enrolled(&mut core, terms(8, 1), 1);
    let stale_rotation = InvitationTerms {
        local_leaf_pin: LeafPin([41; 32]),
        remote_leaf_pin: LeafPin([42; 32]),
        ..terms(9, 3)
    };
    let stale_id = approved_rotation(&mut core, &first, stale_rotation, 10);
    let revoke = core
        .handle(Action::Revoke {
            generation: first.generation,
        })
        .unwrap();
    let ticket = match revoke.authority_action {
        Some(AuthorityAction::Revoke(request)) => request.ticket,
        action => panic!("expected durable revocation, got {action:?}"),
    };
    core.handle(Action::RevokeResult(RevokeResult {
        ticket,
        outcome: RevokeOutcome::Applied,
    }))
    .unwrap();
    assert!(view_is_denied(&core, &first));

    let replacement = InvitationTerms {
        remote_peer: PeerId([3; 32]),
        remote_leaf_pin: LeafPin([51; 32]),
        ..terms(10, 2)
    };
    let replacement_record = enrolled(&mut core, replacement, 20);
    assert_eq!(replacement_record.remote_peer, PeerId([3; 32]));

    let stale = core.handle(Action::Commit {
        invitation_id: stale_id,
        now: MonotonicTime(23),
    });
    assert!(
        stale.is_err(),
        "revoked peer approval must not install over a different enrolled peer: {stale:?}"
    );
}

#[test]
fn uncertain_rotation_does_not_restore_old_pins_without_owner_reapproval() {
    // Break detected: interpreting observation of the old durable record as
    // permission to re-enable old pins after a rotation was already begun.
    let mut core = machine();
    let first = enrolled(&mut core, terms(11, 1), 1);
    let next = InvitationTerms {
        local_leaf_pin: LeafPin([61; 32]),
        remote_leaf_pin: LeafPin([62; 32]),
        ..terms(12, 2)
    };
    let invitation_id = approved_rotation(&mut core, &first, next, 10);
    let request = install_request(&mut core, invitation_id, 12);
    core.handle(Action::CommitResult(CommitResult {
        ticket: request.ticket,
        outcome: CommitOutcome::Uncertain,
    }))
    .unwrap();
    let recovery = core
        .handle(Action::Recover {
            ticket: request.ticket,
            observation: RecoveryObservation::Current(Some(Box::new(first.clone()))),
        })
        .unwrap();

    assert!(recovery.authority_action.is_none());
    assert!(
        view_is_denied(&core, &first),
        "observing an old pin is no owner authorization to restore it: {recovery:?}"
    );
}

#[test]
fn unknown_or_mismatched_recovery_never_retries_or_unlocks_authority() {
    // Preservation case: wrong operation IDs, unknown persistence, and an
    // observed different target must retain denial and emit no new install.
    let mut core = machine();
    let selected = terms(13, 1);
    let invitation_id =
        approved_invitation(&mut core, LOCAL, InvitationKind::Pairing, selected, 10);
    let request = install_request(&mut core, invitation_id, 12);
    let uncertain = core
        .handle(Action::CommitResult(CommitResult {
            ticket: request.ticket,
            outcome: CommitOutcome::Uncertain,
        }))
        .unwrap();
    assert!(uncertain.authority_action.is_none());
    assert!(view_is_denied(&core, &request.record));

    assert!(core
        .handle(Action::Recover {
            ticket: OperationTicket(request.ticket.0 + 1),
            observation: RecoveryObservation::Current(Some(Box::new(request.record.clone()))),
        })
        .is_err());
    assert!(core.is_recovery_required());
    assert!(view_is_denied(&core, &request.record));

    let unknown = core
        .handle(Action::Recover {
            ticket: request.ticket,
            observation: RecoveryObservation::Unknown,
        })
        .unwrap();
    assert!(unknown.authority_action.is_none());
    assert!(core.is_recovery_required());

    let mut wrong_target = request.record.clone();
    wrong_target.target = TargetId([88; 32]);
    let mismatch = core
        .handle(Action::Recover {
            ticket: request.ticket,
            observation: RecoveryObservation::Current(Some(Box::new(wrong_target))),
        })
        .unwrap();
    assert!(mismatch.authority_action.is_none());
    assert!(core.is_recovery_required());
    assert!(view_is_denied(&core, &request.record));
}

#[test]
fn one_local_commit_cannot_complete_pairing_while_remote_commit_is_uncertain() {
    // Expected RED at the original API: a remote owner's approval precedes
    // durable enrollment and cannot serve as a remote durable commit receipt.
    let mut left = machine();
    let mut right = PairingContract::new(REMOTE, REMOTE_PIN);
    let left_terms = terms(14, 1);
    let right_terms = InvitationTerms {
        local_leaf_pin: REMOTE_PIN,
        remote_peer: LOCAL,
        remote_leaf_pin: LOCAL_PIN,
        ..left_terms
    };
    let left_id = approved_invitation(&mut left, LOCAL, InvitationKind::Pairing, left_terms, 10);
    let right_id =
        approved_invitation(&mut right, REMOTE, InvitationKind::Pairing, right_terms, 10);
    let left_install = install_request(&mut left, left_id, 12);
    let right_install = install_request(&mut right, right_id, 12);
    apply_local_receipt(&mut left, &left_install);
    right
        .handle(Action::CommitResult(CommitResult {
            ticket: right_install.ticket,
            outcome: CommitOutcome::Uncertain,
        }))
        .unwrap();

    assert!(view_is_denied(&right, &right_install.record));
    assert!(
        view_is_denied(&left, &left_install.record),
        "a single local receipt cannot grant authority before bilateral durable enrollment"
    );
}

#[test]
fn explicit_empty_capabilities_never_inherit_control_or_other_grants() {
    // Preservation case: a fully approved enrollment with no capabilities
    // must not obtain privileges from transport success or default values.
    let mut core = machine();
    let record = enrolled(
        &mut core,
        InvitationTerms {
            capabilities: CapabilitySet::empty(),
            ..terms(15, 1)
        },
        10,
    );
    for capability in [
        Capability::SessionView,
        Capability::SessionControl,
        Capability::FileTransfer,
        Capability::Clipboard,
    ] {
        assert_eq!(
            core.authorize(
                record.generation,
                record.remote_peer,
                record.target,
                capability
            ),
            Err(DenialReason::CapabilityDenied),
            "explicit empty grants must deny {capability:?}"
        );
    }
}

#[test]
fn every_authority_relevant_transcript_field_distinguishes_a_different_attempt() {
    // Each deliberate mutation must change the digest and be refused when
    // offered as the transcript of the original invitation. The oracle is
    // that a changed authority claim cannot retain the original approval.
    let selected = terms(16, 1);
    let original = selected.transcript_claims(LOCAL);
    let original_digest = original.digest();
    let mutations: [(&str, TranscriptClaims); 9] = [
        (
            "local peer",
            TranscriptClaims {
                local_peer: PeerId([91; 32]),
                ..original.clone()
            },
        ),
        (
            "remote peer",
            TranscriptClaims {
                remote_peer: PeerId([92; 32]),
                ..original.clone()
            },
        ),
        (
            "local pin",
            TranscriptClaims {
                local_leaf_pin: LeafPin([93; 32]),
                ..original.clone()
            },
        ),
        (
            "remote pin",
            TranscriptClaims {
                remote_leaf_pin: LeafPin([94; 32]),
                ..original.clone()
            },
        ),
        (
            "target",
            TranscriptClaims {
                target: TargetId([95; 32]),
                ..original.clone()
            },
        ),
        (
            "generation",
            TranscriptClaims {
                generation: Generation(2),
                ..original.clone()
            },
        ),
        (
            "nonce",
            TranscriptClaims {
                nonce: Nonce([96; 32]),
                ..original.clone()
            },
        ),
        (
            "expiry",
            TranscriptClaims {
                expires_at: MonotonicTime(999),
                ..original.clone()
            },
        ),
        (
            "capabilities",
            TranscriptClaims {
                capabilities: CapabilitySet::from_capability(Capability::SessionControl),
                ..original.clone()
            },
        ),
    ];
    for (field, changed) in mutations {
        assert_ne!(changed.digest(), original_digest, "digest omitted {field}");
        let mut core = machine();
        let invitation_id = offer(&mut core, InvitationKind::Pairing, selected, 10);
        assert!(
            core.handle(Action::BindTranscript {
                invitation_id,
                transcript: AdapterVerifiedTranscript::from_trusted_adapter(
                    changed,
                    original_digest
                ),
                now: MonotonicTime(11),
            })
            .is_err(),
            "a changed {field} must not bind to the original invitation"
        );
        assert!(core.active_record().is_none());
    }
}

#[test]
fn approved_invitation_cannot_commit_at_its_exact_expiry() {
    // Preservation case: equality at expiry must reject even when every
    // approval was completed before the expiry boundary.
    let mut core = machine();
    let selected = InvitationTerms {
        expires_at: MonotonicTime(20),
        ..terms(17, 1)
    };
    let invitation_id =
        approved_invitation(&mut core, LOCAL, InvitationKind::Pairing, selected, 10);
    assert_eq!(
        core.handle(Action::Commit {
            invitation_id,
            now: MonotonicTime(20),
        }),
        Err(Error::InvitationExpired)
    );
    assert!(core.active_record().is_none());
    assert!(!core.has_operation_in_flight());
}

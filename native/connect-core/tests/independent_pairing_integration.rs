//! Independent synthetic authority integration checks. Typed adapter inputs in
//! these fixtures do not establish cryptographic or durable authentication.
use rdc_connect_core::pairing::{
    self, Action as PairingAction, AdapterVerifiedRemoteApproval, AdapterVerifiedRemoteCommit,
    AdapterVerifiedTranscript, AuthorityAction, Capability as PairingCapability, CapabilitySet,
    ClockEpoch, CommitOutcome, CommitResult, Generation, InstallAuthority, InvitationId,
    InvitationKind, InvitationTerms, LeafPin, LocalOwnerApproval, LocalOwnerDecision,
    MonotonicTime, Nonce, OfferInvitation, OperationTicket, PairingContract, RecoveryObservation,
    RevokeOutcome, RevokeResult, TargetId,
};
use rdc_connect_core::{Action, Capability, Core, Outcome, Request, Session, Start, PROTOCOL};
use std::collections::BTreeMap;

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const C: [u8; 32] = [3; 32];
const LOCAL_PIN: LeafPin = LeafPin([11; 32]);
const REMOTE_PIN: LeafPin = LeafPin([12; 32]);

fn epoch() -> ClockEpoch {
    PairingContract::new(pairing::PeerId(A), LOCAL_PIN).clock_epoch()
}

fn capabilities(values: &[PairingCapability]) -> CapabilitySet {
    let mut set = CapabilitySet::empty();
    for value in values {
        set.insert(*value);
    }
    set
}

fn terms(peer: [u8; 32], generation: u64, nonce: u8, caps: CapabilitySet) -> InvitationTerms {
    InvitationTerms {
        nonce: Nonce([nonce; 32]),
        local_leaf_pin: LOCAL_PIN,
        remote_peer: pairing::PeerId(peer),
        remote_leaf_pin: REMOTE_PIN,
        target: TargetId(A),
        generation: Generation(generation),
        capabilities: caps,
        expires_at: MonotonicTime(100),
        clock_epoch: epoch(),
    }
}

fn prepare(core: &mut Core, peer: [u8; 32], terms: InvitationTerms) -> InvitationId {
    let invitation_id = terms.invitation_id(pairing::PeerId(A));
    let claims = terms.transcript_claims(pairing::PeerId(A));
    let digest = claims.digest();
    let selected = terms.capabilities;
    let offered_at = terms.generation.0 * 10;
    core.pairing_handle(
        peer,
        PairingAction::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms,
            now: MonotonicTime(offered_at),
        }),
    )
    .unwrap();
    core.pairing_handle(
        peer,
        PairingAction::BindTranscript {
            invitation_id,
            transcript: AdapterVerifiedTranscript::from_trusted_adapter(claims, digest),
            now: MonotonicTime(offered_at + 1),
        },
    )
    .unwrap();
    core.pairing_handle(
        peer,
        PairingAction::RecordLocalOwnerDecision {
            invitation_id,
            decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
                invitation_id,
                digest,
                selected,
            )),
        },
    )
    .unwrap();
    core.pairing_handle(
        peer,
        PairingAction::RecordRemoteApproval {
            invitation_id,
            approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
                invitation_id,
                digest,
                selected,
            ),
        },
    )
    .unwrap();
    invitation_id
}

fn local_commit(core: &mut Core, peer: [u8; 32], terms: InvitationTerms) -> InstallAuthority {
    let committed_at = MonotonicTime(terms.generation.0 * 10 + 2);
    let invitation_id = prepare(core, peer, terms);
    let progress = core
        .pairing_handle(
            peer,
            PairingAction::Commit {
                invitation_id,
                now: committed_at,
            },
        )
        .unwrap();
    assert!(progress.transition.authority_action.is_none());
    match progress.local_change {
        Some(AuthorityAction::Install(install)) => *install,
        other => panic!("expected a planned local installation: {other:?}"),
    }
}

fn acknowledge(core: &mut Core, peer: [u8; 32], install: &InstallAuthority) {
    let progress = core
        .pairing_handle(
            peer,
            PairingAction::RecordRemoteCommit {
                ticket: install.ticket,
                acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                    install.ticket,
                    install.record.digest(),
                ),
            },
        )
        .unwrap();
    assert!(progress.local_change.is_none());
}

fn pair(core: &mut Core, peer: [u8; 32], generation: u64, nonce: u8) -> Session {
    let install = local_commit(
        core,
        peer,
        terms(
            peer,
            generation,
            nonce,
            capabilities(&[
                PairingCapability::ReadFixture,
                PairingCapability::WriteFixture,
            ]),
        ),
    );
    acknowledge(core, peer, &install);
    core.open_paired(peer, Generation(generation), REMOTE_PIN, PROTOCOL)
        .unwrap()
}

fn request(id: u8, action: Action) -> Request {
    Request {
        id: [id; 16],
        digest: [id; 32],
        action,
    }
}

fn execute(core: &mut Core, session: Session, request: Request) -> Outcome {
    match core.begin(session, request) {
        Start::Dispatch(dispatch) => core.complete(dispatch),
        Start::Known(outcome) => outcome,
    }
}

#[test]
fn legacy_migration_retires_sessions_and_reservations_without_losing_receipts() {
    let mut core = Core::new(A, 16);
    assert!(core.enroll(B));
    assert!(core.grant(B, Capability::WriteFixture));
    let old = core.open_authenticated(B, PROTOCOL).unwrap();
    let done = request(1, Action::Write(7));
    assert_eq!(execute(&mut core, old, done), Outcome::Value(7));
    let pending = request(2, Action::Write(99));
    let reservation = match core.begin(old, pending) {
        Start::Dispatch(dispatch) => dispatch,
        other => panic!("expected reservation: {other:?}"),
    };

    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    assert!(!core.grant(B, Capability::ReadFixture));
    assert!(!core.revoke(B, Capability::WriteFixture));
    assert_eq!(core.open_authenticated(B, PROTOCOL), Err(Outcome::Denied));
    assert_eq!(core.recover(old, done.id), Outcome::Closed);
    assert_eq!(core.complete(reservation), Outcome::Uncertain);
    assert!(core.configure_pairing(B, LOCAL_PIN, epoch()).is_err());

    let paired = pair(&mut core, B, 1, 21);
    assert_eq!(core.recover(paired, done.id), Outcome::Value(7));
    assert_eq!(core.recover(paired, pending.id), Outcome::Denied);
    assert_eq!(execute(&mut core, paired, pending), Outcome::Denied);
    assert_eq!(core.value(), 7);
}

#[test]
fn local_application_cannot_open_until_exact_remote_commit_and_pin_match() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    let install = local_commit(
        &mut core,
        B,
        terms(B, 1, 22, capabilities(&[PairingCapability::ReadFixture])),
    );
    assert_eq!(
        core.open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL),
        Err(Outcome::Denied)
    );
    acknowledge(&mut core, B, &install);
    assert_eq!(
        core.open_paired(B, Generation(1), LeafPin([99; 32]), PROTOCOL),
        Err(Outcome::Denied)
    );
    assert_eq!(
        core.open_paired(B, Generation(2), REMOTE_PIN, PROTOCOL),
        Err(Outcome::Denied)
    );
    let session = core
        .open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL)
        .unwrap();
    assert_eq!(
        execute(&mut core, session, request(3, Action::Read)),
        Outcome::Value(0)
    );
    assert_eq!(
        execute(&mut core, session, request(4, Action::Write(9))),
        Outcome::Denied
    );
}

#[test]
fn wrong_peer_target_and_real_control_capabilities_cannot_enter_fixture_authority() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    let before = core.pairing_state(B).unwrap().checkpoint().unwrap();
    let mut invalid = vec![terms(C, 1, 23, CapabilitySet::empty())];
    let mut wrong_target = terms(B, 1, 24, CapabilitySet::empty());
    wrong_target.target = TargetId(C);
    invalid.push(wrong_target);
    for capability in [
        PairingCapability::SessionView,
        PairingCapability::SessionControl,
        PairingCapability::FileTransfer,
        PairingCapability::Clipboard,
    ] {
        invalid.push(terms(B, 1, 25, capabilities(&[capability])));
    }
    for terms in invalid {
        assert!(core
            .pairing_handle(
                B,
                PairingAction::Offer(OfferInvitation {
                    kind: InvitationKind::Pairing,
                    terms,
                    now: MonotonicTime(1),
                }),
            )
            .is_err());
        assert_eq!(core.pairing_state(B).unwrap().checkpoint().unwrap(), before);
    }
}

#[test]
fn external_storage_results_cannot_change_adapter_authority() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    let install = local_commit(&mut core, B, terms(B, 1, 26, CapabilitySet::empty()));
    let before = core.pairing_state(B).unwrap().checkpoint().unwrap();
    for action in [
        PairingAction::CommitResult(CommitResult {
            ticket: install.ticket,
            outcome: CommitOutcome::Applied {
                record: Box::new(install.record.clone()),
            },
        }),
        PairingAction::RevokeResult(RevokeResult {
            ticket: OperationTicket(99),
            outcome: RevokeOutcome::Applied,
        }),
        PairingAction::Recover {
            ticket: install.ticket,
            observation: RecoveryObservation::Current(Some(Box::new(install.record))),
        },
    ] {
        assert!(core.pairing_handle(B, action).is_err());
        assert_eq!(core.pairing_state(B).unwrap().checkpoint().unwrap(), before);
    }
}

#[test]
fn revocation_prevents_old_dispatch_revival_after_new_pairing() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    let old = pair(&mut core, B, 1, 27);
    let pending = request(5, Action::Write(55));
    let dispatch = match core.begin(old, pending) {
        Start::Dispatch(dispatch) => dispatch,
        other => panic!("expected reservation: {other:?}"),
    };
    let progress = core
        .pairing_handle(
            B,
            PairingAction::Revoke {
                generation: Generation(1),
            },
        )
        .unwrap();
    assert!(matches!(
        progress.local_change,
        Some(AuthorityAction::Revoke(_))
    ));
    assert_eq!(core.complete(dispatch), Outcome::Uncertain);
    assert_eq!(core.recover(old, pending.id), Outcome::Closed);
    let current = pair(&mut core, B, 2, 28);
    assert_eq!(core.recover(current, pending.id), Outcome::Denied);
    assert_eq!(execute(&mut core, current, pending), Outcome::Denied);
    assert_eq!(core.value(), 0);
}

#[test]
fn peer_revocation_does_not_retire_another_peers_session_or_reservation() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    core.configure_pairing(C, LOCAL_PIN, epoch()).unwrap();
    let b = pair(&mut core, B, 1, 29);
    let c = pair(&mut core, C, 1, 30);
    let reservation = match core.begin(c, request(6, Action::Write(66))) {
        Start::Dispatch(dispatch) => dispatch,
        other => panic!("expected reservation: {other:?}"),
    };
    core.pairing_handle(
        B,
        PairingAction::Revoke {
            generation: Generation(1),
        },
    )
    .unwrap();
    assert_eq!(core.recover(b, [6; 16]), Outcome::Closed);
    assert_eq!(core.complete(reservation), Outcome::Value(66));
}

#[test]
fn incomplete_resume_fails_closed_then_complete_resume_preserves_original_receipts() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    core.configure_pairing(C, LOCAL_PIN, epoch()).unwrap();
    let b = pair(&mut core, B, 1, 31);
    let _c = pair(&mut core, C, 1, 32);
    let done = request(7, Action::Write(77));
    let pending = request(8, Action::Write(88));
    assert_eq!(execute(&mut core, b, done), Outcome::Value(77));
    assert!(matches!(core.begin(b, pending), Start::Dispatch(_)));
    let before_b = core.pairing_state(B).unwrap().checkpoint().unwrap();
    let before_c = core.pairing_state(C).unwrap().checkpoint().unwrap();

    let mut floors = BTreeMap::from([(B, Generation(1))]);
    assert!(core.resume_pairing(epoch(), &floors).is_err());
    assert_eq!(core.recover(b, done.id), Outcome::Closed);
    assert_eq!(
        core.open_paired(C, Generation(1), REMOTE_PIN, PROTOCOL),
        Err(Outcome::Denied)
    );
    assert_eq!(
        core.pairing_state(B).unwrap().checkpoint().unwrap(),
        before_b
    );
    assert_eq!(
        core.pairing_state(C).unwrap().checkpoint().unwrap(),
        before_c
    );

    floors.insert(C, Generation(1));
    core.resume_pairing(epoch(), &floors).unwrap();
    let current = core
        .open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL)
        .unwrap();
    assert_eq!(core.recover(current, done.id), Outcome::Value(77));
    assert_eq!(core.recover(current, pending.id), Outcome::Uncertain);
    assert_eq!(execute(&mut core, current, pending), Outcome::Uncertain);
    assert_eq!(core.value(), 77);
}

#[test]
fn expired_commit_observation_prevents_clock_rollback_and_nonce_reoffer() {
    let mut core = Core::new(A, 16);
    core.configure_pairing(B, LOCAL_PIN, epoch()).unwrap();
    let approved = terms(
        B,
        1,
        33,
        capabilities(&[
            PairingCapability::ReadFixture,
            PairingCapability::WriteFixture,
        ]),
    );
    // The shared positive helper offers at 10 and binds at 11. Keep the exact
    // approved terms for the later attempt to replay this expired nonce.
    let invitation_id = prepare(&mut core, B, approved);
    assert!(core
        .pairing_handle(
            B,
            PairingAction::Commit {
                invitation_id,
                now: MonotonicTime(100),
            },
        )
        .is_err());

    let rollback = core.pairing_handle(
        B,
        PairingAction::Commit {
            invitation_id,
            now: MonotonicTime(12),
        },
    );
    let reoffer = core.pairing_handle(
        B,
        PairingAction::Offer(OfferInvitation {
            kind: InvitationKind::Pairing,
            terms: approved,
            now: MonotonicTime(99),
        }),
    );
    let state = core.pairing_state(B).unwrap();
    let no_active_authority = state.active_record().is_none();
    let no_local_grant = state.local_committed_record().is_none();
    assert_eq!(
        (
            rollback.is_err(),
            reoffer.is_err(),
            no_active_authority,
            no_local_grant,
            core.open_paired(B, Generation(1), REMOTE_PIN, PROTOCOL),
            core.value(),
        ),
        (true, true, true, true, Err(Outcome::Denied), 0),
        "an observed expiry must not be undone by discarding rejected state",
    );
}

//! Synthetic fixture authority integration using the existing Core store.
//!
//! Authentication, owner confirmation, continuity verification, and verification
//! of a remote durable acknowledgment remain trusted adapter responsibilities.
//! These methods only plan changes in memory. An enclosing DurableCore
//! transaction must publish the complete snapshot before reporting local
//! durability or exposing a resulting authority acknowledgment.

#![forbid(unsafe_code)]

use crate::pairing::{
    self, Action, AuthorityAction, AuthorityRecord, Capability as PairingCapability, CapabilitySet,
    ClockEpoch, CommitOutcome, CommitResult, Error, Generation, LeafPin, PairingContract,
    RevokeOutcome, RevokeResult, TargetId, Transition,
};
use crate::{Capability, Core, Outcome, PeerId, Session, State, MAX_PEERS};
use std::collections::{BTreeMap, BTreeSet};

/// A planned atomic in-memory change, with no independent persistence proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingProgress {
    pub transition: Transition,
    /// The local install or revoke already applied to the staged Core state.
    /// Only successful enclosing durable publication establishes persistence.
    pub local_change: Option<AuthorityAction>,
}

fn fixture_grants(capabilities: CapabilitySet) -> Result<BTreeSet<Capability>, Error> {
    let mut accepted = CapabilitySet::empty();
    accepted.insert(PairingCapability::ReadFixture);
    accepted.insert(PairingCapability::WriteFixture);
    if !capabilities.is_subset_of(accepted) {
        return Err(Error::InvalidState(
            "nonfixture capability in fixture authority",
        ));
    }
    let mut grants = BTreeSet::new();
    if capabilities.contains(PairingCapability::ReadFixture) {
        grants.insert(Capability::ReadFixture);
    }
    if capabilities.contains(PairingCapability::WriteFixture) {
        grants.insert(Capability::WriteFixture);
    }
    Ok(grants)
}

fn validate_record(local: PeerId, peer: PeerId, record: &AuthorityRecord) -> Result<(), Error> {
    if record.local_peer != pairing::PeerId(local) {
        return Err(Error::LocalIdentityMismatch);
    }
    if record.remote_peer != pairing::PeerId(peer) || peer == local {
        return Err(Error::PeerMismatch);
    }
    if record.target != TargetId(local) || record.generation.0 == 0 {
        return Err(Error::InvalidState(
            "invalid fixture authority target or generation",
        ));
    }
    fixture_grants(record.capabilities)?;
    Ok(())
}

fn validate_contract(local: PeerId, peer: PeerId, state: &PairingContract) -> Result<(), Error> {
    if state.local_peer() != pairing::PeerId(local) {
        return Err(Error::LocalIdentityMismatch);
    }
    if let Some(record) = state.local_committed_record() {
        validate_record(local, peer, record)?;
    }
    if let Some(record) = state.active_record() {
        validate_record(local, peer, record)?;
        if state.local_committed_record() != Some(record) {
            return Err(Error::InvalidState(
                "active authority lacks exact local installation",
            ));
        }
    }
    Ok(())
}

fn installed_grants(state: &PairingContract) -> Result<BTreeSet<Capability>, Error> {
    state.local_committed_record().map_or_else(
        || Ok(BTreeSet::new()),
        |record| fixture_grants(record.capabilities),
    )
}

impl Core {
    /// Converts one enrolled or new peer to default-deny pairing management.
    /// Existing receipts remain retained. This cannot reset an existing pairing.
    pub fn configure_pairing(
        &mut self,
        peer: PeerId,
        local_pin: LeafPin,
        epoch: ClockEpoch,
    ) -> Result<(), Error> {
        if !self.pairings_ready {
            return Err(Error::RecoveryRequired);
        }
        if peer == self.id {
            return Err(Error::PeerMismatch);
        }
        if self.pairings.contains_key(&peer) {
            return Err(Error::AlreadyPaired);
        }
        if !self.enrolled.contains_key(&peer) && self.enrolled.len() >= MAX_PEERS {
            return Err(Error::InvalidState("fixture peer capacity exhausted"));
        }
        let state = PairingContract::new_with_epoch(pairing::PeerId(self.id), local_pin, epoch);
        self.retire_pairing_sessions(peer);
        self.enrolled.entry(peer).or_default().clear();
        self.pairings.insert(peer, state);
        Ok(())
    }

    pub fn pairing_state(&self, peer: PeerId) -> Option<&PairingContract> {
        self.pairings.get(&peer)
    }

    /// Stages a contract transition and its exact local authority update.
    /// Storage outcomes are generated here and cannot be supplied by a caller.
    /// They describe the planned snapshot until DurableCore publishes it.
    pub fn pairing_handle(
        &mut self,
        peer: PeerId,
        action: Action,
    ) -> Result<PairingProgress, Error> {
        if !self.pairings_ready {
            return Err(Error::RecoveryRequired);
        }
        match &action {
            Action::CommitResult(_) | Action::RevokeResult(_) | Action::Recover { .. } => {
                return Err(Error::InvalidState(
                    "local authority outcomes are adapter-owned",
                ));
            }
            Action::Offer(offer) => {
                if offer.terms.remote_peer != pairing::PeerId(peer) {
                    return Err(Error::PeerMismatch);
                }
                if offer.terms.target != TargetId(self.id) {
                    return Err(Error::InvalidState("invitation targets a different Core"));
                }
                fixture_grants(offer.terms.capabilities)?;
            }
            _ => {}
        }
        let current = self.pairings.get(&peer).ok_or(Error::NoActiveAuthority)?;
        validate_contract(self.id, peer, current)?;
        if self.enrolled.get(&peer) != Some(&installed_grants(current)?) {
            return Err(Error::InvalidState(
                "stored grants disagree with local authority",
            ));
        }
        // Capture authority before the state machine can reserve or expose a
        // proposed record. Rejected timed actions may retain clock and replay
        // metadata only when all authority-bearing observations are unchanged.
        let previous_local = current.local_committed_record().cloned();
        let previous_active = current.active_record().cloned();
        let previous_high_watermark = current.high_watermark();
        let previous_pending_action = current.pending_authority_action();
        let previous_recovery_required = current.is_recovery_required();
        let mut staged = current.clone();
        let mut transition = match staged.handle(action) {
            Ok(transition) => transition,
            Err(error) => {
                let unchanged_authority = staged.local_committed_record()
                    == previous_local.as_ref()
                    && staged.active_record() == previous_active.as_ref()
                    && staged.high_watermark() == previous_high_watermark
                    && staged.pending_authority_action() == previous_pending_action
                    && staged.is_recovery_required() == previous_recovery_required;
                if unchanged_authority
                    && validate_contract(self.id, peer, &staged).is_ok()
                    && staged.checkpoint().is_ok()
                {
                    // DurableCore publishes this safe rejection metadata even
                    // when the inner pairing result remains an error. Grants,
                    // sessions, and original operation records are untouched.
                    self.pairings.insert(peer, staged);
                }
                return Err(error);
            }
        };
        let local_change = transition.authority_action.clone();
        match &local_change {
            Some(AuthorityAction::Install(install)) => {
                if install.expected_previous != previous_local {
                    return Err(Error::InvalidState(
                        "local authority compare-and-swap mismatch",
                    ));
                }
                validate_record(self.id, peer, &install.record)?;
                transition = staged.handle(Action::CommitResult(CommitResult {
                    ticket: install.ticket,
                    outcome: CommitOutcome::Applied {
                        record: Box::new(install.record.clone()),
                    },
                }))?;
                if staged.local_committed_record() != Some(&install.record) {
                    return Err(Error::InvalidState("local authority installation mismatch"));
                }
            }
            Some(AuthorityAction::Revoke(revoke)) => {
                if previous_local.as_ref() != Some(&revoke.expected_current) {
                    return Err(Error::InvalidState(
                        "local authority compare-and-swap mismatch",
                    ));
                }
                validate_record(self.id, peer, &revoke.expected_current)?;
                transition = staged.handle(Action::RevokeResult(RevokeResult {
                    ticket: revoke.ticket,
                    outcome: RevokeOutcome::Applied,
                }))?;
                if staged.local_committed_record().is_some() {
                    return Err(Error::InvalidState(
                        "revoked local authority remains installed",
                    ));
                }
            }
            None => {
                if staged.local_committed_record() != previous_local.as_ref() {
                    return Err(Error::InvalidState(
                        "local authority changed without an action",
                    ));
                }
            }
        }
        if transition.authority_action.is_some() {
            return Err(Error::InvalidState(
                "unexpected nested local authority action",
            ));
        }
        validate_contract(self.id, peer, &staged)?;
        let grants = installed_grants(&staged)?;
        if local_change.is_some() || previous_active.as_ref() != staged.active_record() {
            self.retire_pairing_sessions(peer);
        }
        self.enrolled.insert(peer, grants);
        self.pairings.insert(peer, staged);
        Ok(PairingProgress {
            transition,
            local_change,
        })
    }

    /// Restores every managed peer under an explicit clock and generation policy.
    /// A rejected resume deliberately retires all sessions and closes pairing
    /// admission, but leaves pairing metadata, grants, and receipts unchanged.
    pub fn resume_pairing(
        &mut self,
        epoch: ClockEpoch,
        minimum_generations: &BTreeMap<PeerId, Generation>,
    ) -> Result<(), Error> {
        self.pairings_ready = false;
        self.sessions.clear();
        if minimum_generations.len() != self.pairings.len()
            || self
                .pairings
                .keys()
                .any(|peer| !minimum_generations.contains_key(peer))
        {
            return Err(Error::InvalidState(
                "exact per-peer generation policy required",
            ));
        }
        let mut restored = BTreeMap::new();
        for (peer, state) in &self.pairings {
            validate_contract(self.id, *peer, state)?;
            let minimum = minimum_generations
                .get(peer)
                .copied()
                .ok_or(Error::InvalidState("missing peer generation policy"))?;
            let candidate = PairingContract::restore(
                &state.checkpoint()?,
                pairing::PeerId(self.id),
                epoch,
                minimum,
            )?;
            validate_contract(self.id, *peer, &candidate)?;
            if self.enrolled.get(peer) != Some(&installed_grants(&candidate)?) {
                return Err(Error::InvalidState(
                    "restored grants disagree with local authority",
                ));
            }
            restored.insert(*peer, candidate);
        }
        self.pairings = restored;
        self.pairings_ready = true;
        Ok(())
    }

    /// Checks current local pairing admission without allocating a session.
    /// The caller supplies an already authenticated remote pin. These local
    /// metadata checks establish neither transport authentication nor remote
    /// authorization, and do not consume session capacity or advance its epoch.
    pub fn check_paired_peer(
        &self,
        peer: PeerId,
        generation: Generation,
        authenticated_remote_pin: LeafPin,
        protocol: u16,
    ) -> Result<AuthorityRecord, Outcome> {
        if !self.pairings_ready {
            return Err(Outcome::Denied);
        }
        let state = self.pairings.get(&peer).ok_or(Outcome::Denied)?;
        validate_contract(self.id, peer, state).map_err(|_| Outcome::Denied)?;
        let record = state.active_record().ok_or(Outcome::Denied)?;
        let grants = installed_grants(state).map_err(|_| Outcome::Denied)?;
        if record.generation != generation
            || record.remote_leaf_pin != authenticated_remote_pin
            || self.enrolled.get(&peer) != Some(&grants)
        {
            return Err(Outcome::Denied);
        }
        if protocol != crate::PROTOCOL {
            return Err(Outcome::Unsupported);
        }
        Ok(record.clone())
    }

    /// Opens an exact generation after the caller authenticates the remote pin.
    /// Typed inputs alone establish neither transport nor durable verification.
    pub fn open_paired(
        &mut self,
        peer: PeerId,
        generation: Generation,
        authenticated_remote_pin: LeafPin,
        protocol: u16,
    ) -> Result<Session, Outcome> {
        self.check_paired_peer(peer, generation, authenticated_remote_pin, protocol)?;
        self.open_session(peer, protocol, Some(generation))
    }

    pub(super) fn pairing_session_active(&self, session: Session) -> bool {
        match self.pairings.get(&session.peer) {
            None => session.authority_generation.is_none(),
            Some(state) => {
                self.pairings_ready
                    && validate_contract(self.id, session.peer, state).is_ok()
                    && state.active_record().is_some_and(|record| {
                        session.authority_generation == Some(record.generation)
                    })
            }
        }
    }

    pub(super) fn pairing_allows(&self, session: Session, capability: Capability) -> bool {
        let Some(state) = self.pairings.get(&session.peer) else {
            return session.authority_generation.is_none();
        };
        let Some(generation) = session.authority_generation else {
            return false;
        };
        let capability = match capability {
            Capability::ReadFixture => PairingCapability::ReadFixture,
            Capability::WriteFixture => PairingCapability::WriteFixture,
        };
        self.pairings_ready
            && state
                .authorize(
                    generation,
                    pairing::PeerId(session.peer),
                    TargetId(self.id),
                    capability,
                )
                .is_ok()
    }

    fn retire_pairing_sessions(&mut self, peer: PeerId) {
        self.sessions.retain(|_, owner| *owner != peer);
        // The fixture has no external effects: its pending reservations can be
        // durably denied along with authority retirement. Keep origin generations.
        for ((owner, _), record) in &mut self.journal {
            if *owner == peer && matches!(record.state, State::Pending(_)) {
                record.state = State::Final(Outcome::Denied);
            }
        }
    }
}

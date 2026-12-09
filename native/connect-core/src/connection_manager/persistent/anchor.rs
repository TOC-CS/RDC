//! Independent durable checkpoint anchoring for persistent outbound claims.
//!
//! This module defines an owner-provided checkpoint boundary; it does not
//! provide storage, credentials, networking, or recovery. A [`ClaimAnchor`]
//! implementation must supply durable storage and authenticated separation
//! between owners. The identifier passed as `local` is not, by itself, a
//! credential.
//!
//! Test implementations are fixtures only. They do not demonstrate production
//! durability, authentication, or owner isolation.

use crate::durable::{DurableCore, StoreError};
use crate::outbound_claims::{ClaimCheckpoint, ClaimKind, OutboundClaim, MAX_OUTBOUND_CLAIMS};
use crate::pairing::AuthorityRecordDigest;
use crate::PeerId;

#[cfg(test)]
mod group_tests;

/// Failure at the durable checkpoint boundary.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum AnchorError {
    /// The local durable store or anchor could not service the request.
    Unavailable,
    /// The observed owner or checkpoint did not match the required value.
    Conflict,
    /// The request, checkpoint transition, or gate state was invalid.
    Invalid,
    /// The backend cannot determine whether an advance took effect.
    Uncertain,
}

/// An independently durable, owner-separated claim checkpoint.
///
/// Implementations must persist state independently of local snapshots.
/// Loading must never initialize missing state, and a snapshot checkpoint must
/// never be used to reconstruct an anchor implicitly.
///
/// The embedding environment must authenticate the owner context associated
/// with `local` and prevent one owner from reading or advancing another
/// owner's checkpoint.
pub trait ClaimAnchor {
    /// Loads the existing checkpoint for `local`.
    ///
    /// A missing, inaccessible, or unauthenticated checkpoint must return an
    /// error. This method must not create or repair anchor state.
    fn load(&mut self, local: PeerId) -> Result<ClaimCheckpoint, AnchorError>;

    /// Atomically compares and advances the checkpoint for `local`.
    ///
    /// The backend must require an exact match with `expected`, require
    /// `next.count` to be exactly `expected.count + 1`, and reject overflow.
    /// The comparison and advance must be atomic across all users of the same
    /// owner-separated anchor.
    ///
    /// `Ok(())` is a durable acknowledgement: `next` must be durable before it
    /// is returned. A definite compare failure must return [`AnchorError::Conflict`]
    /// without changing state. If the outcome cannot be determined, the backend
    /// must return [`AnchorError::Uncertain`] rather than inviting a blind retry.
    fn compare_and_advance(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
    ) -> Result<(), AnchorError>;

    /// Obtain an explicitly implemented atomic group-advance capability.
    ///
    /// The default preserves the existing strictly single-original contract.
    /// A returned capability must refer to the same independently durable,
    /// authenticated owner checkpoint as load and single advance. Obtaining it
    /// performs no mutation, initialization, or authorization. Availability
    /// must remain stable during the pending transition; loss fails closed.
    fn group_advance(&mut self, _additional: u32) -> Option<&mut dyn GroupClaimAnchor> {
        None
    }
}

/// Explicit opt-in for a single atomic multi-original checkpoint transition.
///
/// There is no default CAS implementation: an opt-in backend must implement
/// the full grouped comparison and durable acknowledgement contract. The
/// backend must require exact expected agreement and checked count growth by
/// additional (2..=16), with no partial acknowledgement or repeated +1 CAS.
/// It must not manufacture a checkpoint from a local snapshot.
pub trait GroupClaimAnchor: ClaimAnchor {
    fn compare_and_advance_group(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
        additional: u32,
    ) -> Result<(), AnchorError>;
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum GateState {
    Ready,
    Pending {
        additional: u32,
        exact_next: Option<ClaimCheckpoint>,
    },
    Failed,
}

/// Serializes one local checkpoint transition through an external anchor.
///
/// The state machine fails closed. `Failed` is terminal for this gate instance;
/// there is no reset, retry, fallback, or implicit recovery operation.
///
/// The surrounding manager remains responsible for its existing invariant that
/// snapshot reservation precedes dispatch. This gate neither reserves snapshots
/// nor dispatches claims.
pub(super) struct AnchorGate<'a> {
    anchor: &'a mut dyn ClaimAnchor,
    local: PeerId,
    expected: ClaimCheckpoint,
    state: GateState,
}

impl<'a> AnchorGate<'a> {
    /// Creates a gate only when the local owner, local checkpoint, and existing
    /// anchor checkpoint all agree.
    ///
    /// Any store error, ownership mismatch, anchor error, or checkpoint mismatch
    /// refuses construction. In particular, this method never initializes an
    /// absent anchor from the local snapshot.
    pub(super) fn new(
        store: &DurableCore,
        local: PeerId,
        anchor: &'a mut dyn ClaimAnchor,
    ) -> Result<Self, AnchorError> {
        let current = store.outbound_checkpoint().map_err(store_unavailable)?;
        let owner = store.outbound_owner_id().map_err(store_unavailable)?;

        if owner != local {
            return Err(AnchorError::Invalid);
        }

        let anchored = anchor.load(local)?;
        if anchored != current {
            return Err(AnchorError::Conflict);
        }

        Ok(Self {
            anchor,
            local,
            expected: current,
            state: GateState::Ready,
        })
    }

    /// Begins the single checkpoint transition permitted while ready.
    ///
    /// Before any external call, the gate enters `Failed`. It then verifies the
    /// local checkpoint and owner and loads the anchor, requiring both
    /// checkpoints to equal `expected`. Success moves the gate to `Pending`,
    /// which remains blocked until [`Self::finish`] or
    /// [`Self::cancel_unpublished`].
    ///
    /// Any error or panic leaves the gate failed.
    pub(super) fn begin(&mut self, store: &DurableCore) -> Result<(), AnchorError> {
        if self.state != GateState::Ready {
            return Err(AnchorError::Invalid);
        }

        self.state = GateState::Failed;

        // A gate at u32::MAX can never perform a strict count + 1 transition.
        next_count(self.expected.count)?;

        let current = store.outbound_checkpoint().map_err(store_unavailable)?;
        if current != self.expected {
            return Err(AnchorError::Conflict);
        }

        let owner = store.outbound_owner_id().map_err(store_unavailable)?;
        if owner != self.local {
            return Err(AnchorError::Invalid);
        }

        let anchored = self.anchor.load(self.local)?;
        if anchored != self.expected {
            return Err(AnchorError::Conflict);
        }

        self.state = GateState::Pending {
            additional: 1,
            exact_next: None,
        };
        Ok(())
    }

    /// Plan the exact ordered Read claim append before any local publication.
    /// A group is supported only by an explicitly capable independent backend.
    /// This gate verifies consumption metadata, never dispatch authorization.
    pub(super) fn begin_group(
        &mut self,
        store: &DurableCore,
        originals: &[u128],
        target: PeerId,
        digest: AuthorityRecordDigest,
    ) -> Result<(), AnchorError> {
        if self.state != GateState::Ready {
            return Err(AnchorError::Invalid);
        }
        self.state = GateState::Failed;
        let additional = u32::try_from(originals.len()).map_err(|_| AnchorError::Invalid)?;
        if !(2..=16).contains(&additional)
            || originals.contains(&0)
            || target == [0; 32]
            || target == self.local
            || digest.0 == [0; 32]
        {
            return Err(AnchorError::Invalid);
        }
        let required = self
            .expected
            .count
            .checked_add(additional)
            .ok_or(AnchorError::Invalid)?;
        if required as usize > MAX_OUTBOUND_CLAIMS {
            return Err(AnchorError::Invalid);
        }
        if store.outbound_owner_id().map_err(store_unavailable)? != self.local {
            return Err(AnchorError::Invalid);
        }
        let mut claims = store.outbound_claims().map_err(store_unavailable)?;
        if ClaimCheckpoint::for_prefix(self.local, &claims) != self.expected {
            return Err(AnchorError::Conflict);
        }
        let record = store
            .pairing_state(target)
            .map_err(store_unavailable)?
            .and_then(|state| state.active_record())
            .ok_or(AnchorError::Conflict)?;
        let generation = record.generation;
        let approved = store
            .check_paired_peer(target, generation, record.remote_leaf_pin, crate::PROTOCOL)
            .map_err(store_unavailable)?;
        if !matches!(approved, Ok(ref current)
            if current.local_peer.0 == self.local
            && current.remote_peer.0 == target
            && current.target.0 == self.local
            && current.generation == generation && generation.0 != 0
            && current.digest() == digest)
        {
            return Err(AnchorError::Conflict);
        }
        for &original_id in originals {
            if claims.iter().any(|c| c.original_id == original_id) {
                return Err(AnchorError::Invalid);
            }
            claims.push(OutboundClaim {
                original_id,
                target,
                generation,
                authority_digest: digest,
                kind: ClaimKind::Read,
            });
        }
        let next = ClaimCheckpoint::for_prefix(self.local, &claims);
        if next.count != required || self.anchor.group_advance(additional).is_none() {
            return Err(AnchorError::Invalid);
        }
        if self.anchor.load(self.local)? != self.expected {
            return Err(AnchorError::Conflict);
        }
        self.state = GateState::Pending {
            additional,
            exact_next: Some(next),
        };
        Ok(())
    }

    /// Publishes the checkpoint produced by a successful local reservation.
    ///
    /// This method requires a pending [`Self::begin`]. Before any external call
    /// it enters `Failed`. It then requires the local snapshot checkpoint count
    /// to advance by the pending count, preserves the prior prefix, checks an
    /// exact planned group digest if present, performs one corresponding atomic
    /// compare-and-advance, and requires an exact durable readback.
    ///
    /// Only after all of those steps succeed does it advance `expected` and
    /// return the gate to `Ready`. Any error or panic leaves it failed. There is
    /// no retry of the compare-and-advance or readback.
    pub(super) fn finish(&mut self, store: &DurableCore) -> Result<(), AnchorError> {
        let GateState::Pending {
            additional,
            exact_next,
        } = self.state
        else {
            return Err(AnchorError::Invalid);
        };

        self.state = GateState::Failed;

        let required_count = self
            .expected
            .count
            .checked_add(additional)
            .ok_or(AnchorError::Invalid)?;
        let next = store.outbound_checkpoint().map_err(store_unavailable)?;

        if next.count != required_count
            || exact_next.is_some_and(|expected| expected != next)
            || !store
                .verify_outbound_checkpoint(self.expected)
                .map_err(store_unavailable)?
        {
            return Err(AnchorError::Conflict);
        }

        let owner = store.outbound_owner_id().map_err(store_unavailable)?;
        if owner != self.local {
            return Err(AnchorError::Invalid);
        }

        if additional == 1 {
            self.anchor
                .compare_and_advance(self.local, self.expected, next)?;
        } else {
            self.anchor
                .group_advance(additional)
                .ok_or(AnchorError::Invalid)?
                .compare_and_advance_group(self.local, self.expected, next, additional)?;
        }

        let confirmed = self.anchor.load(self.local)?;
        if confirmed != next {
            return Err(AnchorError::Conflict);
        }

        self.expected = next;
        self.state = GateState::Ready;
        Ok(())
    }

    /// Cancels a pending transition after a known pre-mutation admission refusal.
    ///
    /// This is valid only from `Pending`, and only when the caller knows that
    /// admission failed deterministically before any local or anchor mutation.
    /// Before external calls the gate enters `Failed`. It restores `Ready` only
    /// if the owner, local checkpoint, and anchor checkpoint all still equal
    /// their expected values. Any error or panic leaves it failed.
    pub(super) fn cancel_unpublished(&mut self, store: &DurableCore) -> Result<(), AnchorError> {
        if !matches!(self.state, GateState::Pending { .. }) {
            return Err(AnchorError::Invalid);
        }

        self.state = GateState::Failed;

        let current = store.outbound_checkpoint().map_err(store_unavailable)?;
        if current != self.expected {
            return Err(AnchorError::Conflict);
        }

        let owner = store.outbound_owner_id().map_err(store_unavailable)?;
        if owner != self.local {
            return Err(AnchorError::Invalid);
        }

        let anchored = self.anchor.load(self.local)?;
        if anchored != self.expected {
            return Err(AnchorError::Conflict);
        }

        self.state = GateState::Ready;
        Ok(())
    }

    /// Permanently blocks this gate after an ambiguous reservation outcome.
    pub(super) fn abort(&mut self) {
        self.state = GateState::Failed;
    }

    /// Returns whether the gate is ready to begin a new transition.
    pub(super) fn is_ready(&self) -> bool {
        self.state == GateState::Ready
    }
}

fn next_count(count: u32) -> Result<u32, AnchorError> {
    count.checked_add(1).ok_or(AnchorError::Invalid)
}

fn store_unavailable(_error: StoreError) -> AnchorError {
    AnchorError::Unavailable
}

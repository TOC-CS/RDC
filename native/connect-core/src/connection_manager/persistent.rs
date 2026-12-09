//! Persistent owner for the existing bounded native connection manager.
//! Borrows the exclusive durable store for its lifetime; cannot switch stores.
//! Every admitted original is atomically consumed before dispatch. A claim is
//! not a success receipt. There is no automatic retry, grant or startup task.
mod anchor;
use anchor::AnchorGate;
pub use anchor::{AnchorError, ClaimAnchor, GroupClaimAnchor};
mod group_read;
pub use group_read::{GroupRead, GroupReadOutcome, GroupReadReport, GroupReadResult};
pub mod scheduled;
mod shared;
pub use shared::{
    SharedInbound, SharedOutbound, SharedPersistentConnectionManager,
    SharedQueuedConnectionManager, SharedQueuedOutbound,
};

use super::{ConnectionManager, ManagerError, ManagerStatus};
use crate::durable::{DurableCore, StoreError};
use crate::measured_route::SelectedRequest;
use crate::outbound_attempt::{AttemptSpec, AuthenticatedStream, ConnectorError};
use crate::outbound_claims::{ClaimCheckpoint, ClaimError, ClaimKind};
use crate::request_controller::OutboundSettings;
use crate::request_timing::RequestLedger;
use crate::route_capture::AttemptToken;
use crate::session_stream::DeadlineIo;
use crate::{Outcome, PeerId};
use rdc_fc1_discovery::{ConnectPermit, DnsSdMdnsProvider};
use std::time::Instant;

#[derive(Debug)]
pub enum PersistentError {
    Manager(Box<ManagerError>),
    Store(StoreError),
    CheckpointMismatch,
    DuplicateOriginal,
    HistoryFull,
    InvalidClaim,
    AuthorityChanged,
    Anchor(AnchorError),
}

impl From<ManagerError> for PersistentError {
    fn from(error: ManagerError) -> Self {
        match error {
            ManagerError::Store(error) => Self::Store(error),
            ManagerError::DuplicateOriginal => Self::DuplicateOriginal,
            ManagerError::HistoryFull => Self::HistoryFull,
            other => Self::Manager(Box::new(other)),
        }
    }
}

impl From<AnchorError> for PersistentError {
    fn from(error: AnchorError) -> Self {
        Self::Anchor(error)
    }
}

impl From<StoreError> for PersistentError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<ClaimError> for PersistentError {
    fn from(error: ClaimError) -> Self {
        match error {
            ClaimError::Invalid => Self::InvalidClaim,
            ClaimError::Duplicate => Self::DuplicateOriginal,
            ClaimError::Full => Self::HistoryFull,
            ClaimError::AuthorityChanged => Self::AuthorityChanged,
        }
    }
}

pub struct PersistentConnectionManager<'a, S: DeadlineIo> {
    manager: ConnectionManager<S>,
    store: &'a mut DurableCore,
    anchor: Option<AnchorGate<'a>>,
}

impl<'a, S: DeadlineIo> PersistentConnectionManager<'a, S> {
    /// Prefix-only legacy constructor for fixtures and explicit recovery tooling.
    /// The host runtime must use new_anchored for independently confirmed
    /// predispatch durability. This compatibility path does not advance an anchor.
    /// minimum must be supplied by the trusted owner, not derived from the
    /// snapshot being checked. An empty checkpoint is only for initial setup.
    pub fn new(
        store: &'a mut DurableCore,
        local: PeerId,
        target_capacity: usize,
        original_capacity: usize,
        session_history_capacity: usize,
        minimum: ClaimCheckpoint,
    ) -> Result<Self, PersistentError> {
        let manager = load_registry(
            store,
            local,
            target_capacity,
            original_capacity,
            session_history_capacity,
            minimum,
        )?;
        Ok(Self {
            manager,
            store,
            anchor: None,
        })
    }

    /// Requires an existing independently durable anchor equal to the complete
    /// local checkpoint. Never initialize or advance the anchor from a snapshot
    /// on startup. A mismatch requires explicit owner reconciliation.
    pub fn new_anchored(
        store: &'a mut DurableCore,
        local: PeerId,
        target_capacity: usize,
        original_capacity: usize,
        session_history_capacity: usize,
        anchor: &'a mut dyn ClaimAnchor,
    ) -> Result<Self, PersistentError> {
        let gate = AnchorGate::new(store, local, anchor)?;
        let current = store.outbound_checkpoint()?;
        let mut owner = Self::new(
            store,
            local,
            target_capacity,
            original_capacity,
            session_history_capacity,
            current,
        )?;
        owner.anchor = Some(gate);
        Ok(owner)
    }

    /// Host admission using the explicitly provisioned file checkpoint backend.
    /// The retained file anchor must belong to this exact opened store. Caller
    /// must place its anchor directory in an independently protected rollback
    /// domain. Separate paths alone cannot protect against whole-volume restore.
    pub fn new_file_anchored(
        store: &'a mut DurableCore,
        local: PeerId,
        target_capacity: usize,
        original_capacity: usize,
        session_history_capacity: usize,
        anchor: &'a mut crate::durable::claim_anchor::FileClaimAnchor,
    ) -> Result<Self, PersistentError> {
        anchor.matches_store(store)?;
        Self::new_anchored(
            store,
            local,
            target_capacity,
            original_capacity,
            session_history_capacity,
            anchor,
        )
    }

    pub(super) fn ensure_anchor_ready(&mut self) -> Result<(), PersistentError> {
        if self.anchor.as_ref().is_some_and(|gate| !gate.is_ready()) {
            self.manager.shutdown();
            return Err(AnchorError::Uncertain.into());
        }
        Ok(())
    }

    fn reserve(
        &mut self,
        original: u128,
        target: PeerId,
        digest: crate::pairing::AuthorityRecordDigest,
        kind: ClaimKind,
    ) -> Result<(), PersistentError> {
        self.reserve_many(&[original], target, digest, kind)
    }

    // Private storage/anchor boundary. The owning manager must have admitted
    // every requested original; this function performs no network dispatch.
    // Multi-original success consumes all IDs but returns no dispatch token.
    // Group execution remains confined to the owning read_group method.
    fn reserve_many(
        &mut self,
        originals: &[u128],
        target: PeerId,
        digest: crate::pairing::AuthorityRecordDigest,
        kind: ClaimKind,
    ) -> Result<(), PersistentError> {
        self.ensure_anchor_ready()?;
        if originals.is_empty()
            || originals.len() > 16
            || (originals.len() > 1 && kind != ClaimKind::Read)
        {
            return Err(PersistentError::InvalidClaim);
        }
        let grouped = originals.len() > 1;
        if grouped {
            if self.manager.stopped {
                return Err(ManagerError::Stopped.into());
            }
            if self.anchor.is_none() {
                return Err(AnchorError::Invalid.into());
            }
            for (i, &original) in originals.iter().enumerate() {
                self.manager.validate_original(original)?;
                if originals[..i].contains(&original) {
                    return Err(PersistentError::DuplicateOriginal);
                }
            }
            if originals.len()
                > self
                    .manager
                    .original_capacity
                    .saturating_sub(self.manager.originals.len())
            {
                return Err(PersistentError::HistoryFull);
            }
        }
        let result = reserve_claims(
            self.store,
            &mut self.anchor,
            originals,
            target,
            digest,
            kind,
            self.manager.original_capacity,
        );
        if self.anchor.as_ref().is_some_and(|gate| !gate.is_ready()) {
            self.manager.shutdown();
        }
        result?;
        if grouped {
            self.manager.originals.extend(originals.iter().copied());
        }
        Ok(())
    }

    pub fn connect<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<(), PersistentError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        self.open(ledger, selected, settings, ClaimKind::Connect, connector)
    }

    pub fn reconnect<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        connector: F,
    ) -> Result<(), PersistentError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        self.open(ledger, selected, settings, ClaimKind::Reconnect, connector)
    }

    fn open<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        kind: ClaimKind,
        connector: F,
    ) -> Result<(), PersistentError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        ExclusiveParts {
            manager: &mut self.manager,
            store: self.store,
            anchor: &mut self.anchor,
        }
        .open(ledger, selected, settings, kind, connector)
    }

    /// Explicit trusted-owner enrollment of the current connection before reads.
    pub fn bind_read_admission(
        &mut self,
        target: PeerId,
        host: std::sync::Arc<crate::runtime_admission::HostAdmission>,
        physical_device: [u8; 32],
        route_id: [u8; 32],
        route_generation: u64,
        demand: crate::runtime_admission::WorkDemand,
    ) -> Result<(), PersistentError> {
        self.ensure_anchor_ready()?;
        Ok(self.manager.bind_read_admission(
            target,
            host,
            physical_device,
            route_id,
            route_generation,
            demand,
        )?)
    }

    pub fn status(&mut self, target: PeerId) -> ManagerStatus {
        let _ = self.ensure_anchor_ready();
        self.manager.status(self.store, target)
    }

    pub fn read(&mut self, target: PeerId, original: u128) -> Result<Outcome, PersistentError> {
        self.ensure_anchor_ready()?;
        if self.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        self.manager.validate_original(original)?;
        let status = self.manager.status(self.store, target);
        if status != ManagerStatus::LocallyReady {
            return Err(ManagerError::NotReady(status).into());
        }
        let digest = self
            .manager
            .slots
            .get(&target)
            .and_then(|slot| slot.authority_digest)
            .ok_or(ManagerError::NotReady(status))?;
        self.reserve(original, target, digest, ClaimKind::Read)?;
        let result = self.manager.read(self.store, target, original);
        self.manager.originals.insert(original);
        result.map_err(Into::into)
    }

    pub fn session_id(&mut self, target: PeerId) -> Result<[u8; 32], PersistentError> {
        self.ensure_anchor_ready()?;
        self.manager
            .session_id(self.store, target)
            .map_err(Into::into)
    }

    pub fn route_changed(&mut self, target: PeerId) -> ManagerStatus {
        self.manager.route_changed(target)
    }

    pub fn close(&mut self, target: PeerId) -> ManagerStatus {
        self.manager.close(target)
    }

    pub fn shutdown(&mut self) {
        self.manager.shutdown();
    }

    pub fn checkpoint(&self) -> Result<ClaimCheckpoint, PersistentError> {
        self.store.outbound_checkpoint().map_err(Into::into)
    }
}

// Purely durable boundary: no connection registry, transport callbacks, or
// transport disposal. The owning caller handles terminal gate failure after
// releasing any shared-store guard. The caller must validate original IDs.
fn reserve_claims(
    store: &mut DurableCore,
    anchor: &mut Option<AnchorGate<'_>>,
    originals: &[u128],
    target: PeerId,
    digest: crate::pairing::AuthorityRecordDigest,
    kind: ClaimKind,
    capacity: usize,
) -> Result<(), PersistentError> {
    let grouped = originals.len() > 1;
    if let Some(gate) = anchor.as_mut() {
        if grouped {
            gate.begin_group(store, originals, target, digest)?;
        } else {
            gate.begin(store)?;
        }
    }
    let result = if grouped {
        store.reserve_outbound_claims(originals, target, digest, kind, capacity)
    } else {
        store.reserve_outbound_claim(originals[0], target, digest, kind, capacity)
    };
    match result {
        Ok(Ok(())) => {
            if let Some(gate) = anchor.as_mut() {
                gate.finish(store)?;
            }
            Ok(())
        }
        Ok(Err(error)) => {
            if let Some(gate) = anchor.as_mut() {
                gate.cancel_unpublished(store)?;
            }
            Err(error.into())
        }
        Err(error) => {
            if let Some(gate) = anchor.as_mut() {
                gate.abort();
            }
            Err(error.into())
        }
    }
}

fn load_registry<S: DeadlineIo>(
    store: &DurableCore,
    local: PeerId,
    target_capacity: usize,
    original_capacity: usize,
    session_history_capacity: usize,
    minimum: ClaimCheckpoint,
) -> Result<ConnectionManager<S>, PersistentError> {
    let mut manager = ConnectionManager::new(
        local,
        target_capacity,
        original_capacity,
        session_history_capacity,
    )?;
    if store.outbound_owner_id()? != local || !store.verify_outbound_checkpoint(minimum)? {
        return Err(PersistentError::CheckpointMismatch);
    }
    let claims = store.outbound_claims()?;
    // Do not accept an empty bootstrap checkpoint for an established
    // history. Recovery requires the owner's independently retained anchor.
    if minimum.count == 0 && !claims.is_empty() {
        return Err(PersistentError::CheckpointMismatch);
    }
    if claims.len() > original_capacity {
        return Err(PersistentError::HistoryFull);
    }
    manager
        .originals
        .extend(claims.iter().map(|claim| claim.original_id));
    Ok(manager)
}

struct ExclusiveParts<'b, 'a, S: DeadlineIo> {
    manager: &'b mut ConnectionManager<S>,
    store: &'b mut DurableCore,
    anchor: &'b mut Option<AnchorGate<'a>>,
}
impl<S: DeadlineIo> ExclusiveParts<'_, '_, S> {
    fn open<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        kind: ClaimKind,
        connector: F,
    ) -> Result<(), PersistentError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        if self.anchor.as_ref().is_some_and(|gate| !gate.is_ready()) {
            self.manager.shutdown();
            return Err(AnchorError::Uncertain.into());
        }
        if self.manager.stopped {
            return Err(ManagerError::Stopped.into());
        }
        let target = self.manager.validate_context(&selected.request.context)?;
        let original = selected.request.original_id;
        self.manager.validate_original(original)?;
        let old_digest = if kind == ClaimKind::Reconnect {
            use crate::managed_connection::Retirement;
            let status = self.manager.status(self.store, target);
            if !matches!(
                status,
                ManagerStatus::RouteChanged
                    | ManagerStatus::Retired(Retirement::Expired | Retirement::TransportFailed)
            ) {
                return Err(ManagerError::ReconnectNotEligible.into());
            }
            Some(
                self.manager
                    .slots
                    .get(&target)
                    .and_then(|slot| slot.authority_digest)
                    .ok_or(ManagerError::ReconnectNotEligible)?,
            )
        } else {
            if self.manager.slots.contains_key(&target) {
                return Err(ManagerError::TargetOccupied.into());
            }
            if self.manager.slots.len() >= self.manager.target_capacity {
                return Err(ManagerError::TargetFull.into());
            }
            None
        };
        let digest = self
            .manager
            .approved_authority_digest(&selected, &settings, self.store)?;
        if old_digest.is_some_and(|old| old != digest) {
            return Err(PersistentError::AuthorityChanged);
        }
        let reservation = reserve_claims(
            self.store,
            self.anchor,
            &[original],
            target,
            digest,
            kind,
            self.manager.original_capacity,
        );
        if self.anchor.as_ref().is_some_and(|gate| !gate.is_ready()) {
            self.manager.shutdown();
        }
        reservation?;
        // Retain the persisted claim even if a later controller check refuses
        // admission. The existing manager also consumes before its callback.
        let result = if kind == ClaimKind::Reconnect {
            self.manager
                .reconnect(ledger, selected, settings, self.store, connector)
        } else {
            self.manager
                .connect(ledger, selected, settings, self.store, connector)
        };
        self.manager.originals.insert(original);
        result.map_err(Into::into)
    }
}

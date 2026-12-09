//! Bounded, single-owner native connection registry. Original history lives
//! only for this manager instance; no automatic dispatch or restart recovery.
pub mod persistent;
pub mod read_admission;
pub mod reconnect_policy;

use crate::durable::{DurableCore, StoreError};
use crate::managed_connection::{ManagedConnection, ManagedError, ManagedStatus, Retirement};
use crate::measured_route::SelectedRequest;
use crate::outbound_attempt::{AttemptSpec, AuthenticatedStream, ConnectorError};
use crate::pairing::{AuthorityRecordDigest, Generation};
use crate::request_controller::OutboundSettings;
use crate::request_timing::RequestLedger;
use crate::route_capture::{AttemptContext, AttemptToken};
use crate::session_stream::DeadlineIo;
use crate::{Outcome, PeerId, PROTOCOL};
use rdc_fc1_discovery::{ConnectPermit, DnsSdMdnsProvider};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManagerStatus {
    Unknown,
    Opening,
    Failed,
    LocallyReady,
    Retired(Retirement),
    RouteChanged,
}

#[derive(Debug)]
pub enum ManagerError {
    InvalidConfig,
    InvalidContext,
    InvalidOriginal,
    DuplicateOriginal,
    HistoryFull,
    TargetFull,
    TargetOccupied,
    NotReady(ManagerStatus),
    ReconnectNotEligible,
    AuthorityChanged,
    AuthorityDenied(Outcome),
    Store(StoreError),
    Managed(Box<ManagedError>),
    Stopped,
}

enum SlotState<S: DeadlineIo> {
    Opening,
    Failed,
    Live(Box<ManagedConnection<S>>),
    Retired(Retirement),
    RouteChanged,
}

struct Slot<S: DeadlineIo> {
    state: SlotState<S>,
    authority_digest: Option<AuthorityRecordDigest>,
}

pub struct ConnectionManager<S: DeadlineIo> {
    local: PeerId,
    target_capacity: usize,
    original_capacity: usize,
    session_history_capacity: usize,
    slots: BTreeMap<PeerId, Slot<S>>,
    originals: BTreeSet<u128>,
    stopped: bool,
    read_admission_host: Option<std::sync::Arc<crate::runtime_admission::HostAdmission>>,
}

impl<S: DeadlineIo> ConnectionManager<S> {
    pub fn new(
        local: PeerId,
        target_capacity: usize,
        original_capacity: usize,
        session_history_capacity: usize,
    ) -> Result<Self, ManagerError> {
        if local == [0; 32]
            || !(1..=64).contains(&target_capacity)
            || !(1..=4096).contains(&original_capacity)
            || !(1..=4096).contains(&session_history_capacity)
        {
            return Err(ManagerError::InvalidConfig);
        }

        Ok(Self {
            local,
            target_capacity,
            original_capacity,
            session_history_capacity,
            slots: BTreeMap::new(),
            originals: BTreeSet::new(),
            stopped: false,
            read_admission_host: None,
        })
    }

    pub fn connect<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        store: &DurableCore,
        connector: F,
    ) -> Result<(), ManagerError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        if self.stopped {
            return Err(ManagerError::Stopped);
        }

        let context = selected.request.context;
        let target = self.validate_context(&context)?;
        let original = selected.request.original_id;

        self.validate_original(original)?;
        if self.slots.contains_key(&target) {
            return Err(ManagerError::TargetOccupied);
        }
        if self.slots.len() >= self.target_capacity {
            return Err(ManagerError::TargetFull);
        }

        let expected_digest = self.approved_authority_digest(&selected, &settings, store)?;

        let _ = self.originals.insert(original);
        let _ = self.slots.insert(
            target,
            Slot {
                state: SlotState::Opening,
                authority_digest: None,
            },
        );

        self.open_connection(
            expected_digest,
            ledger,
            selected,
            settings,
            store,
            connector,
        )
    }

    pub fn reconnect<P, F>(
        &mut self,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        store: &DurableCore,
        connector: F,
    ) -> Result<(), ManagerError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        if self.stopped {
            return Err(ManagerError::Stopped);
        }

        let context = selected.request.context;
        let target = self.validate_context(&context)?;
        let original = selected.request.original_id;

        self.validate_original(original)?;
        let current = self.status(store, target);
        if !matches!(
            current,
            ManagerStatus::RouteChanged
                | ManagerStatus::Retired(Retirement::Expired)
                | ManagerStatus::Retired(Retirement::TransportFailed)
        ) {
            return Err(ManagerError::ReconnectNotEligible);
        }

        let old_digest = match self.slots.get(&target) {
            Some(slot) => match slot.authority_digest {
                Some(digest) => digest,
                None => return Err(ManagerError::ReconnectNotEligible),
            },
            None => return Err(ManagerError::ReconnectNotEligible),
        };

        let expected_digest = self.approved_authority_digest(&selected, &settings, store)?;
        if expected_digest != old_digest {
            return Err(ManagerError::AuthorityChanged);
        }

        match self.slots.get_mut(&target) {
            Some(slot) => slot.state = SlotState::Opening,
            None => return Err(ManagerError::ReconnectNotEligible),
        }
        let _ = self.originals.insert(original);

        self.open_connection(
            expected_digest,
            ledger,
            selected,
            settings,
            store,
            connector,
        )
    }

    /// Enroll the current live connection before managed reads. A trusted
    /// runtime supplies authenticated physical and route identity and calibrated
    /// demand. All slots of this manager share the same admission owner.
    /// Reconnects need fresh route enrollment; the owner cannot be switched.
    pub fn bind_read_admission(
        &mut self,
        target: PeerId,
        host: std::sync::Arc<crate::runtime_admission::HostAdmission>,
        physical_device: [u8; 32],
        route_id: [u8; 32],
        route_generation: u64,
        demand: crate::runtime_admission::WorkDemand,
    ) -> Result<(), ManagerError> {
        if self.stopped {
            return Err(ManagerError::Stopped);
        }
        if self
            .read_admission_host
            .as_ref()
            .is_some_and(|existing| !std::sync::Arc::ptr_eq(existing, &host))
        {
            return Err(ManagerError::Managed(Box::new(ManagedError::Admission(
                crate::runtime_admission::AdmissionError::BindingMismatch,
            ))));
        }
        let slot = self
            .slots
            .get_mut(&target)
            .ok_or(ManagerError::NotReady(ManagerStatus::Unknown))?;
        let status = Self::slot_status(slot);
        let SlotState::Live(connection) = &mut slot.state else {
            return Err(ManagerError::NotReady(status));
        };
        connection
            .bind_read_admission(
                host.clone(),
                physical_device,
                route_id,
                route_generation,
                demand,
            )
            .map_err(|error| ManagerError::Managed(Box::new(error)))?;
        self.read_admission_host = Some(host);
        Ok(())
    }

    pub fn status(&mut self, store: &DurableCore, target: PeerId) -> ManagerStatus {
        match self.slots.get_mut(&target) {
            Some(slot) => Self::refresh_slot(slot, store),
            None => ManagerStatus::Unknown,
        }
    }

    pub fn read(
        &mut self,
        store: &DurableCore,
        target: PeerId,
        original: u128,
    ) -> Result<Outcome, ManagerError> {
        if self.stopped {
            return Err(ManagerError::Stopped);
        }

        let status = self.status(store, target);
        if status != ManagerStatus::LocallyReady {
            return Err(ManagerError::NotReady(status));
        }

        self.validate_original(original)?;
        let _ = self.originals.insert(original);

        let slot = match self.slots.get_mut(&target) {
            Some(slot) => slot,
            None => return Err(ManagerError::NotReady(ManagerStatus::Unknown)),
        };
        let fallback = Self::slot_status(slot);

        let result = match &mut slot.state {
            SlotState::Live(connection) => connection
                .read(store, original)
                .map_err(|error| ManagerError::Managed(Box::new(error))),
            _ => Err(ManagerError::NotReady(fallback)),
        };
        Self::retire_known(slot);
        result
    }

    pub fn session_id(
        &mut self,
        store: &DurableCore,
        target: PeerId,
    ) -> Result<[u8; 32], ManagerError> {
        if self.stopped {
            return Err(ManagerError::Stopped);
        }

        let status = self.status(store, target);
        if status != ManagerStatus::LocallyReady {
            return Err(ManagerError::NotReady(status));
        }

        let slot = match self.slots.get_mut(&target) {
            Some(slot) => slot,
            None => return Err(ManagerError::NotReady(ManagerStatus::Unknown)),
        };
        let fallback = Self::slot_status(slot);

        let result = match &mut slot.state {
            SlotState::Live(connection) => connection
                .session_id(store)
                .map_err(|error| ManagerError::Managed(Box::new(error))),
            _ => Err(ManagerError::NotReady(fallback)),
        };
        Self::retire_known(slot);
        result
    }

    pub fn route_changed(&mut self, target: PeerId) -> ManagerStatus {
        let slot = match self.slots.get_mut(&target) {
            Some(slot) => slot,
            None => return ManagerStatus::Unknown,
        };

        let status = Self::retire_known(slot);
        if status != ManagerStatus::LocallyReady {
            return status;
        }

        let previous = std::mem::replace(&mut slot.state, SlotState::RouteChanged);
        if let SlotState::Live(mut connection) = previous {
            connection.close();
        }
        ManagerStatus::RouteChanged
    }

    pub fn close(&mut self, target: PeerId) -> ManagerStatus {
        let slot = match self.slots.get_mut(&target) {
            Some(slot) => slot,
            None => return ManagerStatus::Unknown,
        };

        let previous = std::mem::replace(&mut slot.state, SlotState::Retired(Retirement::Closed));
        if let SlotState::Live(mut connection) = previous {
            connection.close();
        }
        ManagerStatus::Retired(Retirement::Closed)
    }

    pub fn shutdown(&mut self) {
        self.stopped = true;

        for slot in self.slots.values_mut() {
            let previous =
                std::mem::replace(&mut slot.state, SlotState::Retired(Retirement::Closed));
            if let SlotState::Live(mut connection) = previous {
                connection.close();
            }
        }
    }

    pub fn claimed_count(&self) -> usize {
        self.originals.len()
    }

    fn validate_context(&self, context: &AttemptContext) -> Result<PeerId, ManagerError> {
        if context.peer_id != self.local
            || context.target_id == [0; 32]
            || context.target_id == self.local
            || context.authority_generation == 0
        {
            return Err(ManagerError::InvalidContext);
        }
        Ok(context.target_id)
    }

    fn validate_original(&self, original: u128) -> Result<(), ManagerError> {
        if original == 0 {
            return Err(ManagerError::InvalidOriginal);
        }
        if self.originals.contains(&original) {
            return Err(ManagerError::DuplicateOriginal);
        }
        if self.originals.len() >= self.original_capacity {
            return Err(ManagerError::HistoryFull);
        }
        Ok(())
    }

    fn approved_authority_digest<P>(
        &self,
        selected: &SelectedRequest<P>,
        settings: &OutboundSettings,
        store: &DurableCore,
    ) -> Result<AuthorityRecordDigest, ManagerError>
    where
        P: DnsSdMdnsProvider,
    {
        if settings.local_offer.protocol != PROTOCOL {
            return Err(ManagerError::AuthorityChanged);
        }

        let context = &selected.request.context;
        let generation = Generation(context.authority_generation);
        let record = match store.check_paired_peer(
            context.target_id,
            generation,
            settings.remote_pin,
            settings.local_offer.protocol,
        ) {
            Ok(Ok(record)) => record,
            Ok(Err(outcome)) => return Err(ManagerError::AuthorityDenied(outcome)),
            Err(error) => return Err(ManagerError::Store(error)),
        };

        if record.local_peer.0 != context.peer_id
            || record.remote_peer.0 != context.target_id
            || record.target.0 != self.local
            || record.generation != generation
            || record.local_leaf_pin != settings.local_pin
            || record.remote_leaf_pin != settings.remote_pin
        {
            return Err(ManagerError::AuthorityChanged);
        }

        Ok(record.digest())
    }

    fn open_connection<P, F>(
        &mut self,
        expected_digest: AuthorityRecordDigest,
        ledger: &mut RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
        store: &DurableCore,
        connector: F,
    ) -> Result<(), ManagerError>
    where
        P: DnsSdMdnsProvider,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        let target = selected.request.context.target_id;
        let result = ManagedConnection::<S>::connect(
            ledger,
            selected,
            settings,
            store,
            self.session_history_capacity,
            connector,
        );

        let mut connection = match result {
            Ok(connection) => connection,
            Err(error) => {
                if let Some(slot) = self.slots.get_mut(&target) {
                    slot.state = SlotState::Failed;
                }
                return Err(ManagerError::Managed(Box::new(error)));
            }
        };

        let actual_digest = connection.authority_digest();
        if actual_digest != expected_digest {
            if let Some(slot) = self.slots.get_mut(&target) {
                slot.state = SlotState::Failed;
            }
            connection.close();
            return Err(ManagerError::AuthorityChanged);
        }

        let slot = self
            .slots
            .get_mut(&target)
            .ok_or(ManagerError::NotReady(ManagerStatus::Unknown))?;
        slot.authority_digest = Some(actual_digest);
        slot.state = SlotState::Live(Box::new(connection));
        Ok(())
    }

    fn slot_status(slot: &Slot<S>) -> ManagerStatus {
        match &slot.state {
            SlotState::Opening => ManagerStatus::Opening,
            SlotState::Failed => ManagerStatus::Failed,
            SlotState::Live(_) => ManagerStatus::LocallyReady,
            SlotState::Retired(reason) => ManagerStatus::Retired(*reason),
            SlotState::RouteChanged => ManagerStatus::RouteChanged,
        }
    }

    // Preserve known terminal outcomes even when the caller reports a route
    // change before any new status poll. This does not perform transport I/O.
    fn retire_known(slot: &mut Slot<S>) -> ManagerStatus {
        if let SlotState::Live(connection) = &slot.state {
            if let Some(reason) = connection.retirement_hint() {
                slot.state = SlotState::Retired(reason);
            }
        }
        Self::slot_status(slot)
    }

    fn refresh_slot(slot: &mut Slot<S>, store: &DurableCore) -> ManagerStatus {
        let retired = match &mut slot.state {
            SlotState::Live(connection) => match connection.status(store) {
                ManagedStatus::LocallyReady => None,
                ManagedStatus::Retired(reason) => Some(reason),
            },
            _ => None,
        };

        if let Some(reason) = retired {
            slot.state = SlotState::Retired(reason);
        }

        Self::slot_status(slot)
    }
}

#[cfg(all(test, unix))]
mod resource_enrollment_tests;

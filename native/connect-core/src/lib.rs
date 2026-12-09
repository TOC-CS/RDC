//! Isolated Connect Core contract fixture. Transport authentication and
//! canonical payload digest verification belong to the trusted adapter.
//! The wire module is a synthetic frame parser; no production listener or real device control. The Unix durable module
//! persists only synthetic fixture state in a private local directory.

pub mod benchmark_evidence;
#[cfg(unix)]
pub mod connection_manager;
pub mod deadline_io;
pub mod device_profile;
#[cfg(unix)]
pub mod durable;
pub mod fixture_adapter_execution;
#[cfg(unix)]
pub mod managed_connection;
pub mod measured_route;
pub mod mobile_lifecycle;
pub mod native_dial;
pub mod native_discovery;
pub mod offer_handshake;
pub mod offer_wire;
#[cfg(unix)]
pub mod outbound_attempt;
pub mod outbound_claims;
pub mod pairing;
pub mod pairing_integration;
#[cfg(unix)]
pub mod request_controller;
pub mod request_diagnostics;
pub mod request_timing;
pub mod resource_intent;
pub mod route_capture;
pub mod runtime_admission;
pub mod session_exchange;
pub mod session_stream;
pub mod snapshot;
pub mod status_route;
pub mod target_route_authority;
pub mod universal_route;
pub mod voice_status;
pub mod wire;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

pub type PeerId = [u8; 32];
pub type OperationId = [u8; 16];
pub const PROTOCOL: u16 = 1;
const MAX_PEERS: usize = 64;
const MAX_SESSIONS: usize = 64;
const MAX_JOURNAL: usize = 4096;
// Process-local opaque handle generation; not a wire identity or restart proof.
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Capability {
    ReadFixture,
    WriteFixture,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Read,
    Write(u64),
}

impl Action {
    fn capability(self) -> Capability {
        match self {
            Self::Read => Capability::ReadFixture,
            Self::Write(_) => Capability::WriteFixture,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub id: OperationId,
    pub action: Action,
    // Bound to the exact typed action as well as the adapter-verified digest.
    pub digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Value(u64),
    Denied,
    Conflict,
    Uncertain,
    Unknown,
    Full,
    Unsupported,
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Session {
    target: PeerId,
    peer: PeerId,
    epoch: u64,
    authority_generation: Option<pairing::Generation>,
}

// A single-use in-process reservation, not serializable on the wire.
#[derive(Debug, Eq, PartialEq)]
pub struct Dispatch {
    session: Session,
    request: Request,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Start {
    Dispatch(Dispatch),
    Known(Outcome),
}

#[derive(Clone, Copy)]
enum State {
    Pending(u64),
    Final(Outcome),
}

#[derive(Clone, Copy)]
struct Record {
    request: Request,
    state: State,
    authority_generation: Option<pairing::Generation>,
}

impl Record {
    fn outcome(self) -> Outcome {
        match self.state {
            State::Pending(_) => Outcome::Uncertain,
            State::Final(o) => o,
        }
    }
}

pub struct Core {
    id: PeerId,
    value: u64,
    capacity: usize,
    enrolled: BTreeMap<PeerId, BTreeSet<Capability>>,
    sessions: BTreeMap<u64, PeerId>,
    journal: BTreeMap<(PeerId, OperationId), Record>,
    pairings: BTreeMap<PeerId, pairing::PairingContract>,
    pairings_ready: bool,
    outbound_claims: Vec<outbound_claims::OutboundClaim>,
    resource_intents: Option<([u8; 32], resource_intent::IntentTable)>,
}

impl Core {
    pub fn new(id: PeerId, capacity: usize) -> Self {
        Self {
            id,
            value: 0,
            capacity: capacity.min(MAX_JOURNAL),
            enrolled: BTreeMap::new(),
            sessions: BTreeMap::new(),
            journal: BTreeMap::new(),
            pairings: BTreeMap::new(),
            pairings_ready: true,
            outbound_claims: Vec::new(),
            resource_intents: None,
        }
    }

    // Local owner administration only; never expose as an unauthenticated request.
    pub fn enroll(&mut self, peer: PeerId) -> bool {
        if peer == self.id || self.enrolled.contains_key(&peer) || self.enrolled.len() >= MAX_PEERS
        {
            return false;
        }
        self.enrolled.insert(peer, BTreeSet::new());
        true
    }

    pub fn grant(&mut self, peer: PeerId, cap: Capability) -> bool {
        if self.pairings.contains_key(&peer) {
            return false;
        }
        self.enrolled
            .get_mut(&peer)
            .is_some_and(|caps| caps.insert(cap))
    }

    pub fn revoke(&mut self, peer: PeerId, cap: Capability) -> bool {
        if self.pairings.contains_key(&peer) {
            return false;
        }
        if !self
            .enrolled
            .get_mut(&peer)
            .is_some_and(|caps| caps.remove(&cap))
        {
            return false;
        }
        // Fixture effects and receipts commit together. A pending fixture cannot
        // have taken effect; deny it permanently, even after a later regrant.
        // Real external effects require a separate persistent uncertainty policy.
        for ((owner, _), record) in &mut self.journal {
            if *owner == peer
                && record.request.action.capability() == cap
                && matches!(record.state, State::Pending(_))
            {
                record.state = State::Final(Outcome::Denied);
            }
        }
        true
    }

    /// Trusted adapter boundary: peer identity must already be authenticated.
    /// Enrollment and capability grants are independent of connection.
    pub fn open_authenticated(&mut self, peer: PeerId, protocol: u16) -> Result<Session, Outcome> {
        if self.pairings.contains_key(&peer) {
            return Err(Outcome::Denied);
        }
        self.open_session(peer, protocol, None)
    }

    fn open_session(
        &mut self,
        peer: PeerId,
        protocol: u16,
        authority_generation: Option<pairing::Generation>,
    ) -> Result<Session, Outcome> {
        if !self.pairings_ready || !self.enrolled.contains_key(&peer) {
            return Err(Outcome::Denied);
        }
        if protocol != PROTOCOL {
            return Err(Outcome::Unsupported);
        }
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(Outcome::Full);
        }
        let mut epoch = NEXT_EPOCH.load(Ordering::Relaxed);
        loop {
            let next = epoch.checked_add(1).ok_or(Outcome::Full)?;
            match NEXT_EPOCH.compare_exchange_weak(
                epoch,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => epoch = current,
            }
        }
        self.sessions.insert(epoch, peer);
        Ok(Session {
            target: self.id,
            peer,
            epoch,
            authority_generation,
        })
    }

    fn active(&self, session: Session) -> bool {
        self.pairings_ready
            && session.target == self.id
            && self.sessions.get(&session.epoch) == Some(&session.peer)
            && self.pairing_session_active(session)
    }

    fn allowed(&self, session: Session, action: Action) -> bool {
        self.pairings_ready
            && self
                .enrolled
                .get(&session.peer)
                .is_some_and(|caps| caps.contains(&action.capability()))
            && self.pairing_allows(session, action.capability())
    }

    pub fn close(&mut self, session: Session) -> bool {
        if !self.active(session) {
            return false;
        }
        self.sessions.remove(&session.epoch);
        true
    }

    pub fn begin(&mut self, session: Session, request: Request) -> Start {
        if !self.active(session) {
            return Start::Known(Outcome::Closed);
        }
        let allowed = self.allowed(session, request.action);
        let key = (session.peer, request.id);
        if let Some(record) = self.journal.get(&key) {
            // Do not disclose a prior receipt through a revoked capability.
            if !allowed {
                return Start::Known(Outcome::Denied);
            }
            return Start::Known(if record.request == request {
                record.outcome()
            } else {
                Outcome::Conflict
            });
        }
        if self.journal.len() >= self.capacity {
            // Full means the request was not admitted; no false durable denial.
            return Start::Known(Outcome::Full);
        }
        if !allowed {
            // Bind an admitted denial to this peer, operation and exact action.
            // A later grant permits fresh IDs, never a replay of this denial.
            self.journal.insert(
                key,
                Record {
                    request,
                    state: State::Final(Outcome::Denied),
                    authority_generation: session.authority_generation,
                },
            );
            return Start::Known(Outcome::Denied);
        }
        self.journal.insert(
            key,
            Record {
                request,
                state: State::Pending(session.epoch),
                authority_generation: session.authority_generation,
            },
        );
        Start::Dispatch(Dispatch { session, request })
    }

    pub fn complete(&mut self, dispatch: Dispatch) -> Outcome {
        let Dispatch { session, request } = dispatch;
        if !self.active(session) {
            // A disconnected reservation cannot be dispatched by a replacement session.
            return Outcome::Uncertain;
        }
        let key = (session.peer, request.id);
        let Some(record) = self.journal.get(&key).copied() else {
            return Outcome::Unknown;
        };
        if record.request != request {
            return Outcome::Conflict;
        }
        if !self.allowed(session, request.action) {
            if matches!(record.state, State::Pending(epoch) if epoch == session.epoch) {
                self.journal.insert(
                    key,
                    Record {
                        request,
                        state: State::Final(Outcome::Denied),
                        authority_generation: record.authority_generation,
                    },
                );
            }
            return Outcome::Denied;
        }
        match record.state {
            State::Final(o) => return o,
            State::Pending(epoch) if epoch != session.epoch => return Outcome::Uncertain,
            State::Pending(_) => {}
        }
        // No external effects: the only mutation is the synthetic fixture value.
        let outcome = match request.action {
            Action::Read => Outcome::Value(self.value),
            Action::Write(v) => {
                self.value = v;
                Outcome::Value(v)
            }
        };
        self.journal.insert(
            key,
            Record {
                request,
                state: State::Final(outcome),
                authority_generation: record.authority_generation,
            },
        );
        outcome
    }

    pub fn recover(&self, session: Session, id: OperationId) -> Outcome {
        if !self.active(session) {
            return Outcome::Closed;
        }
        let Some(record) = self.journal.get(&(session.peer, id)) else {
            return Outcome::Unknown;
        };
        if !self.allowed(session, record.request.action) {
            return Outcome::Denied;
        }
        record.outcome()
    }

    pub fn value(&self) -> u64 {
        self.value
    }
}

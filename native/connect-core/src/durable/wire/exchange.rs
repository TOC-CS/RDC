use super::{DurableCore, DurableWireError, DurableWireSession, StoreError};
use crate::runtime_admission::{DurableOwner, DurableRecoveryEvidence};
use crate::session_exchange::{
    ChannelContext, Direction, NegotiatedSession, SessionError, SessionOffer, RESPONSE_LEN,
};
use crate::wire::WireError;
use crate::Outcome;
use sha2::{Digest, Sha256};

#[derive(Debug, Eq, PartialEq)]
pub enum DurableExchangeError {
    Session(SessionError),
    Admission(Outcome),
    Wire(WireError),
    Store(StoreError),
    Closed,
}

pub struct DurableSessionExchange {
    codec: NegotiatedSession,
    incoming: Direction,
    wire: Option<DurableWireSession>,
}

impl DurableSessionExchange {
    pub fn open(
        store: &mut DurableCore,
        channel: ChannelContext,
        initiator: &SessionOffer,
        responder: &SessionOffer,
        direction: Direction,
    ) -> Result<Self, DurableExchangeError> {
        Self::open_with_authority(store, channel, initiator, responder, direction, None)
    }

    /// Preserve the negotiated frame/channel contract while admitting only the
    /// exact currently paired authority. The caller supplies a transport-verified
    /// leaf pin; this method does not perform certificate verification.
    pub fn open_paired(
        store: &mut DurableCore,
        channel: ChannelContext,
        initiator: &SessionOffer,
        responder: &SessionOffer,
        direction: Direction,
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
    ) -> Result<Self, DurableExchangeError> {
        Self::open_with_authority(
            store,
            channel,
            initiator,
            responder,
            direction,
            Some((generation, authenticated_remote_pin)),
        )
    }

    fn open_with_authority(
        store: &mut DurableCore,
        channel: ChannelContext,
        initiator: &SessionOffer,
        responder: &SessionOffer,
        direction: Direction,
        authority: Option<(crate::pairing::Generation, crate::pairing::LeafPin)>,
    ) -> Result<Self, DurableExchangeError> {
        let codec = NegotiatedSession::negotiate(channel, initiator, responder)
            .map_err(DurableExchangeError::Session)?;

        let (authenticated_peer, local_target) = match direction {
            Direction::InitiatorToResponder => (channel.initiator, channel.responder_target),
            Direction::ResponderToInitiator => (channel.responder, channel.initiator_target),
        };

        let wire = match authority {
            Some((generation, pin)) => DurableWireSession::open_paired(
                store,
                authenticated_peer,
                local_target,
                crate::PROTOCOL,
                generation,
                pin,
            ),
            None => {
                DurableWireSession::open(store, authenticated_peer, local_target, crate::PROTOCOL)
            }
        }
        .map_err(DurableExchangeError::Store)?;

        match wire {
            Ok(wire) => Ok(Self {
                codec,
                incoming: direction,
                wire: Some(wire),
            }),
            Err(outcome) => Err(DurableExchangeError::Admission(outcome)),
        }
    }

    /// Returns the immutable negotiated codec. This does not prove that the
    /// exchange still owns a live durable session.
    pub fn session(&self) -> &NegotiatedSession {
        &self.codec
    }

    pub fn handle(
        &self,
        store: &mut DurableCore,
        request: &[u8],
    ) -> Result<[u8; RESPONSE_LEN], DurableExchangeError> {
        self.handle_with_resource_intent(store, request, None)
    }

    pub(crate) fn handle_with_resource_intent(
        &self,
        store: &mut DurableCore,
        request: &[u8],
        intent: Option<crate::resource_intent::ResourceIntent>,
    ) -> Result<[u8; RESPONSE_LEN], DurableExchangeError> {
        let wire = self.live_wire(store)?;

        let inner = self
            .codec
            .decode_request(self.incoming, request)
            .map_err(DurableExchangeError::Session)?;

        let outcome = match wire.handle_with_resource_intent(store, &inner, intent) {
            Ok(outcome) => outcome,
            Err(DurableWireError::Wire(error)) => {
                return Err(DurableExchangeError::Wire(error));
            }
            Err(DurableWireError::Store(error)) => {
                return Err(DurableExchangeError::Store(error));
            }
        };

        self.codec
            .encode_response(self.incoming, request, outcome)
            .map_err(DurableExchangeError::Session)
    }

    /// Owner of the live, revalidated paired store, including directory and
    /// lock identity. Reopening the same intact store preserves this identity.
    pub(crate) fn durable_owner(
        &self,
        store: &DurableCore,
    ) -> Result<DurableOwner, DurableExchangeError> {
        let wire = self.live_wire(store)?;
        store
            .prepare_durable()
            .map_err(DurableExchangeError::Store)?;
        let generation = wire
            .session
            .authority_generation
            .ok_or(DurableExchangeError::Closed)?;
        Ok(DurableOwner {
            store: [
                store.dir_id.dev,
                store.dir_id.ino,
                store.lock_id.dev,
                store.lock_id.ino,
            ],
            peer: wire.peer,
            generation: generation.0,
        })
    }

    /// Read evidence from the actual authorized journal, not the caller's
    /// claimed outcome. Only an exact final committed Value is evidence.
    pub(crate) fn recovery_evidence(
        &self,
        store: &DurableCore,
        request: &[u8],
    ) -> Result<Option<DurableRecoveryEvidence>, DurableExchangeError> {
        let wire = self.live_wire(store)?;
        let inner = self
            .codec
            .decode_request(self.incoming, request)
            .map_err(DurableExchangeError::Session)?;
        let crate::wire::Decoded::Recover(id) = crate::wire::decode(&inner, wire.peer, wire.target)
            .map_err(DurableExchangeError::Wire)?
        else {
            return Ok(None);
        };
        let owner = self.durable_owner(store)?;
        let Some(record) = store.core.journal.get(&(wire.peer, id)) else {
            return Ok(None);
        };
        if record.authority_generation != wire.session.authority_generation
            || !store.core.allowed(wire.session, record.request.action)
            || !matches!(record.state, crate::State::Final(Outcome::Value(_)))
        {
            return Ok(None);
        }
        let kind = match record.request.action {
            crate::Action::Read => crate::wire::Kind::Read,
            crate::Action::Write(value) => crate::wire::Kind::Write(value),
        };
        let frame = crate::wire::encode(wire.peer, wire.target, id, kind);
        if !matches!(crate::wire::decode(&frame, wire.peer, wire.target),
            Ok(crate::wire::Decoded::Execute(original)) if original == record.request)
        {
            return Ok(None);
        }
        Ok(Some(DurableRecoveryEvidence {
            owner,
            original_id: id,
            target: wire.target,
            payload_digest: Sha256::digest(frame).into(),
        }))
    }

    pub fn close(&mut self, store: &mut DurableCore) -> Result<bool, DurableExchangeError> {
        if self.wire.is_none() {
            return Ok(false);
        }

        self.live_wire(store)?;

        let wire = self.wire.take().ok_or(DurableExchangeError::Closed)?;

        wire.close(store).map_err(DurableExchangeError::Store)
    }

    fn live_wire(&self, store: &DurableCore) -> Result<&DurableWireSession, DurableExchangeError> {
        let wire = self.wire.as_ref().ok_or(DurableExchangeError::Closed)?;

        if store.core.id != wire.target || !store.core.active(wire.session) {
            return Err(DurableExchangeError::Closed);
        }

        Ok(wire)
    }
}

#[cfg(test)]
#[path = "exchange_fault_tests.rs"]
mod fault_tests;

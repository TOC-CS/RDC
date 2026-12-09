//! Application offer exchange over an already authenticated, dedicated byte stream.
//!
//! This is not TLS, an authentication protocol, or an authorization mechanism.

use std::convert::TryFrom;
use std::io::{Read, Write};

use crate::offer_wire::{self, OfferError, MAX_OFFER_LEN};
use crate::session_exchange::{ChannelContext, NegotiatedSession, SessionError, SessionOffer};
use crate::PeerId;

const CONFIRMATION_LEN: usize = 36;
const ZERO_PEER: PeerId = [0; 32];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Initiator,
    Responder,
}

#[derive(Debug, Eq, PartialEq)]
pub enum HandshakeError {
    Io(std::io::ErrorKind),
    Offer(OfferError),
    Session(SessionError),
    Length,
    Confirmation,
    Channel,
}

#[derive(Debug)]
pub struct OfferExchange {
    channel: ChannelContext,
    initiator: SessionOffer,
    responder: SessionOffer,
    session: NegotiatedSession,
}

impl OfferExchange {
    pub fn channel(&self) -> ChannelContext {
        self.channel
    }

    pub fn initiator_offer(&self) -> &SessionOffer {
        &self.initiator
    }

    pub fn responder_offer(&self) -> &SessionOffer {
        &self.responder
    }

    pub fn session(&self) -> &NegotiatedSession {
        &self.session
    }
}

fn io_error(error: std::io::Error) -> HandshakeError {
    HandshakeError::Io(error.kind())
}

fn validate_channel(channel: &ChannelContext) -> Result<(), HandshakeError> {
    if channel.initiator == ZERO_PEER
        || channel.responder == ZERO_PEER
        || channel.initiator == channel.responder
        || channel.initiator_target == ZERO_PEER
        || channel.responder_target == ZERO_PEER
        || channel.binding == ZERO_PEER
    {
        Err(HandshakeError::Channel)
    } else {
        Ok(())
    }
}

fn validate_frame_len(len: usize) -> Result<(), HandshakeError> {
    if (1..=MAX_OFFER_LEN).contains(&len) {
        Ok(())
    } else {
        Err(HandshakeError::Length)
    }
}

fn read_frame<S: Read>(stream: &mut S) -> Result<Vec<u8>, HandshakeError> {
    let mut prefix = [0u8; 2];
    stream.read_exact(&mut prefix).map_err(io_error)?;

    let len = usize::from(u16::from_be_bytes(prefix));
    validate_frame_len(len)?;

    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).map_err(io_error)?;
    Ok(payload)
}

fn write_frame<S: Write>(stream: &mut S, payload: &[u8]) -> Result<(), HandshakeError> {
    validate_frame_len(payload.len())?;
    let len = u16::try_from(payload.len()).map_err(|_| HandshakeError::Length)?;

    stream.write_all(&len.to_be_bytes()).map_err(io_error)?;
    stream.write_all(payload).map_err(io_error)?;
    stream.flush().map_err(io_error)
}

fn read_remote_offer<S: Read>(
    stream: &mut S,
    authenticated_peer: PeerId,
    expected_target: PeerId,
) -> Result<SessionOffer, HandshakeError> {
    let payload = read_frame(stream)?;
    offer_wire::decode_offer(&payload, authenticated_peer, expected_target)
        .map_err(HandshakeError::Offer)
}

fn read_confirmation<S: Read>(stream: &mut S) -> Result<[u8; CONFIRMATION_LEN], HandshakeError> {
    let mut confirmation = [0u8; CONFIRMATION_LEN];
    stream.read_exact(&mut confirmation).map_err(io_error)?;
    Ok(confirmation)
}

fn write_confirmation<S: Write>(
    stream: &mut S,
    tag: &[u8; 4],
    session_id: &[u8; 32],
) -> Result<(), HandshakeError> {
    let mut confirmation = [0u8; CONFIRMATION_LEN];
    confirmation[..4].copy_from_slice(tag);
    confirmation[4..].copy_from_slice(session_id);

    stream.write_all(&confirmation).map_err(io_error)?;
    stream.flush().map_err(io_error)
}

fn verify_confirmation(
    actual: &[u8; CONFIRMATION_LEN],
    expected_tag: &[u8; 4],
    expected_id: &[u8; 32],
) -> Result<(), HandshakeError> {
    let actual_tag: &[u8] = &actual[..4];
    let actual_id: &[u8] = &actual[4..];

    if actual_tag != &expected_tag[..] || actual_id != &expected_id[..] {
        Err(HandshakeError::Confirmation)
    } else {
        Ok(())
    }
}

/// Runs the offer handshake for `role`.
///
/// The caller MUST enforce an absolute I/O deadline and MUST close/discard the
/// stream and all associated context on any failure. A successful local return
/// does not guarantee that the peer received the final confirmation or that the
/// channel was actually authenticated.
pub fn exchange<S: Read + Write>(
    stream: &mut S,
    role: Role,
    channel: ChannelContext,
    local: &SessionOffer,
) -> Result<OfferExchange, HandshakeError> {
    validate_channel(&channel)?;

    let (local_peer, local_target, remote_peer, remote_target) = match role {
        Role::Initiator => (
            channel.initiator,
            channel.initiator_target,
            channel.responder,
            channel.responder_target,
        ),
        Role::Responder => (
            channel.responder,
            channel.responder_target,
            channel.initiator,
            channel.initiator_target,
        ),
    };

    // All caller-supplied local pins and metadata are checked before stream I/O.
    let local_wire =
        offer_wire::encode_offer(local, local_peer, local_target).map_err(HandshakeError::Offer)?;
    validate_frame_len(local_wire.len())?;

    match role {
        Role::Initiator => {
            write_frame(stream, &local_wire)?;
            let responder = read_remote_offer(stream, remote_peer, remote_target)?;

            let session = NegotiatedSession::negotiate(channel, local, &responder)
                .map_err(HandshakeError::Session)?;
            let session_id = session.id();

            write_confirmation(stream, b"SCI1", &session_id)?;
            let confirmation = read_confirmation(stream)?;
            verify_confirmation(&confirmation, b"SCR1", &session_id)?;

            Ok(OfferExchange {
                channel,
                initiator: local.clone(),
                responder,
                session,
            })
        }
        Role::Responder => {
            let initiator = read_remote_offer(stream, remote_peer, remote_target)?;

            let session = NegotiatedSession::negotiate(channel, &initiator, local)
                .map_err(HandshakeError::Session)?;
            write_frame(stream, &local_wire)?;

            let session_id = session.id();
            let confirmation = read_confirmation(stream)?;
            verify_confirmation(&confirmation, b"SCI1", &session_id)?;

            write_confirmation(stream, b"SCR1", &session_id)?;

            Ok(OfferExchange {
                channel,
                initiator,
                responder: local.clone(),
                session,
            })
        }
    }
}

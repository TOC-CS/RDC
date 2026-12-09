//! Pure session-bound fixture exchange, with no transport or dispatch.
//! The trusted adapter must independently authenticate both peers, pin targets,
//! and supply a fresh authenticated channel binding and exchanged fresh nonces.
//! Nonzero fields and SHA-256 checks are not authentication or freshness proof.
//! Discard this context when its channel closes. Qualified metadata only narrows
//! compatible claims; Core still enforces live enrollment, grants and receipts.
//! Store/transport failures stay errors and never become fabricated outcomes.
//! Stream deadlines, exact framing/EOF and actual TLS negotiation are external.

use crate::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, ProfileError, Support,
};
use crate::wire::{self, Decoded, WireError, FRAME_LEN};
use crate::{Action, Outcome, PeerId, PROTOCOL};
use sha2::{Digest, Sha256};

pub const REQUEST_LEN: usize = 200;
pub const RESPONSE_LEN: usize = 192;

const REQUEST_MAGIC: [u8; 4] = *b"RQS1";
const RESPONSE_MAGIC: [u8; 4] = *b"RDR2";
const TRANSCRIPT_DOMAIN: &[u8] = b"RDC-SESSION-EXCHANGE-V1\0";
const READ_CAPABILITY: &str = "rdc.fixture.read";
const WRITE_CAPABILITY: &str = "rdc.fixture.write";
const FIXTURE_CAPABILITY_VERSION: u16 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    InitiatorToResponder,
    ResponderToInitiator,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChannelContext {
    pub initiator: PeerId,
    pub responder: PeerId,
    pub initiator_target: PeerId,
    pub responder_target: PeerId,
    pub binding: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionOffer {
    pub protocol: u16,
    pub nonce: [u8; 32],
    pub profile: DeviceProfile,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NegotiatedCapability {
    pub id: String,
    pub version: u16,
}

#[derive(Debug, Eq, PartialEq)]
pub enum SessionError {
    Profile(ProfileError),
    Protocol,
    Identity,
    Target,
    Channel,
    Nonce,
    Capabilities,
    Length,
    Magic,
    Reserved,
    Session,
    Direction,
    Wire(WireError),
    Digest,
    Operation,
    Request,
    Outcome,
    Value,
}

#[derive(Debug)]
pub struct NegotiatedSession {
    channel: ChannelContext,
    id: [u8; 32],
    capabilities: Vec<NegotiatedCapability>,
}

impl NegotiatedSession {
    pub fn negotiate(
        channel: ChannelContext,
        initiator: &SessionOffer,
        responder: &SessionOffer,
    ) -> Result<Self, SessionError> {
        if channel.initiator == [0u8; 32]
            || channel.responder == [0u8; 32]
            || channel.initiator == channel.responder
        {
            return Err(SessionError::Identity);
        }
        if initiator.protocol != PROTOCOL || responder.protocol != PROTOCOL {
            return Err(SessionError::Protocol);
        }

        initiator
            .profile
            .validate(channel.initiator)
            .map_err(SessionError::Profile)?;
        responder
            .profile
            .validate(channel.responder)
            .map_err(SessionError::Profile)?;

        if initiator.profile.target != channel.initiator_target
            || responder.profile.target != channel.responder_target
        {
            return Err(SessionError::Target);
        }
        if channel.binding == [0u8; 32] {
            return Err(SessionError::Channel);
        }
        if initiator.nonce == [0u8; 32]
            || responder.nonce == [0u8; 32]
            || initiator.nonce == responder.nonce
        {
            return Err(SessionError::Nonce);
        }

        let capabilities = intersect_capabilities(
            &initiator.profile.capabilities,
            &responder.profile.capabilities,
        );
        if capabilities.is_empty() {
            return Err(SessionError::Capabilities);
        }

        let id = session_transcript_id(&channel, initiator, responder);
        Ok(Self {
            channel,
            id,
            capabilities,
        })
    }

    pub fn id(&self) -> [u8; 32] {
        self.id
    }

    pub fn capabilities(&self) -> &[NegotiatedCapability] {
        &self.capabilities
    }

    pub fn encode_request(
        &self,
        direction: Direction,
        inner: &[u8],
    ) -> Result<[u8; REQUEST_LEN], SessionError> {
        if inner.len() != FRAME_LEN {
            return Err(SessionError::Length);
        }

        let decoded = self.decode_inner(direction, inner)?;
        self.ensure_executable(&decoded)?;

        let mut frame = [0u8; REQUEST_LEN];
        frame[..4].copy_from_slice(&REQUEST_MAGIC);
        frame[4..6].copy_from_slice(&PROTOCOL.to_be_bytes());
        frame[8..40].copy_from_slice(&self.id);
        frame[40..168].copy_from_slice(inner);
        let digest = sha256(&frame[..168]);
        frame[168..200].copy_from_slice(&digest);
        Ok(frame)
    }

    pub fn decode_request(
        &self,
        direction: Direction,
        frame: &[u8],
    ) -> Result<[u8; FRAME_LEN], SessionError> {
        if frame.len() != REQUEST_LEN {
            return Err(SessionError::Length);
        }
        if frame[..4] != REQUEST_MAGIC[..] {
            return Err(SessionError::Magic);
        }
        if read_u16(&frame[4..6]) != PROTOCOL {
            return Err(SessionError::Protocol);
        }
        if frame[6] != 0 || frame[7] != 0 {
            return Err(SessionError::Reserved);
        }
        if frame[8..40] != self.id[..] {
            return Err(SessionError::Session);
        }
        let expected_digest = sha256(&frame[..168]);
        if frame[168..200] != expected_digest[..] {
            return Err(SessionError::Digest);
        }

        let inner = &frame[40..168];
        let decoded = self.decode_inner(direction, inner)?;
        self.ensure_executable(&decoded)?;

        let mut result = [0u8; FRAME_LEN];
        result.copy_from_slice(inner);
        Ok(result)
    }

    pub fn encode_response(
        &self,
        direction: Direction,
        request: &[u8],
        outcome: Outcome,
    ) -> Result<[u8; RESPONSE_LEN], SessionError> {
        let inner = self.decode_request(direction, request)?;
        let (responder, request_sender) = self.response_route(direction);
        let (tag, value) = outcome_parts(outcome);
        let request_digest = sha256(request);

        let mut response = [0u8; RESPONSE_LEN];
        response[..4].copy_from_slice(&RESPONSE_MAGIC);
        response[4..6].copy_from_slice(&PROTOCOL.to_be_bytes());
        response[6] = tag;
        response[8..40].copy_from_slice(&responder);
        response[40..72].copy_from_slice(&request_sender);
        response[72..88].copy_from_slice(&inner[72..88]);
        response[88..120].copy_from_slice(&self.id);
        response[120..152].copy_from_slice(&request_digest);
        response[152..160].copy_from_slice(&value);
        let checksum = sha256(&response[..160]);
        response[160..192].copy_from_slice(&checksum);
        Ok(response)
    }

    pub fn decode_response(
        &self,
        direction: Direction,
        request: &[u8],
        response: &[u8],
    ) -> Result<Outcome, SessionError> {
        let inner = self.decode_request(direction, request)?;

        if response.len() != RESPONSE_LEN {
            return Err(SessionError::Length);
        }
        if response[..4] != RESPONSE_MAGIC[..] {
            return Err(SessionError::Magic);
        }
        if read_u16(&response[4..6]) != PROTOCOL {
            return Err(SessionError::Protocol);
        }
        if response[7] != 0 {
            return Err(SessionError::Reserved);
        }
        if response[88..120] != self.id[..] {
            return Err(SessionError::Session);
        }

        let tag = response[6];
        if tag > 7 {
            return Err(SessionError::Outcome);
        }

        let (responder, request_sender) = self.response_route(direction);
        let sender_ok = response[8..40] == responder[..];
        let recipient_ok = response[40..72] == request_sender[..];
        if !sender_ok || !recipient_ok {
            let reflected =
                response[8..40] == request_sender[..] && response[40..72] == responder[..];
            return Err(if reflected {
                SessionError::Direction
            } else {
                SessionError::Identity
            });
        }

        if response[72..88] != inner[72..88] {
            return Err(SessionError::Operation);
        }
        let expected_request_digest = sha256(request);
        if response[120..152] != expected_request_digest[..] {
            return Err(SessionError::Digest);
        }
        let expected_checksum = sha256(&response[..160]);
        if response[160..192] != expected_checksum[..] {
            return Err(SessionError::Digest);
        }

        let mut value_bytes = [0u8; 8];
        value_bytes.copy_from_slice(&response[152..160]);
        let value = u64::from_be_bytes(value_bytes);
        let outcome = match tag {
            0 => Outcome::Value(value),
            1 => Outcome::Denied,
            2 => Outcome::Conflict,
            3 => Outcome::Uncertain,
            4 => Outcome::Unknown,
            5 => Outcome::Full,
            6 => Outcome::Unsupported,
            7 => Outcome::Closed,
            _ => return Err(SessionError::Outcome),
        };
        if tag != 0 && value != 0 {
            return Err(SessionError::Value);
        }
        Ok(outcome)
    }

    fn request_route(&self, direction: Direction) -> (PeerId, PeerId) {
        match direction {
            Direction::InitiatorToResponder => {
                (self.channel.initiator, self.channel.responder_target)
            }
            Direction::ResponderToInitiator => {
                (self.channel.responder, self.channel.initiator_target)
            }
        }
    }

    fn response_route(&self, direction: Direction) -> (PeerId, PeerId) {
        match direction {
            Direction::InitiatorToResponder => (self.channel.responder, self.channel.initiator),
            Direction::ResponderToInitiator => (self.channel.initiator, self.channel.responder),
        }
    }

    fn decode_inner(&self, direction: Direction, inner: &[u8]) -> Result<Decoded, SessionError> {
        let (sender, target) = self.request_route(direction);
        match wire::decode(inner, sender, target) {
            Ok(decoded) => Ok(decoded),
            Err(error) => {
                let (other_sender, other_target) = self.request_route(opposite(direction));
                if wire::decode(inner, other_sender, other_target).is_ok() {
                    Err(SessionError::Direction)
                } else {
                    Err(SessionError::Wire(error))
                }
            }
        }
    }

    fn ensure_executable(&self, decoded: &Decoded) -> Result<(), SessionError> {
        let required = match decoded {
            Decoded::Execute(request) => match request.action {
                Action::Read => READ_CAPABILITY,
                Action::Write(_) => WRITE_CAPABILITY,
            },
            Decoded::Recover(_) => return Ok(()),
        };

        if self.capabilities.iter().any(|capability| {
            capability.id == required && capability.version == FIXTURE_CAPABILITY_VERSION
        }) {
            Ok(())
        } else {
            Err(SessionError::Capabilities)
        }
    }
}

fn opposite(direction: Direction) -> Direction {
    match direction {
        Direction::InitiatorToResponder => Direction::ResponderToInitiator,
        Direction::ResponderToInitiator => Direction::InitiatorToResponder,
    }
}

fn intersect_capabilities(
    initiator: &[CapabilityProfile],
    responder: &[CapabilityProfile],
) -> Vec<NegotiatedCapability> {
    let mut result = Vec::new();
    let mut left = 0;
    let mut right = 0;

    while left < initiator.len() && right < responder.len() {
        match initiator[left].id.cmp(&responder[right].id) {
            core::cmp::Ordering::Less => left += 1,
            core::cmp::Ordering::Greater => right += 1,
            core::cmp::Ordering::Equal => {
                if initiator[left].version == responder[right].version
                    && initiator[left].support == Support::Qualified
                    && responder[right].support == Support::Qualified
                {
                    result.push(NegotiatedCapability {
                        id: initiator[left].id.clone(),
                        version: initiator[left].version,
                    });
                }
                left += 1;
                right += 1;
            }
        }
    }

    result
}

fn session_transcript_id(
    channel: &ChannelContext,
    initiator: &SessionOffer,
    responder: &SessionOffer,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(TRANSCRIPT_DOMAIN);
    hasher.update(PROTOCOL.to_be_bytes());
    hasher.update(channel.binding);
    update_transcript_offer(&mut hasher, initiator);
    update_transcript_offer(&mut hasher, responder);

    let digest = hasher.finalize();
    let mut id = [0u8; 32];
    id.copy_from_slice(&digest);
    id
}

fn update_transcript_offer(hasher: &mut Sha256, offer: &SessionOffer) {
    let profile = &offer.profile;
    hasher.update(profile.transport_peer);
    hasher.update(profile.target);
    hasher.update(offer.nonce);
    hasher.update(profile.schema_version.to_be_bytes());
    hasher.update([connection_mode_byte(profile.mode)]);

    update_length_prefixed(hasher, &profile.os_family);
    update_length_prefixed(hasher, &profile.os_version);
    update_length_prefixed(hasher, &profile.architecture);
    update_length_prefixed(hasher, &profile.device_family);

    match &profile.adapter_id {
        None => hasher.update([0u8]),
        Some(adapter_id) => {
            hasher.update([1u8]);
            update_length_prefixed(hasher, adapter_id);
        }
    }

    hasher.update((profile.capabilities.len() as u16).to_be_bytes());
    for capability in &profile.capabilities {
        update_length_prefixed(hasher, &capability.id);
        hasher.update(capability.version.to_be_bytes());
        hasher.update([support_byte(capability.support)]);
    }
}

fn update_length_prefixed(hasher: &mut Sha256, value: &str) {
    let bytes = value.as_bytes();
    hasher.update((bytes.len() as u16).to_be_bytes());
    hasher.update(bytes);
}

fn connection_mode_byte(mode: ConnectionMode) -> u8 {
    match mode {
        ConnectionMode::NativePeer => 0,
        ConnectionMode::DirectAdapter => 1,
        ConnectionMode::CompanionBridge => 2,
    }
}

fn support_byte(support: Support) -> u8 {
    match support {
        Support::Qualified => 0,
        Support::Unavailable => 1,
        Support::ReferenceOnly => 2,
    }
}

fn outcome_parts(outcome: Outcome) -> (u8, [u8; 8]) {
    match outcome {
        Outcome::Value(value) => (0, value.to_be_bytes()),
        Outcome::Denied => (1, [0u8; 8]),
        Outcome::Conflict => (2, [0u8; 8]),
        Outcome::Uncertain => (3, [0u8; 8]),
        Outcome::Unknown => (4, [0u8; 8]),
        Outcome::Full => (5, [0u8; 8]),
        Outcome::Unsupported => (6, [0u8; 8]),
        Outcome::Closed => (7, [0u8; 8]),
    }
}

fn read_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut result = [0u8; 32];
    result.copy_from_slice(&digest);
    result
}

//! Bounded canonical binary encoding for session offers.
//!
//! This codec does not authenticate peers or prove nonce freshness. The
//! authenticated transport must separately supply the trusted peer and target
//! pins, a fresh nonce, and channel binding.

use crate::device_profile::{
    CapabilityProfile, ConnectionMode, DeviceProfile, ProfileError, Support, MAX_CAPABILITIES,
};
use crate::session_exchange::SessionOffer;
use crate::{PeerId, PROTOCOL};

/// Maximum canonical encoded offer length.
///
/// The fixed portion is 105 bytes. Four labels and an adapter contribute at
/// most 5 * 65 bytes, the capability count contributes one byte, and 64
/// capabilities contribute at most 64 * 68 bytes.
pub const MAX_OFFER_LEN: usize = 4783;

const MAGIC: [u8; 4] = *b"SOF1";
const FIXED_LEN: usize = 4 + 2 + 32 + 2 + 32 + 32 + 1;
const MAX_TEXT_LEN: usize = 64;

/// A canonical offer encoding or decoding failure.
#[derive(Debug, Eq, PartialEq)]
pub enum OfferError {
    /// The total length, a field length, or a count is invalid.
    Length,
    /// The magic bytes are not `SOF1`.
    Magic,
    /// The offer protocol is not `PROTOCOL`.
    Protocol,
    /// The nonce is zero.
    Nonce,
    /// The profile target does not match the caller's expected target.
    Target,
    /// A connection-mode or support tag is unknown.
    Tag,
    /// A text field is not valid UTF-8.
    Text,
    /// The device profile failed existing profile validation.
    Profile(ProfileError),
}

/// Encodes an offer after enforcing caller-supplied identity and target pins.
pub fn encode_offer(
    offer: &SessionOffer,
    authenticated_peer: PeerId,
    expected_target: PeerId,
) -> Result<Vec<u8>, OfferError> {
    if offer.protocol != PROTOCOL {
        return Err(OfferError::Protocol);
    }
    if is_zero_nonce(&offer.nonce) {
        return Err(OfferError::Nonce);
    }
    if offer.profile.target != expected_target {
        return Err(OfferError::Target);
    }
    offer
        .profile
        .validate(authenticated_peer)
        .map_err(OfferError::Profile)?;

    let capacity = encoded_len(&offer.profile)?;
    let mut bytes = Vec::with_capacity(capacity);

    bytes.extend_from_slice(&MAGIC);
    push_u16(&mut bytes, offer.protocol);
    bytes.extend_from_slice(&offer.nonce);
    push_u16(&mut bytes, offer.profile.schema_version);
    bytes.extend_from_slice(&offer.profile.transport_peer);
    bytes.extend_from_slice(&offer.profile.target);
    bytes.push(mode_tag(offer.profile.mode));

    push_text(&mut bytes, &offer.profile.os_family)?;
    push_text(&mut bytes, &offer.profile.os_version)?;
    push_text(&mut bytes, &offer.profile.architecture)?;
    push_text(&mut bytes, &offer.profile.device_family)?;

    match offer.profile.adapter_id.as_deref() {
        Some(adapter_id) => push_text(&mut bytes, adapter_id)?,
        None => bytes.push(0),
    }

    bytes.push(length_u8(offer.profile.capabilities.len())?);
    for capability in &offer.profile.capabilities {
        push_text(&mut bytes, &capability.id)?;
        push_u16(&mut bytes, capability.version);
        bytes.push(support_tag(capability.support));
    }

    if bytes.len() != capacity {
        return Err(OfferError::Length);
    }
    Ok(bytes)
}

/// Decodes a canonical offer without taking identity or target pins from the
/// untrusted representation.
pub fn decode_offer(
    bytes: &[u8],
    authenticated_peer: PeerId,
    expected_target: PeerId,
) -> Result<SessionOffer, OfferError> {
    if bytes.len() > MAX_OFFER_LEN {
        return Err(OfferError::Length);
    }

    let mut cursor = Cursor::new(bytes);

    if cursor.take_array::<4>()? != MAGIC {
        return Err(OfferError::Magic);
    }

    let protocol = cursor.u16()?;
    if protocol != PROTOCOL {
        return Err(OfferError::Protocol);
    }

    let nonce = cursor.take_array::<32>()?;
    if is_zero_nonce(&nonce) {
        return Err(OfferError::Nonce);
    }

    let schema_version = cursor.u16()?;
    let transport_peer = cursor.take_array::<32>()?;
    let target = cursor.take_array::<32>()?;
    if target != expected_target {
        return Err(OfferError::Target);
    }

    let mode = decode_mode(cursor.u8()?)?;
    let os_family = read_required_text(&mut cursor)?;
    let os_version = read_required_text(&mut cursor)?;
    let architecture = read_required_text(&mut cursor)?;
    let device_family = read_required_text(&mut cursor)?;

    let adapter_len = usize::from(cursor.u8()?);
    let adapter_id = match adapter_len {
        0 => None,
        1..=MAX_TEXT_LEN => Some(read_text_body(&mut cursor, adapter_len)?),
        _ => return Err(OfferError::Length),
    };

    let capability_count = usize::from(cursor.u8()?);
    if capability_count > MAX_CAPABILITIES {
        return Err(OfferError::Length);
    }

    let mut capabilities = Vec::with_capacity(capability_count);
    for _ in 0..capability_count {
        let id_len = usize::from(cursor.u8()?);
        if !(1..=MAX_TEXT_LEN).contains(&id_len) {
            return Err(OfferError::Length);
        }
        let id = read_text_body(&mut cursor, id_len)?;
        let version = cursor.u16()?;
        let support = decode_support(cursor.u8()?)?;
        capabilities.push(CapabilityProfile {
            id,
            version,
            support,
        });
    }

    if !cursor.is_empty() {
        return Err(OfferError::Length);
    }

    let profile = DeviceProfile {
        schema_version,
        transport_peer,
        target,
        mode,
        os_family,
        os_version,
        architecture,
        device_family,
        adapter_id,
        capabilities,
    };
    profile
        .validate(authenticated_peer)
        .map_err(OfferError::Profile)?;

    Ok(SessionOffer {
        protocol,
        nonce,
        profile,
    })
}

fn encoded_len(profile: &DeviceProfile) -> Result<usize, OfferError> {
    let mut len = FIXED_LEN;

    for text in [
        &profile.os_family,
        &profile.os_version,
        &profile.architecture,
        &profile.device_family,
    ] {
        len = add_text_len(len, text.len())?;
    }

    len = match profile.adapter_id.as_deref() {
        Some(adapter_id) => add_text_len(len, adapter_id.len())?,
        None => add_len(len, 1)?,
    };

    len = add_len(len, 1)?;
    if profile.capabilities.len() > MAX_CAPABILITIES {
        return Err(OfferError::Length);
    }

    for capability in &profile.capabilities {
        len = add_text_len(len, capability.id.len())?;
        len = add_len(len, 3)?;
    }

    Ok(len)
}

fn add_text_len(total: usize, text_len: usize) -> Result<usize, OfferError> {
    if !(1..=MAX_TEXT_LEN).contains(&text_len) {
        return Err(OfferError::Length);
    }
    let field_len = text_len.checked_add(1).ok_or(OfferError::Length)?;
    add_len(total, field_len)
}

fn add_len(total: usize, additional: usize) -> Result<usize, OfferError> {
    let next = total.checked_add(additional).ok_or(OfferError::Length)?;
    if next > MAX_OFFER_LEN {
        return Err(OfferError::Length);
    }
    Ok(next)
}

fn push_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn push_text(bytes: &mut Vec<u8>, text: &str) -> Result<(), OfferError> {
    let len = text.len();
    if !(1..=MAX_TEXT_LEN).contains(&len) {
        return Err(OfferError::Length);
    }
    bytes.push(length_u8(len)?);
    bytes.extend_from_slice(text.as_bytes());
    Ok(())
}

fn length_u8(len: usize) -> Result<u8, OfferError> {
    <u8 as std::convert::TryFrom<usize>>::try_from(len).map_err(|_| OfferError::Length)
}

fn mode_tag(mode: ConnectionMode) -> u8 {
    match mode {
        ConnectionMode::NativePeer => 0,
        ConnectionMode::DirectAdapter => 1,
        ConnectionMode::CompanionBridge => 2,
    }
}

fn decode_mode(tag: u8) -> Result<ConnectionMode, OfferError> {
    match tag {
        0 => Ok(ConnectionMode::NativePeer),
        1 => Ok(ConnectionMode::DirectAdapter),
        2 => Ok(ConnectionMode::CompanionBridge),
        _ => Err(OfferError::Tag),
    }
}

fn support_tag(support: Support) -> u8 {
    match support {
        Support::Qualified => 0,
        Support::Unavailable => 1,
        Support::ReferenceOnly => 2,
    }
}

fn decode_support(tag: u8) -> Result<Support, OfferError> {
    match tag {
        0 => Ok(Support::Qualified),
        1 => Ok(Support::Unavailable),
        2 => Ok(Support::ReferenceOnly),
        _ => Err(OfferError::Tag),
    }
}

fn is_zero_nonce(nonce: &[u8; 32]) -> bool {
    nonce.iter().all(|&byte| byte == 0)
}

fn read_required_text(cursor: &mut Cursor<'_>) -> Result<String, OfferError> {
    let len = usize::from(cursor.u8()?);
    if !(1..=MAX_TEXT_LEN).contains(&len) {
        return Err(OfferError::Length);
    }
    read_text_body(cursor, len)
}

fn read_text_body(cursor: &mut Cursor<'_>, len: usize) -> Result<String, OfferError> {
    let bytes = cursor.take(len)?;
    let text = std::str::from_utf8(bytes).map_err(|_| OfferError::Text)?;
    Ok(text.to_owned())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], OfferError> {
        let end = self.position.checked_add(len).ok_or(OfferError::Length)?;
        let result = self
            .bytes
            .get(self.position..end)
            .ok_or(OfferError::Length)?;
        self.position = end;
        Ok(result)
    }

    fn take_array<const N: usize>(&mut self) -> Result<[u8; N], OfferError> {
        let source = self.take(N)?;
        let mut array = [0_u8; N];
        array.copy_from_slice(source);
        Ok(array)
    }

    fn u8(&mut self) -> Result<u8, OfferError> {
        Ok(self.take_array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, OfferError> {
        Ok(u16::from_be_bytes(self.take_array::<2>()?))
    }

    fn is_empty(&self) -> bool {
        self.position == self.bytes.len()
    }
}

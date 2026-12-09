//! Validation-only device profile metadata.
//!
//! Validation establishes that descriptors are well formed. It does not
//! authenticate peers, authorize commands, negotiate capabilities, or enroll
//! devices.

use super::PeerId;

/// The connection shape claimed by a device profile.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ConnectionMode {
    NativePeer,
    DirectAdapter,
    CompanionBridge,
}

/// Availability claimed by a capability descriptor.
///
/// `Qualified` describes claimed availability only; it never grants permission.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Support {
    Qualified,
    Unavailable,
    ReferenceOnly,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CapabilityProfile {
    pub id: String,
    pub version: u16,
    pub support: Support,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceProfile {
    pub schema_version: u16,
    pub transport_peer: PeerId,
    pub target: PeerId,
    pub mode: ConnectionMode,
    pub os_family: String,
    pub os_version: String,
    pub architecture: String,
    pub device_family: String,
    pub adapter_id: Option<String>,
    pub capabilities: Vec<CapabilityProfile>,
}

pub const PROFILE_SCHEMA: u16 = 1;
pub const MAX_CAPABILITIES: usize = 64;

#[derive(Debug, Eq, PartialEq)]
pub enum ProfileError {
    Schema,
    Identity,
    ConnectionMode,
    Metadata,
    Capability,
}

impl DeviceProfile {
    pub fn validate(&self, authenticated_peer: PeerId) -> Result<(), ProfileError> {
        if self.schema_version != PROFILE_SCHEMA {
            return Err(ProfileError::Schema);
        }

        if self.transport_peer != authenticated_peer
            || is_zero_peer(&self.transport_peer)
            || is_zero_peer(&self.target)
        {
            return Err(ProfileError::Identity);
        }

        match self.mode {
            ConnectionMode::NativePeer => {
                if self.target != self.transport_peer || self.adapter_id.is_some() {
                    return Err(ProfileError::ConnectionMode);
                }
            }
            ConnectionMode::DirectAdapter | ConnectionMode::CompanionBridge => {
                if self.target == self.transport_peer {
                    return Err(ProfileError::ConnectionMode);
                }

                match self.adapter_id.as_deref() {
                    Some(adapter_id) if is_canonical_identifier(adapter_id) => {}
                    Some(_) => return Err(ProfileError::Metadata),
                    None => return Err(ProfileError::ConnectionMode),
                }
            }
        }

        if !is_valid_label(&self.os_family)
            || !is_valid_label(&self.os_version)
            || !is_valid_label(&self.architecture)
            || !is_valid_label(&self.device_family)
        {
            return Err(ProfileError::Metadata);
        }

        if self.capabilities.len() > MAX_CAPABILITIES {
            return Err(ProfileError::Capability);
        }

        let mut previous_id: Option<&str> = None;
        for capability in &self.capabilities {
            if !is_canonical_identifier(&capability.id) || capability.version == 0 {
                return Err(ProfileError::Capability);
            }

            if let Some(previous) = previous_id {
                if previous >= capability.id.as_str() {
                    return Err(ProfileError::Capability);
                }
            }
            previous_id = Some(capability.id.as_str());
        }

        Ok(())
    }

    pub fn qualified_version(
        &self,
        authenticated_peer: PeerId,
        id: &str,
    ) -> Result<Option<u16>, ProfileError> {
        self.validate(authenticated_peer)?;

        if !is_canonical_identifier(id) {
            return Err(ProfileError::Capability);
        }

        for capability in &self.capabilities {
            if capability.id.as_str() == id {
                return Ok(if capability.support == Support::Qualified {
                    Some(capability.version)
                } else {
                    None
                });
            }
        }

        Ok(None)
    }
}

fn is_zero_peer(peer: &PeerId) -> bool {
    peer.iter().all(|&byte| byte == 0)
}

fn is_valid_label(value: &str) -> bool {
    let bytes = value.as_bytes();

    if bytes.is_empty() || bytes.len() > 64 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }

    if bytes[bytes.len() - 1] == b' ' {
        return false;
    }

    bytes[1..].iter().all(|&byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+' | b' ')
    })
}

fn is_canonical_identifier(value: &str) -> bool {
    let bytes = value.as_bytes();

    if bytes.is_empty()
        || bytes.len() > 64
        || !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
    {
        return false;
    }

    if !bytes.iter().all(|&byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || is_identifier_separator(byte)
    }) {
        return false;
    }

    if is_identifier_separator(bytes[bytes.len() - 1]) {
        return false;
    }

    !bytes
        .windows(2)
        .any(|pair| is_identifier_separator(pair[0]) && is_identifier_separator(pair[1]))
}

fn is_identifier_separator(byte: u8) -> bool {
    matches!(byte, b'.' | b'-' | b'_')
}

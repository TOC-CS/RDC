//! Read-only status selection over an existing validated device profile.
//!
//! The host provides the authenticated peer, a provider-scoped principal,
//! its current access decision, and evidence from its own receipt registry.
//! Speech, profile metadata and this selection confer no permissions.
//! Never accept a caller-supplied receipt as proof. Keep the original deadline
//! for this query. A later lookup can ask about the same saved observation
//! only after fresh authorization.
use crate::device_profile::{ConnectionMode, DeviceProfile};
use crate::voice_status::{summarize, Access, Binding, Receipt, Reply, StatusKind};
use crate::PeerId;
use std::time::Instant;

/// The exact route selected by the trusted host. Only version 1 is understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusQuery {
    binding: Binding,
    peer: PeerId,
    mode: ConnectionMode,
    adapter: Option<String>,
    deadline: Instant,
}

impl StatusQuery {
    /// Select a single, already resolved target. No network operation occurs.
    /// An unresolved target must arrive with ambiguous access.
    pub fn select(
        binding: Binding,
        peer: PeerId,
        profile: &DeviceProfile,
        access: Access,
        now: Instant,
        deadline: Instant,
    ) -> Result<Self, Reply> {
        crate::voice_status::check_request(binding, access, now, deadline)?;
        if binding.target != profile.target {
            return Err(Reply::Unverified);
        }
        let capability = match binding.capability {
            StatusKind::AppPresence => "app-presence",
            StatusKind::DeviceReachable => "device-reachable",
        };
        match profile.qualified_version(peer, capability) {
            Ok(Some(1)) => (),
            Ok(_) => return Err(Reply::Unsupported),
            Err(_) => return Err(Reply::Unverified),
        }
        Ok(Self {
            binding,
            peer,
            mode: profile.mode,
            adapter: profile.adapter_id.clone(),
            deadline,
        })
    }

    /// Read the original reference for the established host lookup.
    #[must_use]
    pub fn binding(&self) -> Binding {
        self.binding
    }

    /// Recheck the route and current access at disclosure, including after
    /// reconnect. Do not turn a lost reply into another dispatch.
    #[must_use]
    pub fn reply(
        &self,
        peer: PeerId,
        profile: &DeviceProfile,
        access: Access,
        now: Instant,
        receipt: Option<Receipt>,
    ) -> Reply {
        match Self::select(self.binding, peer, profile, access, now, self.deadline) {
            Err(reason) => reason,
            Ok(current) if current != *self => Reply::Unverified,
            Ok(_) => summarize(self.binding, access, now, self.deadline, receipt),
        }
    }
}

/// Evidence for a new mobile observation. Never convert an unavailable
/// observation into permission to start a background task.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct MobileSample {
    pub max_age: std::time::Duration,
    pub observation: Option<crate::mobile_lifecycle::MobileObservation>,
}

impl StatusQuery {
    /// Recheck the caller and route before asking a mobile adapter for new work.
    /// Only an explicit Ready may proceed to normal resource and device checks.
    /// Recover saved results through the existing host registry and reply path.
    pub fn mobile_preflight(
        &self,
        current: Binding,
        peer: PeerId,
        profile: &DeviceProfile,
        access: Access,
        now: Instant,
        sample: MobileSample,
    ) -> Result<crate::mobile_lifecycle::MobileStart, Reply> {
        let selected = Self::select(current, peer, profile, access, now, self.deadline)?;
        if selected != *self {
            return Err(Reply::Unverified);
        }
        Ok(crate::mobile_lifecycle::check_mobile_start(
            current.target,
            now,
            sample.max_age,
            sample.observation,
        ))
    }
}

//! Pure voice projections of access decisions and saved observations from the trusted host.
//!
//! This module neither executes operations nor grants permission. Spoken replies use
//! fixed literals and never contain caller-provided text or identifiers.

use crate::{OperationId, PeerId};

/// The principal, target, operation, and status capability being projected.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct Binding {
    pub principal: PeerId,
    pub target: PeerId,
    pub original: OperationId,
    pub capability: StatusKind,
}

/// A status observation supported by the host.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum StatusKind {
    AppPresence,
    DeviceReachable,
}

/// The host's access classification. This module does not make access decisions.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Access {
    Allowed,
    Denied,
    ConfirmOnScreen,
    Ambiguous,
    Unsupported,
}

/// The state of a saved observation.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum State {
    Pending,
    Unknown,
    Failed,
    Verified(bool),
}

/// A saved observation and the exact binding to which it applies.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct Receipt {
    pub binding: Binding,
    pub state: State,
}

/// A voice-safe outcome with no embedded identifiers or arbitrary text.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Reply {
    ChooseDevice,
    Denied,
    ConfirmOnScreen,
    Unsupported,
    Expired,
    Unverified,
    Pending,
    Failed,
    Installed,
    NotInstalled,
    Reachable,
    Unreachable,
}

/// Projects host-provided results into a voice reply.
///
/// Non-allowed access is mapped without inspecting the deadline or receipt. For an
/// allowed request, `now >= deadline` produces [`Reply::Expired`]. Otherwise, zero
/// identifiers, a missing receipt, or any binding mismatch produces
/// [`Reply::Unverified`]. Only an exactly matched [`State::Verified`] observation
/// can produce a capability-specific affirmative or negative result.
#[must_use]
pub fn summarize(
    request: Binding,
    access: Access,
    now: std::time::Instant,
    deadline: std::time::Instant,
    receipt: Option<Receipt>,
) -> Reply {
    if let Err(reason) = check_request(request, access, now, deadline) {
        return reason;
    }
    let Some(receipt) = receipt else {
        return Reply::Unverified;
    };

    if receipt.binding != request {
        return Reply::Unverified;
    }

    match receipt.state {
        State::Pending => Reply::Pending,
        State::Unknown => Reply::Unverified,
        State::Failed => Reply::Failed,
        State::Verified(true) => match request.capability {
            StatusKind::AppPresence => Reply::Installed,
            StatusKind::DeviceReachable => Reply::Reachable,
        },
        State::Verified(false) => match request.capability {
            StatusKind::AppPresence => Reply::NotInstalled,
            StatusKind::DeviceReachable => Reply::Unreachable,
        },
    }
}

impl Reply {
    /// Returns the concise, fixed English wording for this outcome.
    ///
    /// Observation results describe only what the saved observation reported; they
    /// do not assert current liveness. Confirmation always remains on screen.
    #[must_use]
    pub fn spoken(self) -> &'static str {
        match self {
            Self::ChooseDevice => "Choose a device.",
            Self::Denied => "Access denied.",
            Self::ConfirmOnScreen => "Confirm on screen.",
            Self::Unsupported => "This status is not supported.",
            Self::Expired => "The status request expired.",
            Self::Unverified => "The status could not be verified.",
            Self::Pending => "The status check is pending.",
            Self::Failed => "The status check failed.",
            Self::Installed => "The saved observation reported the app as installed.",
            Self::NotInstalled => "The saved observation reported the app as not installed.",
            Self::Reachable => "The saved observation reported the device as reachable.",
            Self::Unreachable => "The saved observation reported the device as unreachable.",
        }
    }
}

pub(crate) fn check_request(
    request: Binding,
    access: Access,
    now: std::time::Instant,
    deadline: std::time::Instant,
) -> Result<(), Reply> {
    match access {
        Access::Allowed => {}
        Access::Denied => return Err(Reply::Denied),
        Access::ConfirmOnScreen => return Err(Reply::ConfirmOnScreen),
        Access::Ambiguous => return Err(Reply::ChooseDevice),
        Access::Unsupported => return Err(Reply::Unsupported),
    }

    if now >= deadline {
        return Err(Reply::Expired);
    }

    if request.principal == [0; 32] || request.target == [0; 32] || request.original == [0; 16] {
        return Err(Reply::Unverified);
    }

    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn binding(capability: StatusKind) -> Binding {
        Binding {
            principal: [7; 32],
            target: [9; 32],
            original: [11; 16],
            capability,
        }
    }

    fn project(capability: StatusKind, state: State) -> Reply {
        let request = binding(capability);
        let now = Instant::now();
        let receipt = Receipt {
            binding: request,
            state,
        };

        summarize(
            request,
            Access::Allowed,
            now,
            now + Duration::from_secs(1),
            Some(receipt),
        )
    }

    #[test]
    fn non_allowed_access_maps_without_revealing_a_result() {
        let now = Instant::now();
        let request = binding(StatusKind::AppPresence);
        let receipt = Receipt {
            binding: request,
            state: State::Verified(true),
        };
        let cases = [
            (Access::Denied, Reply::Denied),
            (Access::ConfirmOnScreen, Reply::ConfirmOnScreen),
            (Access::Ambiguous, Reply::ChooseDevice),
            (Access::Unsupported, Reply::Unsupported),
        ];

        for (access, expected) in cases {
            assert_eq!(
                summarize(request, access, now, now, Some(receipt)),
                expected
            );
        }
    }

    #[test]
    fn expiration_boundary_applies_to_allowed_requests() {
        let now = Instant::now();
        let deadline = now + Duration::from_secs(1);
        let request = binding(StatusKind::AppPresence);
        let receipt = Receipt {
            binding: request,
            state: State::Verified(true),
        };

        assert_eq!(
            summarize(request, Access::Allowed, now, deadline, Some(receipt)),
            Reply::Installed
        );
        assert_eq!(
            summarize(request, Access::Allowed, deadline, deadline, Some(receipt)),
            Reply::Expired
        );
        assert_eq!(
            summarize(
                request,
                Access::Allowed,
                deadline + Duration::from_secs(1),
                deadline,
                Some(receipt)
            ),
            Reply::Expired
        );
    }

    #[test]
    fn every_all_zero_binding_identifier_is_unverified() {
        let base = binding(StatusKind::AppPresence);
        let requests = [
            Binding {
                principal: [0; 32],
                ..base
            },
            Binding {
                target: [0; 32],
                ..base
            },
            Binding {
                original: [0; 16],
                ..base
            },
        ];
        let now = Instant::now();

        for request in requests {
            let receipt = Receipt {
                binding: request,
                state: State::Verified(true),
            };
            assert_eq!(
                summarize(
                    request,
                    Access::Allowed,
                    now,
                    now + Duration::from_secs(1),
                    Some(receipt)
                ),
                Reply::Unverified
            );
        }
    }

    #[test]
    fn missing_receipt_is_unverified() {
        let request = binding(StatusKind::DeviceReachable);
        let now = Instant::now();

        assert_eq!(
            summarize(
                request,
                Access::Allowed,
                now,
                now + Duration::from_secs(1),
                None
            ),
            Reply::Unverified
        );
    }

    #[test]
    fn every_mismatched_receipt_binding_field_is_unverified() {
        let request = binding(StatusKind::AppPresence);
        let mut wrong_principal = request;
        wrong_principal.principal[0] ^= 1;
        let mut wrong_target = request;
        wrong_target.target[0] ^= 1;
        let mut wrong_original = request;
        wrong_original.original[0] ^= 1;
        let mut wrong_capability = request;
        wrong_capability.capability = StatusKind::DeviceReachable;

        let mismatched_bindings = [
            wrong_principal,
            wrong_target,
            wrong_original,
            wrong_capability,
        ];
        let now = Instant::now();

        for mismatched in mismatched_bindings {
            let receipt = Receipt {
                binding: mismatched,
                state: State::Verified(true),
            };
            assert_eq!(
                summarize(
                    request,
                    Access::Allowed,
                    now,
                    now + Duration::from_secs(1),
                    Some(receipt)
                ),
                Reply::Unverified
            );
        }
    }

    #[test]
    fn app_presence_projects_every_saved_state() {
        let cases = [
            (State::Verified(true), Reply::Installed),
            (State::Verified(false), Reply::NotInstalled),
            (State::Pending, Reply::Pending),
            (State::Unknown, Reply::Unverified),
            (State::Failed, Reply::Failed),
        ];

        for (state, expected) in cases {
            assert_eq!(project(StatusKind::AppPresence, state), expected);
        }
    }

    #[test]
    fn device_reachability_projects_both_verified_values() {
        assert_eq!(
            project(StatusKind::DeviceReachable, State::Verified(true)),
            Reply::Reachable
        );
        assert_eq!(
            project(StatusKind::DeviceReachable, State::Verified(false)),
            Reply::Unreachable
        );
    }

    #[test]
    fn every_reply_has_its_fixed_spoken_literal() {
        let cases = [
            (Reply::ChooseDevice, "Choose a device."),
            (Reply::Denied, "Access denied."),
            (Reply::ConfirmOnScreen, "Confirm on screen."),
            (Reply::Unsupported, "This status is not supported."),
            (Reply::Expired, "The status request expired."),
            (Reply::Unverified, "The status could not be verified."),
            (Reply::Pending, "The status check is pending."),
            (Reply::Failed, "The status check failed."),
            (
                Reply::Installed,
                "The saved observation reported the app as installed.",
            ),
            (
                Reply::NotInstalled,
                "The saved observation reported the app as not installed.",
            ),
            (
                Reply::Reachable,
                "The saved observation reported the device as reachable.",
            ),
            (
                Reply::Unreachable,
                "The saved observation reported the device as unreachable.",
            ),
        ];

        for (reply, expected) in cases {
            assert_eq!(reply.spoken(), expected);
        }
    }
}

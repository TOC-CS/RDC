//! Pure lifecycle-observation preflight for native mobile adapters.
//!
//! This module classifies adapter-provided observations. Core permission and
//! resource checks remain authoritative.

use crate::PeerId;
use std::time::{Duration, Instant};

/// Lifecycle phase reported by the platform adapter.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum MobilePhase {
    Foreground,
    Background,
    Suspended,
    Unknown,
}

/// Current OS background-start policy supplied by the trusted platform adapter.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum BackgroundStart {
    Permitted,
    Unavailable,
    Unknown,
}

/// A single target-bound lifecycle observation.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct MobileObservation {
    pub target: PeerId,
    pub phase: MobilePhase,
    pub background_start: BackgroundStart,
    pub sampled_at: Instant,
}

/// Result of lifecycle-only preflight.
///
/// `Ready` certifies only this observation; other permission and runtime checks
/// remain authoritative.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum MobileStart {
    Ready,
    Unverified,
    Stale,
    Inactive,
    NeedsForeground,
}

/// Classifies one lifecycle observation for `target` at `now`.
///
/// Missing, mismatched, future, zero-target, or zero-`max_age` inputs are
/// unverified. An otherwise exact observation is stale when its age is at or
/// beyond `max_age`.
pub fn check_mobile_start(
    target: PeerId,
    now: Instant,
    max_age: Duration,
    observation: Option<MobileObservation>,
) -> MobileStart {
    if target == [0; 32] {
        return MobileStart::Unverified;
    }

    let Some(observation) = observation else {
        return MobileStart::Unverified;
    };

    if observation.target != target || max_age.is_zero() {
        return MobileStart::Unverified;
    }

    let Some(age) = now.checked_duration_since(observation.sampled_at) else {
        return MobileStart::Unverified;
    };

    if age >= max_age {
        return MobileStart::Stale;
    }

    match observation.phase {
        MobilePhase::Foreground => MobileStart::Ready,
        MobilePhase::Background => match observation.background_start {
            BackgroundStart::Permitted => MobileStart::Ready,
            BackgroundStart::Unavailable => MobileStart::NeedsForeground,
            BackgroundStart::Unknown => MobileStart::Unverified,
        },
        MobilePhase::Suspended => MobileStart::Inactive,
        MobilePhase::Unknown => MobileStart::Unverified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(target: PeerId, sampled_at: Instant) -> MobileObservation {
        MobileObservation {
            target,
            phase: MobilePhase::Foreground,
            background_start: BackgroundStart::Permitted,
            sampled_at,
        }
    }

    #[test]
    fn missing_zero_target_and_mismatched_observations_are_unverified() {
        let now = Instant::now();
        let target = [7; 32];
        let max_age = Duration::from_secs(10);

        assert_eq!(
            check_mobile_start(target, now, max_age, None),
            MobileStart::Unverified
        );
        assert_eq!(
            check_mobile_start([0; 32], now, max_age, Some(observation([0; 32], now))),
            MobileStart::Unverified
        );
        assert_eq!(
            check_mobile_start(
                target,
                now,
                max_age,
                Some(MobileObservation {
                    target: [8; 32],
                    ..observation(target, now)
                })
            ),
            MobileStart::Unverified
        );
    }

    #[test]
    fn future_samples_and_zero_max_age_are_unverified() {
        let now = Instant::now() + Duration::from_secs(11);
        let target = [7; 32];
        let fresh = observation(target, now);

        assert_eq!(
            check_mobile_start(
                target,
                now,
                Duration::from_secs(10),
                Some(MobileObservation {
                    sampled_at: now + Duration::from_secs(1),
                    ..fresh
                })
            ),
            MobileStart::Unverified
        );
        assert_eq!(
            check_mobile_start(
                target,
                now,
                Duration::ZERO,
                Some(observation(target, now - Duration::from_secs(11)))
            ),
            MobileStart::Unverified
        );
    }

    #[test]
    fn observations_at_or_beyond_max_age_are_stale() {
        let now = Instant::now() + Duration::from_secs(11);
        let target = [7; 32];
        let max_age = Duration::from_secs(10);

        assert_eq!(
            check_mobile_start(
                target,
                now,
                max_age,
                Some(observation(target, now - Duration::from_secs(10)))
            ),
            MobileStart::Stale
        );
        assert_eq!(
            check_mobile_start(
                target,
                now,
                max_age,
                Some(observation(target, now - Duration::from_secs(11)))
            ),
            MobileStart::Stale
        );
        assert_eq!(
            check_mobile_start(
                target,
                now,
                max_age,
                Some(observation(target, now - Duration::from_secs(9)))
            ),
            MobileStart::Ready
        );
    }

    #[test]
    fn fresh_exact_observations_follow_phase_and_background_policy() {
        let now = Instant::now();
        let target = [3; 32];
        let classify = |phase, background_start| {
            check_mobile_start(
                target,
                now,
                Duration::from_secs(10),
                Some(MobileObservation {
                    target,
                    phase,
                    background_start,
                    sampled_at: now,
                }),
            )
        };

        assert_eq!(
            classify(MobilePhase::Foreground, BackgroundStart::Unknown),
            MobileStart::Ready
        );
        assert_eq!(
            classify(MobilePhase::Background, BackgroundStart::Permitted),
            MobileStart::Ready
        );
        assert_eq!(
            classify(MobilePhase::Background, BackgroundStart::Unavailable),
            MobileStart::NeedsForeground
        );
        assert_eq!(
            classify(MobilePhase::Background, BackgroundStart::Unknown),
            MobileStart::Unverified
        );
        assert_eq!(
            classify(MobilePhase::Suspended, BackgroundStart::Permitted),
            MobileStart::Inactive
        );
        assert_eq!(
            classify(MobilePhase::Unknown, BackgroundStart::Permitted),
            MobileStart::Unverified
        );
    }
}

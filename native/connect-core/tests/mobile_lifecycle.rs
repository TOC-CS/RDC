use rdc_connect_core::mobile_lifecycle::{
    check_mobile_start, BackgroundStart, MobileObservation, MobilePhase, MobileStart,
};
use std::time::{Duration, Instant};

const TARGET: [u8; 32] = [17; 32];
const OTHER: [u8; 32] = [23; 32];
const WINDOW: Duration = Duration::from_secs(3);

fn sample(
    target: [u8; 32],
    phase: MobilePhase,
    background_start: BackgroundStart,
    sampled_at: Instant,
) -> MobileObservation {
    MobileObservation {
        target,
        phase,
        background_start,
        sampled_at,
    }
}

#[test]
fn absent_zero_and_crossed_targets_are_unverified() {
    let now = Instant::now();
    let foreground = |target| {
        sample(
            target,
            MobilePhase::Foreground,
            BackgroundStart::Unknown,
            now,
        )
    };
    assert_eq!(
        check_mobile_start(TARGET, now, WINDOW, None),
        MobileStart::Unverified
    );
    assert_eq!(
        check_mobile_start(TARGET, now, WINDOW, Some(foreground(OTHER))),
        MobileStart::Unverified,
    );
    assert_eq!(
        check_mobile_start([0; 32], now, WINDOW, Some(foreground([0; 32]))),
        MobileStart::Unverified,
    );
}

#[test]
fn freshness_is_half_open_and_future_samples_are_unverified() {
    let now = Instant::now() + WINDOW;
    let at = |time| {
        sample(
            TARGET,
            MobilePhase::Foreground,
            BackgroundStart::Unknown,
            time,
        )
    };
    for (time, result) in [
        (now - WINDOW + Duration::from_nanos(1), MobileStart::Ready),
        (now - WINDOW, MobileStart::Stale),
        (now - WINDOW - Duration::from_nanos(1), MobileStart::Stale),
        (now + Duration::from_nanos(1), MobileStart::Unverified),
    ] {
        assert_eq!(
            check_mobile_start(TARGET, now, WINDOW, Some(at(time))),
            result
        );
    }
    assert_eq!(
        check_mobile_start(TARGET, now, Duration::ZERO, Some(at(now))),
        MobileStart::Unverified,
    );
}

#[test]
fn fresh_phase_uses_explicit_background_capability() {
    use BackgroundStart::{Permitted, Unavailable};
    use MobilePhase::{Background, Foreground, Suspended};
    let now = Instant::now();
    for (phase, background, result) in [
        (Foreground, Unavailable, MobileStart::Ready),
        (Background, Permitted, MobileStart::Ready),
        (Background, Unavailable, MobileStart::NeedsForeground),
        (
            Background,
            BackgroundStart::Unknown,
            MobileStart::Unverified,
        ),
        (Suspended, Permitted, MobileStart::Inactive),
        (MobilePhase::Unknown, Permitted, MobileStart::Unverified),
    ] {
        let observation = sample(TARGET, phase, background, now);
        assert_eq!(
            check_mobile_start(TARGET, now, WINDOW, Some(observation)),
            result
        );
    }
}

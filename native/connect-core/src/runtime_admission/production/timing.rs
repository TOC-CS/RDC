//! Hub timestamps use one monotonic microsecond epoch; `peer_us` uses the target's
//! unrelated monotonic epoch. Each input sample represents one peer and produces
//! one schedule in input order. The peer reading is treated as sampled at the
//! hub interval midpoint. Hub intervals must be complete by `now_us`, and
//! `play_us - sent_us` must not exceed `max_age_us`. `drift_ppm` bounds the absolute
//! difference between the peer rate and the hub rate in parts per million.
//! This bound must hold through the last permitted target callback. Include
//! clock read precision in the measurement interval. Jitter is the permitted
//! callback lateness in peer microseconds. The bound excludes later rendering.

#[derive(Clone, Copy, Debug)]
pub struct ClockSample {
    pub sent_us: u64,
    pub received_us: u64,
    pub peer_us: u64,
    pub drift_ppm: u32,
    pub jitter_us: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Schedule {
    target_us: u64,
    uncertainty_us: u64,
    latest_us: u64,
}

/// Translates `play_us` independently for every sample. The two largest
/// uncertainty bounds must have a checked sum no greater than
/// `max_pair_skew_us`; any invalid sample or arithmetic overflow rejects the
/// entire group.
pub fn schedule(
    samples: &[ClockSample],
    now_us: u64,
    play_us: u64,
    max_age_us: u64,
    max_pair_skew_us: u64,
) -> Option<Vec<Schedule>> {
    if !(2..=8).contains(&samples.len()) || play_us <= now_us {
        return None;
    }

    let mut schedules = Vec::with_capacity(samples.len());
    let mut largest = 0u64;
    let mut second_largest = 0u64;

    for sample in samples {
        if sample.received_us < sample.sent_us
            || sample.received_us > now_us
            || sample.drift_ppm >= 1_000_000
        {
            return None;
        }

        let elapsed_us = play_us.checked_sub(sample.sent_us)?;
        if elapsed_us > max_age_us {
            return None;
        }

        let rtt_us = sample.received_us.checked_sub(sample.sent_us)?;
        let midpoint_us = sample.sent_us.checked_add(rtt_us / 2)?;
        let target_us = sample
            .peer_us
            .checked_add(play_us.checked_sub(midpoint_us)?)?;

        let half_rtt_ceil = rtt_us / 2 + rtt_us % 2;
        // Convert even the latest permitted peer wake to hub time.
        // A slow peer contributes the larger error, so divide by its minimum rate.
        let span = u128::from(play_us - midpoint_us) + u128::from(sample.jitter_us);
        let ppm = u128::from(sample.drift_ppm);
        let drift_bound = u64::try_from((span * ppm).div_ceil(1_000_000 - ppm)).ok()?;

        let uncertainty_us = half_rtt_ceil
            .checked_add(drift_bound)?
            .checked_add(sample.jitter_us)?;

        if uncertainty_us > largest {
            second_largest = largest;
            largest = uncertainty_us;
        } else if uncertainty_us > second_largest {
            second_largest = uncertainty_us;
        }

        schedules.push(Schedule {
            target_us,
            uncertainty_us,
            latest_us: target_us.checked_add(sample.jitter_us)?,
        });
    }

    if largest.checked_add(second_largest)? > max_pair_skew_us {
        return None;
    }

    Some(schedules)
}

/// A target can use its existing timer for Wait. Check again on wake, after
/// validating route, authorization, capacity and the original deadline.
/// Never execute a missed cue on reconnection. Recover its receipt instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Wait(std::time::Duration),
    Due,
    Missed,
}

impl Schedule {
    pub fn target_us(&self) -> u64 {
        self.target_us
    }
    pub fn uncertainty_us(&self) -> u64 {
        self.uncertainty_us
    }
    pub fn latest_us(&self) -> u64 {
        self.latest_us
    }

    /// Use the same peer monotonic clock as the original sample. Discard the
    /// schedule after suspend, clock discontinuity or route replacement.
    /// This bounds callback entry. Budget downstream rendering latency separately.
    pub fn window(&self, peer_now_us: u64) -> Window {
        if peer_now_us < self.target_us {
            Window::Wait(std::time::Duration::from_micros(
                self.target_us - peer_now_us,
            ))
        } else if peer_now_us <= self.latest_us {
            Window::Due
        } else {
            Window::Missed
        }
    }
}

mod timer;
pub use timer::wait_once;

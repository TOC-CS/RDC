use std::time::{Duration, Instant};

use super::{
    AdmissionError, CpuTickSnapshot, HostAdmission, HostWindow, Resources, TelemetrySample,
};

/// One native cumulative CPU counter reading.
///
/// Tick units are source-defined. `load_micros` is aggregate load in
/// millionths, already rounded up by the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeCpuObservation {
    /// Native counters. Change their source epoch if continuity is lost.
    pub counters: CpuTickSnapshot,
    /// Monotonic time from the start of collection, captured by the caller.
    pub observed_at: Instant,
    pub load_micros: u64,
}

/// Explicit inputs for adapting one optional native observation window.
///
/// `observations` is ordered `(older, newer)`. No duration or policy defaults
/// are applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeTelemetryConfig {
    pub generation: u64,
    /// Largest allowed elapsed interval between the two observations.
    pub max_window: Duration,
    /// Lifetime counted from the newer observation, including collection time.
    pub max_sample_age: Duration,
    pub calibrated_host: Resources,
    pub calibrated_hub: Resources,
    pub observations: Option<(NativeCpuObservation, NativeCpuObservation)>,
}

impl TelemetrySample {
    /// Converts a continuous native observation window at `published_at`.
    ///
    /// The newer observation supplies load. Both snapshots must pass the same
    /// counter and continuity checks as other host windows.
    /// Invalid, discontinuous, future, or expired input returns
    /// `TelemetrySample::unknown(generation)`.
    #[must_use]
    pub fn from_native_observations(config: NativeTelemetryConfig, published_at: Instant) -> Self {
        let NativeTelemetryConfig {
            generation,
            max_window,
            max_sample_age,
            calibrated_host,
            calibrated_hub,
            observations,
        } = config;

        if max_window.is_zero() || max_sample_age.is_zero() {
            return Self::unknown(generation);
        }
        let Some((start, end)) = observations else {
            return Self::unknown(generation);
        };
        let Some(window_duration) = end.observed_at.checked_duration_since(start.observed_at)
        else {
            return Self::unknown(generation);
        };
        if window_duration.is_zero() || window_duration > max_window {
            return Self::unknown(generation);
        }

        let Some(valid_until) = end.observed_at.checked_add(max_sample_age) else {
            return Self::unknown(generation);
        };
        if end.observed_at > published_at || published_at >= valid_until {
            return Self::unknown(generation);
        }

        let window = HostWindow::from_cpu_ticks(
            start.counters,
            end.counters,
            end.load_micros,
            valid_until,
            calibrated_host,
            calibrated_hub,
        );
        Self::from_host_window(generation, window)
    }
}

impl NativeTelemetryConfig {
    /// Converts and unconditionally publishes the sample, including an
    /// `Unknown` sample, through `HostAdmission::update_telemetry`.
    /// Supply the same current monotonic time for conversion and publication.
    /// Propagate a rejected generation or invalid update to the caller.
    pub fn publish_to(
        self,
        admission: &HostAdmission,
        published_at: Instant,
    ) -> Result<(), AdmissionError> {
        admission.update_telemetry(
            TelemetrySample::from_native_observations(self, published_at),
            published_at,
        )
    }
}

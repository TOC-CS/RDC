//! Opt-in hysteresis for caller-calibrated host capacity envelopes.
//!
//! The caller owns calibration, generation and clock validation, serializes
//! updates, and resets the gate when evidence expires or telemetry is lost.

use super::{MeasuredCpu, NormalizedLoadPerCore, Resources, TelemetrySample, TelemetryValidity};

/// Caller-calibrated CPU and normalized-load hysteresis limits.
///
/// No universal thresholds are imposed. A closed gate reopens only when both
/// measurements are less than or equal to their resume values. An open gate
/// closes when either measurement is greater than or equal to its stop value.
/// Unknown or incomplete telemetry never authorizes capacity.
#[derive(Clone, Copy, Debug)]
pub struct HostPressureLimits {
    cpu_resume: MeasuredCpu,
    cpu_stop: MeasuredCpu,
    load_resume: NormalizedLoadPerCore,
    load_stop: NormalizedLoadPerCore,
}

impl HostPressureLimits {
    /// Creates limits if each resume value is strictly below its stop value.
    pub fn new(
        cpu_resume: MeasuredCpu,
        cpu_stop: MeasuredCpu,
        load_resume: NormalizedLoadPerCore,
        load_stop: NormalizedLoadPerCore,
    ) -> Option<Self> {
        if cpu_resume.get() < cpu_stop.get() && load_resume.get() < load_stop.get() {
            Some(Self {
                cpu_resume,
                cpu_stop,
                load_resume,
                load_stop,
            })
        } else {
            None
        }
    }
}

/// Stateful hysteresis gate. Starts closed and has no clock or expiry policy.
pub(super) struct PressureGate {
    limits: HostPressureLimits,
    open: bool,
}

impl PressureGate {
    pub(super) fn new(limits: HostPressureLimits) -> Self {
        Self {
            limits,
            open: false,
        }
    }

    pub(super) fn reset(&mut self) {
        self.open = false;
    }

    /// Applies telemetry without modifying either measured value.
    ///
    /// Returns `true` for valid, complete telemetry even when measured
    /// saturation leaves the gate closed. Returns `false` for unknown or
    /// incomplete telemetry and resets the gate closed. Closed-gate outcomes
    /// clear both calibrated envelopes. This operation never increases capacity.
    /// The caller must clear stored evidence on `false` and explicitly reset
    /// the gate on expiry or telemetry loss.
    pub(super) fn apply(&mut self, sample: &mut TelemetrySample) -> bool {
        if sample.validity != TelemetryValidity::Valid {
            self.reset();
            clear_envelopes(sample);
            return false;
        }

        let (cpu, load) = match (sample.measured_cpu, sample.normalized_load) {
            (Some(cpu), Some(load)) => (cpu.get(), load.get()),
            _ => {
                self.reset();
                clear_envelopes(sample);
                return false;
            }
        };

        if self.open {
            if cpu >= self.limits.cpu_stop.get() || load >= self.limits.load_stop.get() {
                self.open = false;
            }
        } else if cpu <= self.limits.cpu_resume.get() && load <= self.limits.load_resume.get() {
            self.open = true;
        }

        if !self.open {
            clear_envelopes(sample);
        }

        true
    }
}

fn clear_envelopes(sample: &mut TelemetrySample) {
    sample.calibrated_host = Resources::default();
    sample.calibrated_hub = Resources::default();
}

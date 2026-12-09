use std::time::{Duration, Instant};

use rdc_connect_core::runtime_admission::*;

const GENERATION: u64 = 41;
const HOST: Resources = Resources {
    work_units: 11,
    buffered_bytes: 22,
    expensive_ops: 33,
};
const HUB: Resources = Resources {
    work_units: 7,
    buffered_bytes: 8,
    expensive_ops: 9,
};

fn observation(
    user_ticks: u64,
    system_ticks: u64,
    nice_ticks: u64,
    idle_ticks: u64,
    observed_at: Instant,
) -> NativeCpuObservation {
    NativeCpuObservation {
        counters: CpuTickSnapshot {
            source_epoch: 7,
            logical_cores: 2,
            ticks: [user_ticks, system_ticks, nice_ticks, idle_ticks],
        },
        observed_at,
        load_micros: 2_500_000,
    }
}

fn config(
    observations: Option<(NativeCpuObservation, NativeCpuObservation)>,
) -> NativeTelemetryConfig {
    NativeTelemetryConfig {
        generation: GENERATION,
        max_window: Duration::from_secs(10),
        max_sample_age: Duration::from_secs(5),
        calibrated_host: HOST,
        calibrated_hub: HUB,
        observations,
    }
}

fn valid_pair(start_at: Instant) -> (NativeCpuObservation, NativeCpuObservation) {
    let end_at = start_at + Duration::from_secs(2);
    (
        observation(100, 200, 300, 1_000, start_at),
        observation(160, 260, 330, 1_300, end_at),
    )
}

fn assert_unknown(sample: TelemetrySample) {
    assert_eq!(sample.generation, GENERATION);
    assert!(matches!(sample.validity, TelemetryValidity::Unknown));
    assert!(sample.valid_until.is_none());
    assert_eq!(sample.calibrated_host, Resources::default());
    assert_eq!(sample.calibrated_hub, Resources::default());
    assert!(sample.measured_cpu.is_none());
    assert!(sample.normalized_load.is_none());
}

fn assert_valid(sample: TelemetrySample) {
    assert!(matches!(sample.validity, TelemetryValidity::Valid));
    assert!(sample.measured_cpu.is_some());
    assert!(sample.normalized_load.is_some());
}

#[test]
fn valid_window_preserves_conversion_and_unequal_budgets() {
    let start_at = Instant::now();
    let (start, end) = valid_pair(start_at);
    let host = Resources {
        work_units: 101,
        buffered_bytes: 202,
        expensive_ops: 303,
    };
    let hub = Resources {
        work_units: 4,
        buffered_bytes: 5,
        expensive_ops: 6,
    };
    let mut cfg = config(Some((start, end)));
    cfg.generation = 99;
    cfg.calibrated_host = host;
    cfg.calibrated_hub = hub;

    let sample =
        TelemetrySample::from_native_observations(cfg, end.observed_at + Duration::from_secs(1));

    assert_eq!(sample.generation, 99);
    assert!(matches!(sample.validity, TelemetryValidity::Valid));
    assert_eq!(
        sample.valid_until,
        Some(end.observed_at + Duration::from_secs(5))
    );
    assert_eq!(sample.calibrated_host, host);
    assert_eq!(sample.calibrated_hub, hub);
    assert_eq!(sample.measured_cpu.unwrap().get(), 334);
    assert_eq!(sample.normalized_load.unwrap().get(), 1_250);
}

#[test]
fn every_component_reset_is_rejected_despite_aggregate_growth() {
    let start_at = Instant::now();
    let end_at = start_at + Duration::from_secs(1);
    let start = observation(1_000, 1_000, 1_000, 10_000, start_at);
    let ends = [
        // user reset; aggregate native total still grows
        observation(10, 5_000, 5_000, 20_000, end_at),
        // system reset; aggregate native total still grows
        observation(5_000, 10, 5_000, 20_000, end_at),
        // nice reset; aggregate native total still grows
        observation(5_000, 5_000, 10, 20_000, end_at),
        // idle reset; aggregate native total still grows
        observation(5_000, 5_000, 5_000, 9_000, end_at),
    ];

    for end in ends {
        let sample = TelemetrySample::from_native_observations(config(Some((start, end))), end_at);
        assert_unknown(sample);
    }
}

#[test]
fn overflow_and_zero_delta_are_unknown() {
    let start_at = Instant::now();
    let end_at = start_at + Duration::from_secs(1);
    let start = observation(0, 0, 0, 0, start_at);

    for end in [
        observation(u64::MAX, 1, 0, 0, end_at),
        observation(u64::MAX, 0, 0, 1, end_at),
    ] {
        let sample = TelemetrySample::from_native_observations(config(Some((start, end))), end_at);
        assert_unknown(sample);
    }

    let (start, end) = valid_pair(start_at);
    let flat_end = NativeCpuObservation {
        counters: start.counters,
        ..end
    };
    let sample =
        TelemetrySample::from_native_observations(config(Some((start, flat_end))), end.observed_at);
    assert_unknown(sample);
}

#[test]
fn missing_discontinuous_and_bad_topology_windows_are_unknown() {
    let start_at = Instant::now();
    assert_unknown(TelemetrySample::from_native_observations(
        config(None),
        start_at,
    ));

    let (start, end) = valid_pair(start_at);

    let mut same_time = end;
    same_time.observed_at = start.observed_at;
    assert_unknown(TelemetrySample::from_native_observations(
        config(Some((start, same_time))),
        end.observed_at,
    ));

    let mut backwards_time = end;
    backwards_time.observed_at = start.observed_at - Duration::from_nanos(1);
    assert_unknown(TelemetrySample::from_native_observations(
        config(Some((start, backwards_time))),
        end.observed_at,
    ));

    let mut next_epoch = end;
    next_epoch.counters.source_epoch += 1;
    assert_unknown(TelemetrySample::from_native_observations(
        config(Some((start, next_epoch))),
        end.observed_at,
    ));

    let mut other_topology = end;
    other_topology.counters.logical_cores += 1;
    assert_unknown(TelemetrySample::from_native_observations(
        config(Some((start, other_topology))),
        end.observed_at,
    ));

    let mut zero_start = start;
    let mut zero_end = end;
    zero_start.counters.logical_cores = 0;
    zero_end.counters.logical_cores = 0;
    assert_unknown(TelemetrySample::from_native_observations(
        config(Some((zero_start, zero_end))),
        end.observed_at,
    ));
}

#[test]
fn time_bounds_future_and_expiry_are_exact() {
    let start_at = Instant::now();
    let (start, end) = valid_pair(start_at);
    let pair = Some((start, end));
    let end_at = end.observed_at;

    let mut cfg = config(pair);
    cfg.max_window = Duration::from_secs(2);
    assert_valid(TelemetrySample::from_native_observations(cfg, end_at));

    let mut cfg = config(pair);
    cfg.max_window = Duration::from_secs(2) - Duration::from_nanos(1);
    assert_unknown(TelemetrySample::from_native_observations(cfg, end_at));

    let mut cfg = config(pair);
    cfg.max_window = Duration::ZERO;
    assert_unknown(TelemetrySample::from_native_observations(cfg, end_at));

    let mut cfg = config(pair);
    cfg.max_sample_age = Duration::ZERO;
    assert_unknown(TelemetrySample::from_native_observations(cfg, end_at));

    let mut cfg = config(pair);
    cfg.max_sample_age = Duration::MAX;
    assert_unknown(TelemetrySample::from_native_observations(cfg, end_at));

    assert_unknown(TelemetrySample::from_native_observations(
        config(pair),
        end_at - Duration::from_nanos(1),
    ));

    let expiry = end_at + Duration::from_secs(5);
    assert_valid(TelemetrySample::from_native_observations(
        config(pair),
        expiry - Duration::from_nanos(1),
    ));
    assert_unknown(TelemetrySample::from_native_observations(
        config(pair),
        expiry,
    ));
    assert_unknown(TelemetrySample::from_native_observations(
        config(pair),
        expiry + Duration::from_nanos(1),
    ));
}

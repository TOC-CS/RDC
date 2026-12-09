use rdc_connect_core::runtime_admission::*;
use std::{
    sync::{Arc, Barrier},
    time::{Duration, Instant},
};
fn r(w: u64, b: u64, e: u64) -> Resources {
    Resources {
        work_units: w,
        buffered_bytes: b,
        expensive_ops: e,
    }
}
fn config() -> AdmissionConfig {
    AdmissionConfig {
        max_entries: 16,
        max_targets: 8,
        max_sessions: 16,
        per_target_capacity: r(2, 1024, 1),
        host_capacity: r(8, 4096, 4),
        hub_capacity: r(4, 2048, 2),
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30),
        max_operation_lifetime: Duration::from_secs(60),
        busy_retry_after: Duration::from_millis(10),
        max_retry_after: Duration::from_millis(80),
    }
}
fn host() -> (Arc<HostAdmission>, Instant) {
    let now = Instant::now();
    let config = config();
    let h = HostAdmission::shared(config.clone()).unwrap();
    h.update_telemetry(
        TelemetrySample::calibrated(
            1,
            now + Duration::from_secs(120),
            config.host_capacity,
            config.hub_capacity,
            MeasuredCpu::from_per_mille(100),
            Some(NormalizedLoadPerCore::from_milli_per_core(100)),
        ),
        now,
    )
    .unwrap();
    (h, now)
}
fn binding(device: u8, target: u8, original: u8, now: Instant) -> WorkBinding {
    WorkBinding::new(
        AuthenticatedTarget::from_authenticated_parts(
            [device; 32],
            [target; 32],
            [original; 32],
            [7; 32],
            1,
        )
        .unwrap(),
        OriginalOperation::from_authenticated_parts([original; 16], [original; 32]).unwrap(),
        now + Duration::from_secs(30),
    )
}
fn demand(expensive: bool) -> WorkDemand {
    WorkDemand {
        local: r(1, 128, u64::from(expensive)),
        hub: Resources::default(),
        class: WorkClass {
            id: 1,
            mode: if expensive {
                WorkMode::Expensive
            } else {
                WorkMode::Ordinary
            },
        },
    }
}
fn admitted(x: Result<Admission, AdmissionError>) -> AdmissionGrant {
    match x {
        Ok(Admission::Admitted(g)) => g,
        _ => panic!("expected grant"),
    }
}

fn raw_window(now: Instant) -> HostWindow {
    HostWindow {
        valid_until: now + Duration::from_secs(2),
        start: HostCpuCounters {
            busy_ticks: 10,
            total_ticks: 20,
        },
        end: HostCpuCounters {
            busy_ticks: 11,
            total_ticks: 1021,
        },
        load_micros: 4_000_001,
        logical_cores: 4,
        host: r(8, 4096, 4),
        hub: r(1, 128, 0),
    }
}

#[test]
fn host_window_preserves_calibration_and_rounds_distinct_measurements_up() {
    let now = Instant::now();
    let w = raw_window(now);
    let s = TelemetrySample::from_host_window(17, Some(w));
    assert_eq!(s.validity, TelemetryValidity::Valid);
    assert_eq!(s.generation, 17);
    assert_eq!(s.valid_until, Some(w.valid_until));
    assert_eq!(s.measured_cpu.unwrap().get(), 1);
    assert_eq!(s.normalized_load.unwrap().get(), 1001);
    assert_eq!(s.calibrated_host, w.host);
    assert_eq!(s.calibrated_hub, w.hub);
    let idle = HostWindow {
        end: HostCpuCounters {
            busy_ticks: 10,
            total_ticks: 21,
        },
        load_micros: 0,
        hub: Resources::default(),
        ..w
    };
    let s = TelemetrySample::from_host_window(18, Some(idle));
    assert_eq!(s.validity, TelemetryValidity::Valid);
    assert_eq!(s.measured_cpu.unwrap().get(), 0);
    assert_eq!(s.normalized_load.unwrap().get(), 0);
    assert_eq!(s.calibrated_hub, Resources::default());
}

#[test]
fn host_window_invalid_or_missing_replaces_prior_capacity_and_expiry_is_absolute() {
    let (h, now) = host();
    let w = raw_window(now);
    let ticks = |busy_ticks, total_ticks| HostCpuCounters {
        busy_ticks,
        total_ticks,
    };
    let invalid = [
        None,
        Some(HostWindow { end: w.start, ..w }),
        Some(HostWindow {
            end: ticks(9, 21),
            ..w
        }),
        Some(HostWindow {
            end: ticks(10, 19),
            ..w
        }),
        Some(HostWindow {
            end: ticks(12, 21),
            ..w
        }),
        Some(HostWindow {
            start: ticks(10, 9),
            ..w
        }),
        Some(HostWindow {
            end: ticks(25, 24),
            ..w
        }),
        Some(HostWindow {
            logical_cores: 0,
            ..w
        }),
        Some(HostWindow {
            load_micros: u64::MAX,
            ..w
        }),
    ];
    for (i, bad) in invalid.into_iter().enumerate() {
        let g = 2 + 2 * i as u64;
        h.update_telemetry(TelemetrySample::from_host_window(g, Some(w)), now)
            .unwrap();
        assert!(h.telemetry_status(now).unwrap().usable);
        let sample = TelemetrySample::from_host_window(g + 1, bad);
        assert_eq!(sample.validity, TelemetryValidity::Unknown);
        assert!(sample.measured_cpu.is_none() && sample.normalized_load.is_none());
        h.update_telemetry(sample, now).unwrap();
        assert!(!h.telemetry_status(now).unwrap().usable);
        assert!(matches!(
            h.try_admit(binding(1, 11, 1, now), demand(false), now),
            Err(AdmissionError::TelemetryRequired)
        ));
        assert!(matches!(
            h.update_telemetry(TelemetrySample::from_host_window(g, Some(w)), now),
            Err(AdmissionError::StaleTelemetry)
        ));
        assert!(!h.telemetry_status(now).unwrap().usable);
    }
    h.update_telemetry(TelemetrySample::from_host_window(30, Some(w)), now)
        .unwrap();
    assert!(!h.telemetry_status(w.valid_until).unwrap().usable);
    assert!(matches!(
        h.update_telemetry(
            TelemetrySample::from_host_window(31, Some(w)),
            w.valid_until
        ),
        Err(AdmissionError::StaleTelemetry)
    ));
}

#[test]
fn host_window_loss_defers_reserved_effect_and_preserves_original() {
    let (h, now) = host();
    let w = raw_window(now);
    let original = || binding(1, 11, 1, now);
    let mut relay = demand(false);
    relay.hub = r(1, 128, 0);
    let publish = |generation, reading| {
        h.update_telemetry(TelemetrySample::from_host_window(generation, reading), now)
            .unwrap()
    };
    publish(2, Some(w));
    let mut grant = admitted(h.try_admit(original(), relay, now));
    publish(3, None);
    assert!(matches!(
        grant.begin_effect(now),
        Err(AdmissionError::TelemetryRequired)
    ));
    assert_eq!(h.snapshot().unwrap().active, 1);
    publish(
        4,
        Some(HostWindow {
            hub: Resources::default(),
            ..w
        }),
    );
    assert!(
        matches!(grant.begin_effect(now),Err(AdmissionError::Busy(b)) if b.reason==BusyReason::HubCapacity)
    );
    publish(5, Some(w));
    grant.begin_effect(now).unwrap();
    publish(6, None);
    grant.settle(Settlement::Completed, now).unwrap();
    publish(7, Some(w));
    assert!(matches!(
        h.try_admit(original(), relay, now),
        Ok(Admission::Duplicate(_))
    ));
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn physical_device_alias_cannot_bypass_expensive_work_exclusion() {
    let (h, now) = host();
    let _first = admitted(h.try_admit(binding(1, 11, 1, now), demand(true), now));
    assert!(
        matches!(
            h.try_admit(binding(1, 12, 2, now), demand(true), now),
            Err(AdmissionError::Busy(_))
        ),
        "second expensive effect on same physical device must be denied even for another target"
    );
}
#[test]
fn physical_device_aliases_share_device_capacity() {
    let (h, now) = host();
    let _first = admitted(h.try_admit(binding(1, 11, 1, now), demand(false), now));
    let _second = admitted(h.try_admit(binding(1, 12, 2, now), demand(false), now));
    assert!(
        matches!(
            h.try_admit(binding(1, 13, 3, now), demand(false), now),
            Err(AdmissionError::Busy(_))
        ),
        "aggregate capacity of physical device must include all targets"
    );
}
#[test]
fn independent_devices_can_hold_expensive_work() {
    let (h, now) = host();
    let _first = admitted(h.try_admit(binding(1, 11, 1, now), demand(true), now));
    let _second = admitted(h.try_admit(binding(2, 12, 2, now), demand(true), now));
    assert_eq!(h.snapshot().unwrap().active, 2);
}
#[test]
fn concurrent_same_device_claim_has_one_winner() {
    let (h, now) = host();
    let barrier = Arc::new(Barrier::new(3));
    let mut jobs = Vec::new();
    for i in [1u8, 2] {
        let h = h.clone();
        let b = barrier.clone();
        jobs.push(std::thread::spawn(move || {
            b.wait();
            matches!(
                h.try_admit(binding(1, 10 + i, i, now), demand(true), now),
                Ok(Admission::Admitted(_))
            )
        }));
    }
    barrier.wait();
    let winners = jobs
        .into_iter()
        .map(|j| usize::from(j.join().unwrap()))
        .sum::<usize>();
    assert_eq!(
        winners, 1,
        "one physical device reservation across concurrent aliases"
    );
}

#[test]
fn recovery_receipt_from_another_host_cannot_release_uncertain_capacity() {
    let (h1, now) = host();
    let (h2, _) = host();
    let b = binding(1, 11, 1, now);
    let mut g1 = admitted(h1.try_admit(b.clone(), demand(true), now));
    let mut g2 = admitted(h2.try_admit(b.clone(), demand(true), now));
    g1.begin_effect(now).unwrap();
    g2.begin_effect(now).unwrap();
    let r1 = g1.retain_uncertain().unwrap();
    let r2 = g2.retain_uncertain().unwrap();
    let wrong = h2.resolve_receipt(&r1, UncertainResolution::ConfirmedNoEffect, now);
    println!(
        "foreign_receipt_accepted={} active={}",
        wrong.is_ok(),
        h2.snapshot().unwrap().active
    );
    assert!(
        wrong.is_err(),
        "receipt from another admission instance cannot settle actual local work"
    );
    assert_eq!(h2.snapshot().unwrap().uncertain, 1);
    h2.resolve_receipt(&r2, UncertainResolution::RecoveredAndSettled, now)
        .unwrap();
    assert_eq!(h2.snapshot().unwrap().active, 0);
    assert_eq!(h1.snapshot().unwrap().uncertain, 1);
}
#[test]
fn local_recovery_still_releases_exactly_once() {
    let (h, now) = host();
    let mut g = admitted(h.try_admit(binding(1, 11, 1, now), demand(true), now));
    g.begin_effect(now).unwrap();
    let receipt = g.retain_uncertain().unwrap();
    h.resolve_receipt(&receipt, UncertainResolution::RecoveredAndSettled, now)
        .unwrap();
    assert!(h
        .resolve_receipt(&receipt, UncertainResolution::RecoveredAndSettled, now)
        .is_err());
    assert_eq!(h.snapshot().unwrap().active, 0);
}
#[test]
fn withheld_effect_after_headroom_loss_and_explicit_settlement() {
    let (h, now) = host();
    let mut g = admitted(h.try_admit(binding(1, 11, 1, now), demand(true), now));
    h.update_telemetry(TelemetrySample::unknown(2), now)
        .unwrap();
    let mut effects = 0usize;
    if g.begin_effect(now).is_ok() {
        effects += 1;
    }
    assert_eq!(effects, 0);
    g.settle(Settlement::NotStarted, now).unwrap();
    assert_eq!(h.snapshot().unwrap().active, 0);
}
#[test]
fn external_pressure_with_empty_queue_defers_then_dispatches_one_original() {
    let (h, now) = host();
    let sample = |generation, available, load| {
        TelemetrySample::calibrated(
            generation,
            now + Duration::from_secs(60),
            available,
            r(4, 2048, 2),
            MeasuredCpu::from_per_mille(100),
            Some(NormalizedLoadPerCore::from_milli_per_core(load)),
        )
    };
    let original = || binding(1, 11, 1, now);
    let mut effects = 0;
    assert_eq!(h.snapshot().unwrap().active, 0);
    h.update_telemetry(sample(2, Resources::default(), 3083), now)
        .unwrap();
    let busy = match h.try_admit(original(), demand(false), now) {
        Err(AdmissionError::Busy(b)) => b,
        _ => panic!("expected busy before any local work"),
    };
    assert_eq!(busy.reason, BusyReason::HostCapacity);
    assert!(busy.retry_after > Duration::ZERO);
    assert_eq!(h.snapshot().unwrap().active, 0);
    let later = now + Duration::from_secs(1);
    h.update_telemetry(sample(3, r(8, 4096, 4), 535), later)
        .unwrap();
    let mut grant = admitted(h.try_admit(original(), demand(false), later));
    h.update_telemetry(sample(4, Resources::default(), 3083), later)
        .unwrap();
    assert!(matches!(
        grant.begin_effect(later),
        Err(AdmissionError::Busy(_))
    ));
    assert_eq!(effects, 0);
    h.update_telemetry(sample(5, r(8, 4096, 4), 535), later)
        .unwrap();
    grant.begin_effect(later).unwrap();
    effects += 1;
    grant.settle(Settlement::Completed, later).unwrap();
    assert!(matches!(
        h.try_admit(original(), demand(false), later),
        Ok(Admission::Duplicate(_))
    ));
    assert_eq!(effects, 1);
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn pressure_positive_envelope_at_external_overload() {
    let (h, t) = guarded();
    let sample = TelemetrySample::calibrated(
        2,
        t + Duration::from_secs(2),
        r(8, 4096, 4),
        r(4, 2048, 2),
        MeasuredCpu::from_per_mille(100),
        Some(NormalizedLoadPerCore::from_milli_per_core(3083)),
    );
    h.update_telemetry(sample, t).unwrap();
    assert!(
        matches!(
            h.try_admit(binding(8, 8, 8, t), demand(false), t),
            Err(AdmissionError::Busy(_))
        ),
        "external overload admitted a new original"
    );
}

// Example host calibration only. Production thresholds must come from that host.
fn cpu(n: u16) -> MeasuredCpu {
    MeasuredCpu::from_per_mille(n).unwrap()
}
fn load(n: u32) -> NormalizedLoadPerCore {
    NormalizedLoadPerCore::from_milli_per_core(n)
}
fn limits() -> HostPressureLimits {
    HostPressureLimits::new(cpu(600), cpu(900), load(650), load(1000)).unwrap()
}
fn guarded() -> (Arc<HostAdmission>, Instant) {
    let h = HostAdmission::shared(config()).unwrap();
    h.install_pressure_limits(limits()).unwrap();
    (h, Instant::now())
}
fn reading(n: u64, t: Instant, c: u16, l: u32) -> TelemetrySample {
    TelemetrySample::calibrated(
        n,
        t + Duration::from_secs(2),
        r(8, 4096, 4),
        r(4, 2048, 2),
        Some(cpu(c)),
        Some(load(l)),
    )
}
fn blocked(h: &Arc<HostAdmission>, t: Instant) {
    assert!(matches!(
        h.try_admit(binding(8, 8, 8, t), demand(false), t),
        Err(AdmissionError::Busy(_))
    ));
}
#[test]
fn pressure_limits_are_calibrated_and_fixed_before_sampling() {
    assert!(HostPressureLimits::new(cpu(900), cpu(900), load(2), load(4)).is_none());
    assert!(HostPressureLimits::new(cpu(300), cpu(700), load(4), load(3)).is_none());
    let (h, _) = guarded();
    assert_eq!(
        h.install_pressure_limits(limits()),
        Err(AdmissionError::InvalidTransition)
    );
    let (existing, _) = host();
    assert_eq!(
        existing.install_pressure_limits(limits()),
        Err(AdmissionError::InvalidTransition)
    );
}
#[test]
fn pressure_blocks_real_reservation_and_rechecks_before_effect() {
    let (h, t) = guarded();
    h.update_telemetry(reading(1, t, 100, 3083), t).unwrap();
    blocked(&h, t);
    let s = h.telemetry_status(t).unwrap();
    assert_eq!(
        (s.measured_cpu, s.normalized_load),
        (Some(cpu(100)), Some(load(3083)))
    );
    assert_eq!(h.snapshot().unwrap().active, 0);
    h.update_telemetry(reading(2, t, 600, 535), t).unwrap();
    let mut g = admitted(h.try_admit(binding(1, 2, 3, t), demand(false), t));
    h.update_telemetry(reading(3, t, 900, 100), t).unwrap();
    assert!(matches!(g.begin_effect(t), Err(AdmissionError::Busy(_))));
    assert_eq!(h.snapshot().unwrap().active, 1);
    assert!(matches!(
        h.try_admit(binding(1, 2, 3, t), demand(false), t),
        Ok(Admission::Duplicate(_))
    ));
    h.update_telemetry(reading(4, t, 601, 100), t).unwrap();
    blocked(&h, t);
    h.update_telemetry(reading(5, t, 600, 650), t).unwrap();
    g.begin_effect(t).unwrap();
    h.update_telemetry(reading(6, t, 200, 1000), t).unwrap();
    blocked(&h, t);
    g.settle(Settlement::Completed, t).unwrap();
    assert_eq!(h.snapshot().unwrap().active, 0);
    assert!(matches!(
        h.try_admit(binding(1, 2, 3, t), demand(false), t),
        Ok(Admission::Duplicate(_))
    ));
}
#[test]
fn pressure_band_requires_unbroken_fresh_evidence() {
    for queried in [false, true] {
        let (h, t) = guarded();
        h.update_telemetry(reading(1, t, 650, 700), t).unwrap();
        blocked(&h, t);
        h.update_telemetry(reading(2, t, 600, 650), t).unwrap();
        h.update_telemetry(reading(3, t, 899, 999), t).unwrap();
        let g = admitted(h.try_admit(binding(1, 1, 1, t), demand(false), t));
        g.settle(Settlement::NotStarted, t).unwrap();
        let u = t + Duration::from_secs(2);
        if queried {
            assert!(!h.telemetry_status(u).unwrap().usable);
        }
        h.update_telemetry(reading(4, u, 700, 700), u).unwrap();
        blocked(&h, u);
        assert_eq!(
            h.update_telemetry(reading(3, u, 10, 10), u),
            Err(AdmissionError::StaleTelemetry)
        );
        blocked(&h, u);
    }
}
#[test]
fn pressure_missing_measurements_invalidate_and_require_low_readings() {
    for missing in 0..5 {
        let (h, t) = guarded();
        h.update_telemetry(reading(1, t, 100, 100), t).unwrap();
        let mut s = reading(2, t, 100, 100);
        match missing {
            0 => s.normalized_load = None,
            1 => s.measured_cpu = None,
            2 => s = TelemetrySample::unknown(2),
            3 => s = TelemetrySample::stale(2),
            _ => s.valid_until = Some(t),
        }
        let expected = match missing {
            0 | 1 => Err(AdmissionError::TelemetryRequired),
            4 => Err(AdmissionError::StaleTelemetry),
            _ => Ok(()),
        };
        assert_eq!(h.update_telemetry(s, t), expected);
        assert!(!h.telemetry_status(t).unwrap().usable);
        assert!(matches!(
            h.try_admit(binding(1, 2, 3, t), demand(false), t),
            Err(AdmissionError::TelemetryRequired)
        ));
        h.update_telemetry(reading(3, t, 500, 651), t).unwrap();
        blocked(&h, t);
    }
}
#[test]
fn pressure_never_expands_a_smaller_hub_envelope() {
    let (h, t) = guarded();
    let mut small = reading(1, t, 100, 100);
    small.calibrated_hub = Resources::default();
    h.update_telemetry(small, t).unwrap();
    let mut relay = demand(false);
    relay.hub = r(1, 128, 0);
    assert!(matches!(
        h.try_admit(binding(1, 2, 3, t), relay, t),
        Err(AdmissionError::Busy(Busy {
            reason: BusyReason::HubCapacity,
            ..
        }))
    ));
    h.update_telemetry(reading(2, t, 100, 100), t).unwrap();
    let mut g = admitted(h.try_admit(binding(1, 2, 3, t), relay, t));
    h.update_telemetry(reading(3, t, 100, 3083), t).unwrap();
    assert!(matches!(g.begin_effect(t), Err(AdmissionError::Busy(_))));
    g.settle(Settlement::NotStarted, t).unwrap();
}

#[test]
fn pressure_requires_measured_values_even_when_other_profiles_allow_estimates() {
    let mut cfg = config();
    cfg.telemetry_policy = TelemetryPolicy::AllowCapabilityQualified;
    let h = HostAdmission::shared(cfg).unwrap();
    let t = Instant::now();
    h.install_pressure_limits(limits()).unwrap();
    h.update_telemetry(reading(1, t, 100, 100), t).unwrap();
    let estimated = TelemetrySample::capability_qualified(
        2,
        t + Duration::from_secs(2),
        r(4, 2048, 2),
        r(2, 1024, 1),
    );
    assert_eq!(
        h.update_telemetry(estimated, t),
        Err(AdmissionError::TelemetryRequired)
    );
    assert!(!h.telemetry_status(t).unwrap().usable);
    h.update_telemetry(reading(3, t, 601, 100), t).unwrap();
    blocked(&h, t);
    h.update_telemetry(reading(4, t, 600, 650), t).unwrap();
    let g = admitted(h.try_admit(binding(1, 1, 1, t), demand(false), t));
    g.settle(Settlement::NotStarted, t).unwrap();
}
#[test]
fn pressure_refuses_empty_demand_and_forward_only_work_under_load() {
    let (h, t) = guarded();
    h.update_telemetry(reading(1, t, 100, 3083), t).unwrap();
    let mut cost = demand(false);
    cost.local = Resources::default();
    assert!(matches!(
        h.try_admit(binding(1, 1, 1, t), cost, t),
        Err(AdmissionError::InvalidDemand)
    ));
    cost.hub = r(1, 128, 0);
    assert!(matches!(
        h.try_admit(binding(1, 1, 1, t), cost, t),
        Err(AdmissionError::Busy(_))
    ));
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn raw_cpu_spike_holds_the_original_until_fresh_recovery() {
    let (h, now) = guarded();
    let original = || binding(1, 11, 1, now);
    let mut relay = demand(false);
    relay.hub = r(1, 128, 0);
    let window = |busy| {
        let mut w = raw_window(now);
        w.end = HostCpuCounters {
            busy_ticks: w.start.busy_ticks + busy,
            total_ticks: w.start.total_ticks + 10_000,
        };
        w.load_micros = 400_000;
        Some(w)
    };
    let publish = |generation, w| {
        h.update_telemetry(TelemetrySample::from_host_window(generation, w), now)
            .unwrap()
    };
    publish(1, window(1_000));
    let mut grant = admitted(h.try_admit(original(), relay, now));
    // 899.1 per mille must round up to the stop threshold despite light load.
    publish(2, window(8_991));
    assert!(matches!(
        grant.begin_effect(now),
        Err(AdmissionError::Busy(_))
    ));
    publish(3, None);
    assert!(matches!(
        grant.begin_effect(now),
        Err(AdmissionError::TelemetryRequired)
    ));
    publish(4, window(6_001));
    assert!(matches!(
        grant.begin_effect(now),
        Err(AdmissionError::Busy(_))
    ));
    assert_eq!(h.snapshot().unwrap().active, 1);
    publish(5, window(6_000));
    grant.begin_effect(now).unwrap();
    grant.settle(Settlement::Completed, now).unwrap();
    assert_eq!(h.snapshot().unwrap().active, 0);
    assert!(matches!(
        h.try_admit(original(), relay, now),
        Ok(Admission::Duplicate(_))
    ));
}

#[test]
fn pressure_with_recovery_reserve_distinguishes_busy_from_missing_data() {
    let h = HostAdmission::shared_with_recovery_reserve(config(), r(1, 64, 0)).unwrap();
    h.install_pressure_limits(limits()).unwrap();
    let t = Instant::now();
    let target =
        AuthenticatedTarget::from_authenticated_parts([1; 32], [11; 32], [1; 32], [7; 32], 1)
            .unwrap();
    let query = RecoveryQuery::new(target, [9; 32], [1; 16], t + Duration::from_secs(30)).unwrap();
    let busy = |e: AdmissionError| {
        assert!(
            matches!(
                e,
                AdmissionError::Busy(Busy {
                    reason: BusyReason::HostCapacity,
                    ..
                })
            ),
            "expected host capacity, got {e:?}"
        );
    };
    h.update_telemetry(reading(1, t, 100, 100), t).unwrap();
    let mut held = admitted(h.try_admit(binding(2, 2, 2, t), demand(false), t));
    h.update_telemetry(reading(2, t, 900, 100), t).unwrap();
    assert!(h.telemetry_status(t).unwrap().usable);
    busy(
        h.run_recovery_query(&query, || panic!("query over budget"))
            .unwrap_err(),
    );
    busy(held.begin_effect(t).unwrap_err());
    busy(
        h.try_admit(binding(3, 3, 3, t), demand(false), t)
            .err()
            .expect("host must defer"),
    );
    assert_eq!(h.snapshot().unwrap().active, 1);
    h.update_telemetry(TelemetrySample::unknown(3), t).unwrap();
    assert_eq!(held.begin_effect(t), Err(AdmissionError::TelemetryRequired));
    assert_eq!(
        h.run_recovery_query(&query, || 91),
        Err(AdmissionError::TelemetryRequired)
    );
    h.update_telemetry(reading(4, t, 700, 100), t).unwrap();
    busy(h.run_recovery_query(&query, || 91).unwrap_err());
    h.update_telemetry(reading(5, t, 600, 100), t).unwrap();
    assert_eq!(h.run_recovery_query(&query, || 91).unwrap(), 91);
    held.begin_effect(t).unwrap();
    held.settle(Settlement::Completed, t).unwrap();
    assert_eq!(h.snapshot().unwrap().active, 0);
    assert!(matches!(
        h.try_admit(binding(2, 2, 2, t), demand(false), t),
        Ok(Admission::Duplicate(_))
    ));
}

#[test]
fn a_partial_recovery_reserve_never_authorizes_even_a_zero_byte_request() {
    for configured in [false, true] {
        let reserve = r(1, 64, 0);
        let h = HostAdmission::shared_with_recovery_reserve(config(), reserve).unwrap();
        if configured {
            h.install_pressure_limits(limits()).unwrap();
        }
        let t = Instant::now();
        let target =
            AuthenticatedTarget::from_authenticated_parts([1; 32], [11; 32], [1; 32], [7; 32], 1)
                .unwrap();
        let query =
            RecoveryQuery::new(target, [9; 32], [1; 16], t + Duration::from_secs(30)).unwrap();
        let mut zero_bytes = demand(false);
        zero_bytes.local = r(1, 0, 0);
        let publish = |n, capacity| {
            let mut s = reading(n, t, 100, 100);
            s.calibrated_host = capacity;
            h.update_telemetry(s, t).unwrap();
        };
        let attempt = |time| h.try_admit(binding(3, 3, 3, time), zero_bytes, time);
        let busy = |result: Result<Admission, AdmissionError>| {
            assert!(matches!(
                result,
                Err(AdmissionError::Busy(Busy {
                    reason: BusyReason::HostCapacity,
                    ..
                }))
            ));
        };
        publish(1, r(8, 63, 4));
        busy(attempt(t));
        assert!(matches!(
            h.run_recovery_query(&query, || panic!("partial reserve")),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            }))
        ));
        publish(2, reserve);
        busy(attempt(t));
        assert_eq!(h.run_recovery_query(&query, || 91).unwrap(), 91);
        publish(3, r(2, 64, 0));
        let mut held = admitted(attempt(t));
        publish(4, r(8, 63, 4));
        assert!(matches!(
            held.begin_effect(t),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            }))
        ));
        let expired = t + Duration::from_secs(2);
        assert_eq!(
            held.begin_effect(expired),
            Err(AdmissionError::TelemetryRequired)
        );
        held.settle(Settlement::NotStarted, expired).unwrap();
        assert_eq!(h.snapshot().unwrap().active, 0);
    }
}
#[test]
fn component_window_rejects_a_masked_reset_before_a_reserved_effect() {
    let (h, now) = host();
    let first = CpuTickSnapshot {
        source_epoch: 7,
        logical_cores: 4,
        ticks: [10, 20, 0, 100],
    };
    let sample = |generation, end| {
        TelemetrySample::from_host_window(
            generation,
            HostWindow::from_cpu_ticks(
                first,
                end,
                3_000_001,
                now + Duration::from_secs(1),
                r(8, 4096, 4),
                r(4, 2048, 2),
            ),
        )
    };
    let valid = CpuTickSnapshot {
        ticks: [11, 22, 1, 104],
        ..first
    };
    let s = sample(2, valid);
    assert_eq!(s.measured_cpu.unwrap().get(), 500);
    assert_eq!(s.normalized_load.unwrap().get(), 751);
    assert_eq!(s.valid_until, Some(now + Duration::from_secs(1)));
    h.update_telemetry(s, now).unwrap();
    let original = || binding(1, 11, 1, now);
    let mut grant = admitted(h.try_admit(original(), demand(false), now));
    // Total and busy both increase despite a rollback in the user counter.
    let reset = CpuTickSnapshot {
        ticks: [9, 24, 0, 103],
        ..first
    };
    h.update_telemetry(sample(3, reset), now).unwrap();
    assert!(!h.telemetry_status(now).unwrap().usable);
    assert!(matches!(
        grant.begin_effect(now),
        Err(AdmissionError::TelemetryRequired)
    ));
    for (g, end) in [
        (
            4,
            CpuTickSnapshot {
                source_epoch: 8,
                ..valid
            },
        ),
        (
            5,
            CpuTickSnapshot {
                logical_cores: 8,
                ..valid
            },
        ),
    ] {
        assert_eq!(sample(g, end).validity, TelemetryValidity::Unknown);
    }
    h.update_telemetry(sample(6, valid), now).unwrap();
    grant.begin_effect(now).unwrap();
    grant.settle(Settlement::Completed, now).unwrap();
    assert!(matches!(
        h.try_admit(original(), demand(false), now),
        Ok(Admission::Duplicate(_))
    ));
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn component_window_matches_recorded_imac_ticks() {
    let start = CpuTickSnapshot {
        source_epoch: 1,
        logical_cores: 10,
        ticks: [63467180, 25207660, 0, 586437201],
    };
    let end = CpuTickSnapshot {
        ticks: [63467250, 25207703, 0, 586438279],
        ..start
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    let w = HostWindow::from_cpu_ticks(
        start,
        end,
        3_180_665,
        deadline,
        Resources::default(),
        Resources::default(),
    );
    let sample = TelemetrySample::from_host_window(9, w);
    assert_eq!(sample.measured_cpu.unwrap().get(), 95);
    assert_eq!(sample.normalized_load.unwrap().get(), 319);
    assert_eq!(sample.calibrated_host, Resources::default());
    assert_eq!(sample.calibrated_hub, Resources::default());
}

#[test]
fn delayed_native_sample_cannot_extend_a_held_grant() {
    let (host, t) = guarded();
    let second = Duration::from_secs(1);
    let sample = |generation, end: Instant, age, busy: u64| {
        let observation = |observed_at, ticks| NativeCpuObservation {
            counters: CpuTickSnapshot {
                source_epoch: 1,
                logical_cores: 1,
                ticks,
            },
            observed_at,
            load_micros: 100_000,
        };
        NativeTelemetryConfig {
            generation,
            max_window: second,
            max_sample_age: age,
            calibrated_host: config().host_capacity,
            calibrated_hub: config().hub_capacity,
            observations: Some((
                observation(end - second, [0; 4]),
                observation(end, [busy, 0, 0, 100 - busy]),
            )),
        }
    };
    let first = t + second;
    let now = first + 2 * second;
    sample(1, first, 5 * second, 10)
        .publish_to(&host, first)
        .unwrap();
    let mut held = admitted(host.try_admit(binding(1, 2, 3, first), demand(false), first));

    // The previous reading would still be valid. Its replacement arrived
    // exactly at expiry and must invalidate it before the first effect.
    sample(2, now - second, second, 10)
        .publish_to(&host, now)
        .unwrap();
    assert_eq!(
        held.begin_effect(now),
        Err(AdmissionError::TelemetryRequired)
    );
    assert_eq!(
        sample(1, now, second, 10).publish_to(&host, now),
        Err(AdmissionError::StaleTelemetry)
    );
    assert_eq!(
        held.begin_effect(now),
        Err(AdmissionError::TelemetryRequired)
    );

    // A mid-band reading cannot reopen admission after losing continuity.
    sample(3, now, second, 70).publish_to(&host, now).unwrap();
    assert!(matches!(
        held.begin_effect(now),
        Err(AdmissionError::Busy(_))
    ));
    assert_eq!(host.snapshot().unwrap().active, 1);
    let fresh = now + second;
    sample(4, fresh, second, 10)
        .publish_to(&host, fresh)
        .unwrap();
    held.begin_effect(fresh).unwrap();
    held.settle(Settlement::Completed, fresh).unwrap();
    assert_eq!(host.snapshot().unwrap().active, 0);
    assert!(matches!(
        host.try_admit(binding(1, 2, 3, first), demand(false), fresh),
        Ok(Admission::Duplicate(_))
    ));
}

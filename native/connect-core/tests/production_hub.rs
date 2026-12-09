use rdc_connect_core::runtime_admission::{production::*, *};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
fn units(n: u64) -> Resources {
    Resources {
        work_units: n,
        buffered_bytes: n * 4096,
        expensive_ops: 0,
    }
}
fn sample(h: &HostAdmission, g: u64, host: u64, hub: u64) {
    let now = Instant::now();
    h.update_telemetry(
        TelemetrySample::calibrated(
            g,
            now + Duration::from_secs(10),
            units(host),
            units(hub),
            None,
            None,
        ),
        now,
    )
    .unwrap();
}
fn host() -> Arc<HostAdmission> {
    let h = HostAdmission::shared(AdmissionConfig {
        max_entries: 32,
        max_targets: 8,
        max_sessions: 8,
        per_target_capacity: units(4),
        host_capacity: units(8),
        hub_capacity: units(4),
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30),
        max_operation_lifetime: Duration::from_secs(60),
        busy_retry_after: Duration::from_millis(10),
        max_retry_after: Duration::from_secs(1),
    })
    .unwrap();
    sample(&h, 1, 8, 4);
    h
}
fn leg(d: u8, id: u8) -> CueLeg {
    CueLeg::new(
        AuthenticatedTarget::from_authenticated_parts([d; 32], [id; 32], [id; 32], [1; 32], 1)
            .unwrap(),
        [id; 16],
        Instant::now() + Duration::from_secs(20),
        b"preview",
    )
    .unwrap()
}
fn pair() -> Vec<CueLeg> {
    vec![leg(1, 1), leg(2, 2)]
}
#[test]
fn simultaneous_distinct_targets_preserve_order_and_do_not_replay() {
    let h = host();
    let legs = pair();
    let start = (Mutex::new(0), Condvar::new());
    let results = dispatch(
        &h,
        &legs,
        |_, _| true,
        |i, _| {
            let mut count = start.0.lock().unwrap();
            *count += 1;
            start.1.notify_all();
            let (count, wait) = start
                .1
                .wait_timeout_while(count, Duration::from_secs(2), |n| *n < 2)
                .unwrap();
            assert!(!wait.timed_out() && *count == 2);
            if i == 0 {
                Delivery::Confirmed
            } else {
                Delivery::NoEffect
            }
        },
    )
    .unwrap();
    assert!(matches!(
        results.as_slice(),
        [Outcome::Confirmed, Outcome::NoEffect]
    ));
    assert!(matches!(
        dispatch(&h, &legs, |_, _| true, |_, _| panic!()),
        Err(Reject::Duplicate)
    ));
    assert_eq!(h.snapshot().unwrap().active, 0);
}
#[test]
fn aggregate_shortfall_never_starts_the_first_device() {
    for (cpu, relay) in [(3, 4), (8, 1)] {
        let h = host();
        sample(&h, 2, cpu, relay);
        assert!(matches!(
            dispatch(&h, &pair(), |_, _| true, |_, _| panic!()),
            Err(Reject::Admission(AdmissionError::Busy(_)))
        ));
        assert_eq!(h.snapshot().unwrap().active, 0);
    }
}
#[test]
fn aliases_of_one_physical_device_and_denied_groups_do_nothing() {
    let h = host();
    assert!(matches!(
        dispatch(&h, &[leg(1, 1), leg(1, 2)], |_, _| true, |_, _| panic!()),
        Err(Reject::RepeatedDevice)
    ));
    assert!(matches!(
        dispatch(&h, &pair(), |i, _| i == 0, |_, _| panic!()),
        Err(Reject::Denied)
    ));
    assert!(matches!(
        dispatch(&h, &vec![leg(1, 1); 9], |_, _| true, |_, _| panic!()),
        Err(Reject::Size)
    ));
    assert_eq!(h.snapshot().unwrap().active, 0);
}
#[test]
fn revoked_leg_stays_idle_and_uncertain_delivery_keeps_capacity() {
    let h = host();
    let n = AtomicUsize::new(0);
    let results = dispatch(
        &h,
        &pair(),
        |i, _| i == 1 || n.fetch_add(1, Ordering::SeqCst) == 0,
        |i, _| {
            assert_eq!(i, 1);
            Delivery::Unknown
        },
    )
    .unwrap();
    assert!(matches!(
        results.as_slice(),
        [Outcome::NotStarted, Outcome::Uncertain]
    ));
    let s = h.snapshot().unwrap();
    assert_eq!((s.active, s.uncertain), (1, 1));
    assert!(matches!(
        dispatch(&h, &[leg(3, 3), leg(2, 4)], |_, _| true, |_, _| panic!()),
        Err(Reject::Admission(AdmissionError::Busy(_)))
    ));
    assert_eq!(h.snapshot().unwrap().active, 1);
}
#[test]
fn pressure_change_before_forwarding_blocks_both() {
    let h = host();
    let n = AtomicUsize::new(0);
    let results = dispatch(
        &h,
        &pair(),
        |_, _| {
            if n.fetch_add(1, Ordering::SeqCst) >= 2 {
                let _ = h.update_telemetry(TelemetrySample::unknown(2), Instant::now());
            }
            true
        },
        |_, _| panic!("unexpected effect"),
    )
    .unwrap();
    assert!(matches!(
        results.as_slice(),
        [Outcome::Blocked(_), Outcome::Blocked(_)]
    ));
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn rejected_group_leaves_no_original_and_can_be_admitted_after_headroom_returns() {
    let h = host();
    let legs = pair();
    sample(&h, 2, 8, 1);
    for _ in 0..40 {
        assert!(matches!(
            dispatch(&h, &legs, |_, _| true, |_, _| panic!()),
            Err(Reject::Admission(AdmissionError::Busy(_)))
        ));
    }
    assert_eq!(h.snapshot().unwrap().entries, 0);
    sample(&h, 3, 8, 4);
    assert_eq!(
        dispatch(&h, &legs, |_, _| true, |_, _| Delivery::Confirmed).unwrap(),
        vec![Outcome::Confirmed, Outcome::Confirmed]
    );
}
#[test]
fn other_class_on_same_device_excludes_the_group_in_both_orders() {
    let h = host();
    let other = WorkDemand {
        local: units(1),
        hub: Resources::default(),
        class: WorkClass {
            id: 9,
            mode: WorkMode::Ordinary,
        },
    };
    let reserve = |id| h.try_admit(leg(1, id).binding().clone(), other, Instant::now());
    let Admission::Admitted(g) = reserve(7).unwrap() else {
        panic!()
    };
    let blocked = dispatch(&h, &pair(), |_, _| true, |_, _| Delivery::NoEffect);
    g.settle(Settlement::NotStarted, Instant::now()).unwrap();
    assert!(matches!(
        blocked,
        Err(Reject::Admission(AdmissionError::Busy(_)))
    ));
    let out = dispatch(
        &h,
        &pair(),
        |_, _| true,
        |i, _| {
            if i == 0 {
                assert!(matches!(reserve(8), Err(AdmissionError::Busy(_))))
            }
            Delivery::Confirmed
        },
    )
    .unwrap();
    assert!(matches!(
        out.as_slice(),
        [Outcome::Confirmed, Outcome::Confirmed]
    ));
}

#[test]
fn translate_a_shared_cue_across_four_unrelated_clock_epochs() {
    use rdc_connect_core::runtime_admission::production::timing::*;
    let offsets = [0, 6_474_000, 14_000_000, 900_000_000];
    let samples = offsets.map(|offset| ClockSample {
        sent_us: 100,
        received_us: 105,
        peer_us: 102 + offset,
        drift_ppm: 10,
        jitter_us: 4,
    });
    let plan = schedule(&samples, 120, 10_000, 10_000, 16).unwrap();
    for (s, offset) in plan.iter().zip(offsets) {
        assert_eq!(s.target_us() - offset, 10_000);
        assert_eq!(s.uncertainty_us(), 8);
    }
    assert!(schedule(&samples, 120, 10_000, 10_000, 15).is_none());
    assert!(schedule(&samples, 120, 10_000, 9_899, 16).is_none());
    assert!(schedule(&samples, 120, 120, 10_000, 16).is_none());
}

#[test]
fn stale_invalid_or_unrepresentable_timing_rejects_the_group() {
    use rdc_connect_core::runtime_admission::production::timing::*;
    let s = ClockSample {
        sent_us: 100,
        received_us: 110,
        peer_us: 0,
        drift_ppm: 0,
        jitter_us: 0,
    };
    for invalid in [
        ClockSample { sent_us: 111, ..s },
        ClockSample {
            received_us: 121,
            ..s
        },
        ClockSample {
            peer_us: u64::MAX,
            ..s
        },
        ClockSample {
            drift_ppm: 1_000_000,
            ..s
        },
        ClockSample {
            jitter_us: u64::MAX,
            ..s
        },
    ] {
        assert!(schedule(&[s, invalid], 120, 200, 200, u64::MAX).is_none());
    }
    let slow = ClockSample { jitter_us: 90, ..s };
    assert!(schedule(&[s, slow, s, slow], 120, 200, 200, 189).is_none());
    assert!(schedule(&[s, slow, s, slow], 120, 200, 200, 190).is_some());
}

#[test]
fn late_cues_are_withheld_even_when_the_operation_deadline_is_still_open() {
    use rdc_connect_core::runtime_admission::production::timing::*;
    let s = ClockSample {
        sent_us: 0,
        received_us: 0,
        peer_us: 6_474_000,
        drift_ppm: 0,
        jitter_us: 20_000,
    };
    let plan = schedule(&[s, s], 1, 100_000, 150_000, 40_000).unwrap();
    let cue = plan[0];
    assert_eq!(
        cue.window(6_573_999),
        Window::Wait(Duration::from_micros(1))
    );
    assert_eq!(cue.window(6_574_000), Window::Due);
    assert_eq!(cue.window(6_594_000), Window::Due);
    assert_eq!(cue.window(6_594_001), Window::Missed);
    for observed in [154029, 165777, 185244, 172864] {
        assert_eq!(cue.window(6_474_000 + observed), Window::Missed);
    }
    let overflow = ClockSample {
        peer_us: u64::MAX - 100_000,
        ..s
    };
    assert!(schedule(&[s, overflow], 1, 100_000, 150_000, 40_000).is_none());
}

#[test]
fn a_four_way_cue_preserves_distinct_target_times_and_per_device_delivery() {
    use rdc_connect_core::runtime_admission::production::timing::*;
    let h = host();
    let offsets = [0, 6_474_000, 11_000_000, 100_000_000];
    let samples = offsets.map(|offset| ClockSample {
        sent_us: 0,
        received_us: 0,
        peer_us: offset,
        drift_ppm: 0,
        jitter_us: 20_000,
    });
    let plan = schedule(&samples, 1, 100_000, 150_000, 40_000).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let legs: Vec<_> = plan
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let d = i as u8 + 1;
            CueLeg::new(
                AuthenticatedTarget::from_authenticated_parts(
                    [d; 32], [d; 32], [d; 32], [9; 32], 1,
                )
                .unwrap(),
                [d; 16],
                deadline,
                &s.target_us().to_be_bytes(),
            )
            .unwrap()
        })
        .collect();
    let results = dispatch(
        &h,
        &legs,
        |_, _| true,
        |i, l| {
            let target = u64::from_be_bytes(l.payload().try_into().unwrap());
            assert_eq!(target, plan[i].target_us());
            let observed = offsets[i] + [100_002, 100_100, 120_001, 100_030][i];
            if plan[i].window(observed) == Window::Due {
                Delivery::Confirmed
            } else {
                Delivery::NoEffect
            }
        },
    )
    .unwrap();
    assert_eq!(
        results,
        vec![
            Outcome::Confirmed,
            Outcome::Confirmed,
            Outcome::NoEffect,
            Outcome::Confirmed
        ]
    );
    assert_eq!(h.snapshot().unwrap().active, 0);
}

#[test]
fn slow_clock_and_late_window_are_converted_back_to_hub_time() {
    use rdc_connect_core::runtime_admission::production::timing::*;
    let exact = ClockSample {
        sent_us: 0,
        received_us: 0,
        peer_us: 0,
        drift_ppm: 0,
        jitter_us: 0,
    };
    let slow = ClockSample {
        drift_ppm: 100_000,
        ..exact
    };
    assert!(schedule(&[exact, slow], 1, 1_000_000, 2_000_000, 100_000).is_none());
    assert_eq!(
        schedule(&[exact, slow], 1, 1_000_000, 2_000_000, 111_112).unwrap()[1].uncertainty_us(),
        111_112
    );
    let late = ClockSample {
        jitter_us: 80_000,
        ..slow
    };
    assert!(schedule(&[exact, late], 1, 1_000_000, 2_000_000, 199_999).is_none());
    assert_eq!(
        schedule(&[exact, late], 1, 1_000_000, 2_000_000, 200_000).unwrap()[1].uncertainty_us(),
        200_000
    );
}

#[test]
fn staged_timer_blocks_without_converting_a_wake_to_confirmation() {
    use rdc_connect_core::runtime_admission::production::timing::wait_once;
    use std::time::{Duration, Instant};
    assert_eq!(
        wait_once(Duration::ZERO).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    let due = Instant::now() + Duration::from_millis(2);
    wait_once(Duration::from_millis(2)).unwrap();
    assert!(Instant::now() >= due);
}

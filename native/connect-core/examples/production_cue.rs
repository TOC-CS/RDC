//! Offline host example. Four local clocks use different epochs. No device I/O.
//! Run with cargo run --example production_cue. A missed window is an outcome.
use rdc_connect_core::runtime_admission::{
    production::{
        dispatch,
        timing::{schedule, ClockSample, Window},
        CueLeg, Delivery,
    },
    AdmissionConfig, AuthenticatedTarget, HostAdmission, Resources, TelemetryPolicy,
    TelemetrySample,
};
use std::time::{Duration, Instant};

fn budget(n: u64) -> Resources {
    Resources {
        work_units: n,
        buffered_bytes: n * 4096,
        expensive_ops: 0,
    }
}

fn main() {
    let host = HostAdmission::shared(AdmissionConfig {
        max_entries: 16,
        max_targets: 4,
        max_sessions: 4,
        per_target_capacity: budget(2),
        host_capacity: budget(8),
        hub_capacity: budget(4),
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30),
        max_operation_lifetime: Duration::from_secs(5),
        busy_retry_after: Duration::from_millis(10),
        max_retry_after: Duration::from_secs(1),
    })
    .unwrap();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(2);
    // Synthetic capacity and peer identities are confined to this local example.
    host.update_telemetry(
        TelemetrySample::calibrated(1, deadline, budget(8), budget(4), None, None),
        start,
    )
    .unwrap();
    let epoch = [0, 6_474_000, 13_000_000, 700_000_000];
    let samples = epoch.map(|peer_us| ClockSample {
        sent_us: 0,
        received_us: 0,
        peer_us,
        drift_ppm: 0,
        jitter_us: 20_000,
    });
    let times = schedule(&samples, 1, 150_000, 300_000, 40_000).unwrap();
    let legs: Vec<_> = times
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let d = i as u8 + 1;
            let target = AuthenticatedTarget::from_authenticated_parts(
                [d; 32], [d; 32], [d; 32], [1; 32], 1,
            )
            .unwrap();
            let payload = format!("marker 17 {} {}", t.target_us(), t.latest_us());
            CueLeg::new(target, [d; 16], deadline, payload.as_bytes()).unwrap()
        })
        .collect();
    let results = dispatch(
        &host,
        &legs,
        |_, leg| Instant::now() < leg.binding().deadline(),
        |i, leg| {
            // A real endpoint must also revalidate authority, capacity, clock continuity
            // and operator state immediately before it applies a cue.
            loop {
                let now = Instant::now();
                if now >= leg.binding().deadline() {
                    return Delivery::NoEffect;
                }
                let elapsed = now.duration_since(start).as_micros() as u64;
                match times[i].window(epoch[i] + elapsed) {
                    Window::Wait(delay) => {
                        if let Err(e) =
                            rdc_connect_core::runtime_admission::production::timing::wait_once(
                                delay,
                            )
                        {
                            eprintln!("peer {i} timer failed {e}");
                            return Delivery::NoEffect;
                        }
                    }
                    Window::Missed => {
                        println!("peer {i} withheld at {elapsed} us");
                        return Delivery::NoEffect;
                    }
                    Window::Due => {
                        println!("peer {i} local marker at {elapsed} us");
                        return Delivery::Confirmed;
                    }
                }
            }
        },
    )
    .unwrap();
    println!("Per-target outcomes {results:?}");
    assert_eq!(host.snapshot().unwrap().active, 0);
}

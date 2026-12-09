use rdc_connect_core::runtime_admission::*;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
fn r(work_units: u64) -> Resources {
    Resources {
        work_units,
        buffered_bytes: 4096,
        expensive_ops: 4,
    }
}
fn host(now: Instant, max_sessions: usize) -> Arc<HostAdmission> {
    let cfg = AdmissionConfig {
        max_entries: 8,
        max_targets: 4,
        max_sessions,
        per_target_capacity: r(4),
        host_capacity: r(4),
        hub_capacity: r(2),
        telemetry_policy: TelemetryPolicy::Required,
        replay_retention: Duration::from_secs(30),
        max_operation_lifetime: Duration::from_secs(60),
        busy_retry_after: Duration::from_millis(10),
        max_retry_after: Duration::from_millis(80),
    };
    let h = HostAdmission::shared(cfg.clone()).unwrap();
    h.update_telemetry(
        TelemetrySample::calibrated(
            1,
            now + Duration::from_secs(60),
            cfg.host_capacity,
            cfg.hub_capacity,
            MeasuredCpu::from_per_mille(100),
            None,
        ),
        now,
    )
    .unwrap();
    h
}
fn binding(
    session: [u8; 32],
    route: [u8; 32],
    original: u8,
    payload: u8,
    deadline: Instant,
) -> WorkBinding {
    WorkBinding::new(
        AuthenticatedTarget::from_authenticated_parts([1; 32], [2; 32], session, route, 1).unwrap(),
        OriginalOperation::from_authenticated_parts([original; 16], [payload; 32]).unwrap(),
        deadline,
    )
}
fn demand() -> WorkDemand {
    WorkDemand {
        local: Resources {
            work_units: 1,
            buffered_bytes: 64,
            expensive_ops: 0,
        },
        hub: Resources::default(),
        class: WorkClass {
            id: 1,
            mode: WorkMode::Ordinary,
        },
    }
}
fn admit(h: &Arc<HostAdmission>, b: WorkBinding, now: Instant) -> AdmissionGrant {
    match h.try_admit(b, demand(), now).unwrap() {
        Admission::Admitted(g) => g,
        _ => panic!("expected fresh grant"),
    }
}
#[test]
fn full_session_identity_controls_session_capacity() {
    let now = Instant::now();
    let deadline = now + Duration::from_secs(20);
    let h = host(now, 1);
    let first = [7; 32];
    let mut second = first;
    second[31] = 8;
    let _g = admit(&h, binding(first, [9; 32], 1, 1, deadline), now);
    assert!(matches!(
        h.try_admit(binding(second, [9; 32], 2, 2, deadline), demand(), now),
        Err(AdmissionError::Busy(Busy {
            reason: BusyReason::SessionLimit,
            ..
        }))
    ));
}
#[test]
fn full_route_and_session_identity_required_at_effect_boundary() {
    let now = Instant::now();
    let deadline = now + Duration::from_secs(20);
    let h = host(now, 4);
    let session = [7; 32];
    let route = [9; 32];
    let expected = binding(session, route, 1, 1, deadline);
    let mut g = admit(&h, expected.clone(), now);
    let mut other_session = session;
    other_session[31] = 8;
    let mut other_route = route;
    other_route[31] = 10;
    for mismatch in [
        binding(other_session, route, 1, 1, deadline),
        binding(session, other_route, 1, 1, deadline),
        binding(session, route, 2, 1, deadline),
        binding(session, route, 1, 2, deadline),
        binding(session, route, 1, 1, deadline - Duration::from_secs(1)),
    ] {
        assert!(matches!(
            g.begin_bound_effect(&mismatch, now),
            Err(AdmissionError::BindingMismatch)
        ));
    }
    g.begin_bound_effect(&expected, now).unwrap();
    g.settle(Settlement::Completed, now).unwrap();
    assert_eq!(h.snapshot().unwrap().active, 0);
}
#[test]
fn zero_full_width_identity_or_generation_denied() {
    for (session, route, generation) in [
        ([0; 32], [9; 32], 1),
        ([7; 32], [0; 32], 1),
        ([7; 32], [9; 32], 0),
    ] {
        assert!(matches!(
            AuthenticatedTarget::from_authenticated_parts(
                [1; 32], [2; 32], session, route, generation
            ),
            Err(AdmissionError::InvalidBinding)
        ));
    }
}

#[test]
fn owner_bound_start_denies_foreign_grant_and_underreserved_demand() {
    let now = Instant::now();
    let a = host(now, 4);
    let b = host(now, 4);
    let expected = binding([7; 32], [9; 32], 1, 1, now + Duration::from_secs(20));
    let mut g = admit(&a, expected.clone(), now);
    let mut actual_demand = demand();
    actual_demand.local.work_units += 1;
    let mut effects = 0;
    if b.begin_bound_effect(&mut g, &expected, demand(), now)
        .is_ok()
    {
        effects += 1;
    }
    if a.begin_bound_effect(&mut g, &expected, actual_demand, now)
        .is_ok()
    {
        effects += 1;
    }
    assert_eq!(effects, 0);
    assert_eq!(a.snapshot().unwrap().active, 1);
    assert_eq!(b.snapshot().unwrap().active, 0);
    a.begin_bound_effect(&mut g, &expected, demand(), now)
        .unwrap();
    effects += 1;
    assert!(a
        .begin_bound_effect(&mut g, &expected, demand(), now)
        .is_err());
    g.settle(Settlement::Completed, now).unwrap();
    assert_eq!(effects, 1);
    assert_eq!(a.snapshot().unwrap().active, 0);
}
#[test]
fn owner_bound_start_rechecks_lost_headroom() {
    let now = Instant::now();
    let a = host(now, 4);
    let expected = binding([7; 32], [9; 32], 1, 1, now + Duration::from_secs(20));
    let mut g = admit(&a, expected.clone(), now);
    a.update_telemetry(TelemetrySample::unknown(2), now)
        .unwrap();
    assert!(matches!(
        a.begin_bound_effect(&mut g, &expected, demand(), now),
        Err(AdmissionError::TelemetryRequired)
    ));
    g.settle(Settlement::NotStarted, now).unwrap();
    assert_eq!(a.snapshot().unwrap().active, 0);
}

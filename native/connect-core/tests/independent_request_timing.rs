//! Synthetic clocks only. No network, device authorization or actual timings.
use fast_connect_gate::Scenario;
use rdc_connect_core::benchmark_evidence::{BenchmarkPlan, PlannedAttempt, Provenance};
use rdc_connect_core::request_timing::{PreRouteObservation, RequestLedger};
use rdc_connect_core::route_capture::{AttemptContext, BoundRecord};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CohortKey, EndpointObservation, ObservedOutcome, RawAttempt, RunMode,
    SecurityFlags,
};
use rdc_fc1_discovery::AttemptStage;
use std::time::{Duration, Instant};

fn cohort(scenario: Scenario) -> CohortKey {
    CohortKey {
        run_id: 75,
        scenario,
        cache: CacheState::Warm,
        host: "request-fixture".into(),
        architecture: Architecture::Arm64,
        environment_sha256: "a".repeat(64),
        mode: RunMode::Synthetic,
    }
}
fn ctx() -> AttemptContext {
    AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation: 9,
    }
}
fn ledger(key: CohortKey, ids: impl IntoIterator<Item = u128>, epoch: Instant) -> RequestLedger {
    let plan = BenchmarkPlan::new(
        key,
        ids.into_iter()
            .map(|original_id| PlannedAttempt {
                original_id,
                context: ctx(),
            })
            .collect(),
        Provenance {
            source_sha256: "b".repeat(64),
            artifact_sha256: "c".repeat(64),
            admission_sha256: "d".repeat(64),
        },
    )
    .unwrap();
    RequestLedger::new(plan, epoch)
}
fn pre(outcome: ObservedOutcome) -> PreRouteObservation {
    PreRouteObservation {
        outcome,
        evidence_sha256: "e".repeat(64),
        flags: SecurityFlags::default(),
    }
}
fn bound(id: u128, elapsed: u64) -> BoundRecord {
    BoundRecord {
        context: ctx(),
        raw: RawAttempt {
            original_id: id,
            observation: Some(EndpointObservation {
                original_id: id,
                route_generation: 7,
                outcome: ObservedOutcome::ReadyReported,
                evidence_sha256: "f".repeat(64),
                flags: SecurityFlags::default(),
            }),
            elapsed_us: Some(elapsed),
            attempt_id: 1,
            route_generation: 7,
            start_offset_us: 0,
            stage_intervals_us: vec![
                (AttemptStage::Discovery, None),
                (AttemptStage::RouteValidation, Some(12)),
                (AttemptStage::Connect, Some(20)),
                (AttemptStage::Transport, Some(30)),
                (AttemptStage::Application, Some(40)),
            ],
        },
    }
}
#[test]
fn planned_missing_pending_and_pre_route_terminal_are_retained() {
    let now = Instant::now();
    let mut l = ledger(cohort(Scenario::PairedConnect), [91, 92, 93], now);
    let t = l.begin(92, ctx(), now + Duration::from_nanos(1)).unwrap();
    l.finish_pre_route(
        &t,
        now + Duration::from_nanos(1002),
        pre(ObservedOutcome::Failed),
    )
    .unwrap();
    l.begin(93, ctx(), now + Duration::from_millis(2)).unwrap();
    let r = l.raw_records();
    assert_eq!(
        r.iter().map(|r| r.original_id).collect::<Vec<_>>(),
        vec![91, 92, 93]
    );
    assert_eq!(r[0].started_offset_us, None);
    assert_eq!(r[0].elapsed_us, None);
    assert_eq!(r[1].started_offset_us, Some(1));
    assert_eq!(r[1].elapsed_us, Some(2));
    assert!(r[1].pre_route.is_some() && r[1].bound.is_none());
    assert!(r[2].started_offset_us.is_some() && r[2].elapsed_us.is_none());
    assert!(l.report().is_err());
}
#[test]
fn foreign_duplicate_and_invalid_context_are_nonmutating() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut a = ledger(key.clone(), [1], now);
    let mut b = ledger(key, [1], now);
    let t = a.begin(1, ctx(), now).unwrap();
    let other = b.begin(1, ctx(), now).unwrap();
    assert!(a.begin(1, ctx(), now).is_err());
    assert!(a
        .finish_pre_route(&other, now, pre(ObservedOutcome::Failed))
        .is_err());
    assert!(a
        .finish_pre_route(
            &t,
            now - Duration::from_nanos(1),
            pre(ObservedOutcome::Failed)
        )
        .is_err());
    assert!(a.raw_records()[0].elapsed_us.is_none());
    a.finish_pre_route(&t, now, pre(ObservedOutcome::Cancelled))
        .unwrap();
    assert!(a
        .finish_pre_route(&t, now, pre(ObservedOutcome::Failed))
        .is_err());
    assert!(matches!(
        a.raw_records()[0].pre_route.as_ref().unwrap().outcome,
        ObservedOutcome::Cancelled
    ));
    let mut c = ledger(cohort(Scenario::PairedConnect), [2], now);
    let mut bad = ctx();
    bad.authority_generation += 1;
    assert!(c.begin(2, bad, now).is_err());
    assert!(c.begin(3, ctx(), now).is_err());
    assert!(c.begin(2, ctx(), now - Duration::from_nanos(1)).is_err());
    assert!(c.raw_records()[0].started_offset_us.is_none());
}
#[test]
fn pre_route_cannot_report_ready_or_transport_success() {
    let now = Instant::now();
    let mut l = ledger(cohort(Scenario::PairedConnect), [1], now);
    let t = l.begin(1, ctx(), now).unwrap();
    for outcome in [
        ObservedOutcome::ReadyReported,
        ObservedOutcome::TransportOnly,
        ObservedOutcome::CandidateVisible,
    ] {
        assert!(l.finish_pre_route(&t, now, pre(outcome)).is_err());
    }
    let mut o = pre(ObservedOutcome::ActionableFailure);
    o.evidence_sha256 = "0".repeat(64);
    assert!(l.finish_pre_route(&t, now, o).is_err());
    assert!(l.raw_records()[0].elapsed_us.is_none());
    let mut o = pre(ObservedOutcome::TimedOut);
    o.evidence_sha256.clear();
    l.finish_pre_route(&t, now, o).unwrap();
}
#[test]
fn bound_measurement_keeps_full_time_and_independent_generations() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), [1], now);
    let t = l.begin(1, ctx(), now).unwrap();
    let inner = bound(1, 100);
    l.finish_bound(&t, now + Duration::from_millis(12), &key, &inner)
        .unwrap();
    let r = l.raw_records();
    assert_eq!(r[0].elapsed_us, Some(12000));
    let b = r[0].bound.as_ref().unwrap();
    assert_eq!(b.elapsed_us, Some(100));
    assert_eq!(b.route_generation, 7);
    assert_eq!(r[0].context.authority_generation, 9);
    assert_eq!(b.stage_intervals_us, inner.raw.stage_intervals_us);
    assert!(r[0].pre_route.is_none());
}
#[test]
fn malformed_bound_observations_do_not_settle_original() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), [1], now);
    let t = l.begin(1, ctx(), now).unwrap();
    let end = now + Duration::from_millis(1);
    let mut wrong = key.clone();
    wrong.mode = RunMode::Physical;
    assert!(l.finish_bound(&t, end, &wrong, &bound(1, 100)).is_err());
    assert!(l.finish_bound(&t, end, &key, &bound(2, 100)).is_err());
    assert!(l.finish_bound(&t, end, &key, &bound(1, 1001)).is_err());
    let mut bad = bound(1, 100);
    bad.raw.observation = None;
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    let mut bad = bound(1, 100);
    bad.raw.stage_intervals_us.pop();
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    let mut bad = bound(1, 100);
    bad.raw.stage_intervals_us[0] = (AttemptStage::Application, Some(1));
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    let mut bad = bound(1, 100);
    bad.raw.stage_intervals_us[0].1 = Some(101);
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    let mut bad = bound(1, 100);
    bad.raw.observation.as_mut().unwrap().route_generation = 8;
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    assert!(l.raw_records()[0].elapsed_us.is_none());
    l.finish_bound(&t, end, &key, &bound(1, 100)).unwrap();
}
#[test]
fn complete_oracle_uses_full_request_and_all_pre_route_failures() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), 1..=100, now);
    for id in 1..=100 {
        let t = l.begin(id, ctx(), now).unwrap();
        if id <= 2 {
            l.finish_pre_route(
                &t,
                now + Duration::from_millis(10),
                pre(ObservedOutcome::Failed),
            )
            .unwrap();
        } else {
            l.finish_bound(&t, now + Duration::from_millis(2100), &key, &bound(id, 100))
                .unwrap();
        }
    }
    let r = l.report().unwrap();
    assert_eq!((r.gate.attempts, r.gate.successes), (100, 98));
    assert_eq!(r.gate.successful_p50_us, Some(2100000));
    assert!(!r.gate.passed);
    assert!(!r.independently_verified);
    assert_eq!(r.records.len(), 100);
}
#[test]
fn discovery_and_failure_feedback_use_existing_oracle_semantics() {
    let now = Instant::now();
    for (scenario, outcome) in [
        (Scenario::Discovery, ObservedOutcome::CandidateVisible),
        (
            Scenario::FailureFeedback,
            ObservedOutcome::ActionableFailure,
        ),
    ] {
        let mut l = ledger(cohort(scenario), 1..=100, now);
        for id in 1..=100 {
            let t = l.begin(id, ctx(), now).unwrap();
            l.finish_pre_route(&t, now + Duration::from_millis(50), pre(outcome))
                .unwrap();
        }
        let r = l.report().unwrap();
        assert_eq!(r.gate.successes, 100);
        assert!(r.gate.passed);
        assert!(!r.independently_verified);
    }
}

#[test]
fn ready_without_evidence_hash_and_overflowed_inner_offset_are_refused() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), [1], now);
    let t = l.begin(1, ctx(), now).unwrap();
    let end = now + Duration::from_millis(1);
    let mut bad = bound(1, 100);
    bad.raw
        .observation
        .as_mut()
        .unwrap()
        .evidence_sha256
        .clear();
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    let mut bad = bound(1, 100);
    bad.raw.start_offset_us = u64::MAX;
    assert!(l.finish_bound(&t, end, &key, &bad).is_err());
    assert!(l.raw_records()[0].elapsed_us.is_none());
    l.finish_bound(&t, end, &key, &bound(1, 100)).unwrap();
}

#[test]
fn paired_connect_uses_its_own_deadline_and_retains_plan_provenance() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), 1..=100, now);
    for id in 1..=100 {
        let t = l.begin(id, ctx(), now).unwrap();
        l.finish_bound(&t, now + Duration::from_millis(2100), &key, &bound(id, 100))
            .unwrap();
    }
    let r = l.report().unwrap();
    assert_eq!(r.cohort, key);
    assert_eq!(r.provenance.source_sha256, "b".repeat(64));
    assert_eq!(r.provenance.artifact_sha256, "c".repeat(64));
    assert_eq!(r.provenance.admission_sha256, "d".repeat(64));
    assert_eq!(r.gate.successes, 100);
    assert!(!r.gate.passed);
    assert!(!r.independently_verified);
}

#[test]
fn bound_discovery_candidate_is_preserved_without_granting_authority() {
    let now = Instant::now();
    let key = cohort(Scenario::Discovery);
    let mut l = ledger(key.clone(), 1..=100, now);
    for id in 1..=100 {
        let t = l.begin(id, ctx(), now).unwrap();
        let mut b = bound(id, 100);
        b.raw.observation.as_mut().unwrap().outcome = ObservedOutcome::CandidateVisible;
        l.finish_bound(&t, now + Duration::from_millis(50), &key, &b)
            .unwrap();
    }
    let r = l.report().unwrap();
    assert_eq!(r.gate.successes, 100);
    assert!(r.gate.passed);
    assert!(!r.independently_verified);
}

#[test]
fn independent_full_request_failure_feedback_strict_maximum_includes_submicrosecond_excess() {
    let now = Instant::now();
    for excess_ns in [0, 1] {
        let mut l = ledger(cohort(Scenario::FailureFeedback), 1..=100, now);
        for id in 1..=100 {
            let t = l.begin(id, ctx(), now).unwrap();
            let excess = if id == 100 { excess_ns } else { 0 };
            l.finish_pre_route(
                &t,
                now + Duration::from_secs(5) + Duration::from_nanos(excess),
                pre(ObservedOutcome::ActionableFailure),
            )
            .unwrap();
        }
        let r = l.report().unwrap();
        assert_eq!((r.gate.attempts, r.gate.successes), (100, 100));
        assert_eq!(r.gate.max_observed_us, Some(5_000_000 + excess_ns));
        assert_eq!(r.gate.passed, excess_ns == 0);
        assert!(!r.independently_verified);
        let exported = l.export().unwrap();
        assert_eq!(
            (
                exported.planned,
                exported.terminal,
                exported.missing,
                exported.pending
            ),
            (100, 100, 0, 0)
        );
        assert_eq!(exported.provisional_oracle_passed, Some(excess_ns == 0));
    }
}

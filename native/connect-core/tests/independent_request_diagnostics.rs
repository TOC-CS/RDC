//! Read-only synthetic request diagnostics, no physical connections.
use fast_connect_gate::Scenario;
use rdc_connect_core::{
    benchmark_evidence::{BenchmarkPlan, PlannedAttempt, Provenance},
    request_diagnostics::{inspect, DiagnosticStatus},
    request_timing::{PreRouteObservation, RequestLedger},
    route_capture::{AttemptContext, BoundRecord},
};
use rdc_fc1_discovery::{
    capture::{
        Architecture, CacheState, CohortKey, EndpointObservation, ObservedOutcome, RawAttempt,
        RunMode, SecurityFlags,
    },
    AttemptStage,
};
use std::time::{Duration, Instant};
fn context() -> AttemptContext {
    AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation: 7,
    }
}
fn fixture(ids: &[u128], epoch: Instant) -> (RequestLedger, CohortKey) {
    let cohort = CohortKey {
        run_id: 111,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Warm,
        host: "diagnostic-fixture".into(),
        architecture: Architecture::Arm64,
        environment_sha256: "a".repeat(64),
        mode: RunMode::Synthetic,
    };
    let plan = BenchmarkPlan::new(
        cohort.clone(),
        ids.iter()
            .map(|id| PlannedAttempt {
                original_id: *id,
                context: context(),
            })
            .collect(),
        Provenance {
            source_sha256: "b".repeat(64),
            artifact_sha256: "c".repeat(64),
            admission_sha256: "d".repeat(64),
        },
    )
    .unwrap();
    (RequestLedger::new(plan, epoch), cohort)
}
fn bound(id: u128, outcome: ObservedOutcome, flags: SecurityFlags) -> BoundRecord {
    BoundRecord {
        context: context(),
        raw: RawAttempt {
            original_id: id,
            observation: Some(EndpointObservation {
                original_id: id,
                route_generation: 8,
                outcome,
                evidence_sha256: "e".repeat(64),
                flags,
            }),
            elapsed_us: Some(30),
            attempt_id: 1,
            route_generation: 8,
            start_offset_us: 10,
            stage_intervals_us: vec![
                (AttemptStage::Discovery, None),
                (AttemptStage::RouteValidation, Some(0)),
                (AttemptStage::Connect, Some(7)),
                (AttemptStage::Transport, Some(11)),
                (AttemptStage::Application, Some(5)),
            ],
        },
    }
}
#[test]
fn planned_pending_and_pre_route_failures_preserve_missing_evidence() {
    let t = Instant::now();
    let (mut ledger, _) = fixture(&[1, 2, 3], t);
    assert!(inspect(&ledger, 99).is_none());
    let initial = inspect(&ledger, 1).unwrap();
    assert_eq!(initial.status, DiagnosticStatus::NotStarted);
    assert_eq!(initial.run_id, 111);
    assert_eq!(initial.mode, RunMode::Synthetic);
    assert_eq!(initial.started_offset_us, None);
    assert_eq!(initial.security_flags, None);
    let token = ledger
        .begin(2, context(), t + Duration::from_micros(2))
        .unwrap();
    let p = inspect(&ledger, 2).unwrap();
    assert_eq!(p.status, DiagnosticStatus::Pending);
    assert_eq!(p.started_offset_us, Some(2));
    assert_eq!(p.full_elapsed_us, None);
    assert!(p.stage_intervals_us.is_empty());
    ledger
        .finish_pre_route(
            &token,
            t + Duration::from_micros(52),
            PreRouteObservation {
                outcome: ObservedOutcome::TimedOut,
                evidence_sha256: String::new(),
                flags: SecurityFlags::default(),
            },
        )
        .unwrap();
    let d = inspect(&ledger, 2).unwrap();
    assert_eq!(
        d.status,
        DiagnosticStatus::Observed(ObservedOutcome::TimedOut)
    );
    assert_eq!(d.full_elapsed_us, Some(50));
    assert_eq!(d.route_generation, None);
    assert_eq!(d.route_elapsed_us, None);
    assert_eq!(d.security_flags, Some(SecurityFlags::default()));
    assert_eq!(
        inspect(&ledger, 3).unwrap().status,
        DiagnosticStatus::NotStarted
    );
}
#[test]
fn observed_readiness_is_historical_and_preserves_separate_clocks() {
    let t = Instant::now();
    let (mut ledger, c) = fixture(&[1, 2], t);
    let token = ledger.begin(1, context(), t).unwrap();
    ledger
        .finish_bound(
            &token,
            t + Duration::from_micros(100),
            &c,
            &bound(1, ObservedOutcome::ReadyReported, SecurityFlags::default()),
        )
        .unwrap();
    let before = ledger.export().unwrap().sha256;
    let d = inspect(&ledger, 1).unwrap();
    assert_eq!(
        d.status,
        DiagnosticStatus::Observed(ObservedOutcome::ReadyReported)
    );
    assert_eq!(d.full_elapsed_us, Some(100));
    assert_eq!(d.route_generation, Some(8));
    assert_eq!(d.route_elapsed_us, Some(30));
    assert_eq!(d.stage_intervals_us.len(), 5);
    assert_eq!(d.stage_intervals_us[0], (AttemptStage::Discovery, None));
    assert_eq!(
        d.stage_intervals_us[1],
        (AttemptStage::RouteValidation, Some(0))
    );
    assert_eq!(ledger.export().unwrap().sha256, before);
    assert_eq!(inspect(&ledger, 1).unwrap(), d);
    let debug = format!("{d:?}");
    assert!(
        !debug.contains("peer_id")
            && !debug.contains("target_id")
            && !debug.contains("evidence_sha256")
    );
}
#[test]
fn all_outcomes_are_distinct_and_security_flags_override_observation() {
    let t = Instant::now();
    let outcomes = [
        ObservedOutcome::CandidateVisible,
        ObservedOutcome::ReadyReported,
        ObservedOutcome::ActionableFailure,
        ObservedOutcome::TransportOnly,
        ObservedOutcome::Failed,
        ObservedOutcome::TimedOut,
        ObservedOutcome::Cancelled,
        ObservedOutcome::Interrupted,
        ObservedOutcome::Uncertain,
    ];
    let ids: Vec<u128> = (1..=12).collect();
    let (mut ledger, c) = fixture(&ids, t);
    for (i, o) in outcomes.into_iter().enumerate() {
        let id = i as u128 + 1;
        let token = ledger.begin(id, context(), t).unwrap();
        ledger
            .finish_bound(
                &token,
                t + Duration::from_micros(100),
                &c,
                &bound(id, o, SecurityFlags::default()),
            )
            .unwrap();
        assert_eq!(
            inspect(&ledger, id).unwrap().status,
            DiagnosticStatus::Observed(o)
        );
    }
    for (i, f) in [
        SecurityFlags {
            false_ready: true,
            ..Default::default()
        },
        SecurityFlags {
            unauthorized_grant: true,
            ..Default::default()
        },
        SecurityFlags {
            implicit_replay: true,
            ..Default::default()
        },
    ]
    .into_iter()
    .enumerate()
    {
        let id = i as u128 + 10;
        let token = ledger.begin(id, context(), t).unwrap();
        ledger
            .finish_bound(
                &token,
                t + Duration::from_micros(100),
                &c,
                &bound(id, ObservedOutcome::ReadyReported, f),
            )
            .unwrap();
        let d = inspect(&ledger, id).unwrap();
        assert_eq!(
            d.status,
            DiagnosticStatus::SecurityViolation(ObservedOutcome::ReadyReported)
        );
        assert_eq!(d.security_flags, Some(f));
    }
}

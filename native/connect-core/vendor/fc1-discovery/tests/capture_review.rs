//! Independent synthetic integration cases for the FC1 capture boundary.
//! ReadyReported records a caller observation; it never establishes authority.

use fast_connect_gate::Scenario;
use rdc_fc1_discovery::capture::*;
use std::time::{Duration, Instant};

const GENERATION: u64 = 7;
const ENVIRONMENT_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const EVIDENCE_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn cohort(cache: CacheState) -> CohortKey {
    CohortKey {
        run_id: 1,
        scenario: Scenario::PairedConnect,
        cache,
        host: "synthetic-arm64-a".into(),
        architecture: Architecture::Arm64,
        environment_sha256: ENVIRONMENT_SHA.into(),
        mode: RunMode::Synthetic,
    }
}

fn assert_same_cohort(actual: &CohortKey, expected: &CohortKey) {
    assert_eq!(actual.run_id, expected.run_id);
    assert_eq!(actual.scenario, expected.scenario);
    assert_eq!(actual.cache, expected.cache);
    assert_eq!(actual.host, expected.host);
    assert_eq!(actual.architecture, expected.architecture);
    assert_eq!(actual.environment_sha256, expected.environment_sha256);
    assert_eq!(actual.mode, expected.mode);
}

fn observation(original_id: u128, outcome: ObservedOutcome) -> EndpointObservation {
    EndpointObservation {
        original_id,
        route_generation: GENERATION,
        outcome,
        evidence_sha256: EVIDENCE_SHA.into(),
        flags: SecurityFlags {
            false_ready: false,
            unauthorized_grant: false,
            implicit_replay: false,
        },
    }
}

fn start_at(base: Instant, original_id: u128) -> Instant {
    base + Duration::from_millis(u64::try_from(original_id).unwrap())
}

fn complete(
    capture: &mut Capture,
    original_id: u128,
    base: Instant,
    elapsed_us: u64,
    outcome: ObservedOutcome,
) {
    let at = start_at(base, original_id);
    let id = capture.begin(original_id, GENERATION, at).unwrap();
    capture
        .finish(
            id,
            at + Duration::from_micros(elapsed_us),
            observation(original_id, outcome),
        )
        .unwrap();
}

#[test]
fn original_identity_and_evidence_errors_preserve_the_admitted_attempt() {
    let base = Instant::now();
    let mut capture = Capture::new(cohort(CacheState::Cold), 100).unwrap();
    assert!(capture.begin(0, GENERATION, base).is_err());

    let at = start_at(base, 1);
    let id = capture.begin(1, GENERATION, at).unwrap();
    assert!(capture.begin(1, GENERATION, at).is_err());
    let end = at + Duration::from_micros(1);

    assert!(capture
        .finish(id, end, observation(999, ObservedOutcome::ReadyReported))
        .is_err());
    let mut wrong_generation = observation(1, ObservedOutcome::ReadyReported);
    wrong_generation.route_generation += 1;
    assert!(capture.finish(id, end, wrong_generation).is_err());

    for invalid_hash in [String::new(), "0".repeat(64)] {
        let mut invalid = observation(1, ObservedOutcome::ReadyReported);
        invalid.evidence_sha256 = invalid_hash;
        assert!(capture.finish(id, end, invalid).is_err());
    }
    capture
        .finish(id, end, observation(1, ObservedOutcome::ReadyReported))
        .unwrap();
    assert!(capture.begin(1, GENERATION, end).is_err());

    for original in 2..=100 {
        complete(
            &mut capture,
            original,
            base,
            1,
            ObservedOutcome::ReadyReported,
        );
    }
    let report = capture.report().unwrap();
    assert_eq!(report.gate.attempts, 100);
    assert_eq!(report.gate.successes, 100);
    assert_eq!(report.records.len(), 100);
    assert_eq!(
        report.records.iter().filter(|r| r.original_id == 1).count(),
        1
    );
    assert!(!report.records.iter().any(|r| r.original_id == 0));
    assert!(!report.independently_verified);
}

#[test]
fn full_capture_refuses_admission_and_preserves_every_raw_original() {
    let base = Instant::now();
    let mut capture = Capture::new(cohort(CacheState::Cold), 100).unwrap();
    for original in 1..=100 {
        complete(
            &mut capture,
            original,
            base,
            original as u64,
            ObservedOutcome::ReadyReported,
        );
    }
    assert!(capture.begin(101, GENERATION, start_at(base, 101)).is_err());

    let report = capture.report().unwrap();
    let mut originals: Vec<_> = report.records.iter().map(|r| r.original_id).collect();
    originals.sort_unstable();
    assert_eq!(originals, (1u128..=100).collect::<Vec<_>>());
    assert_eq!(report.gate.attempts, 100);
    assert_eq!(report.gate.successes, 100);
    assert_eq!(report.gate.max_observed_us, Some(100));
    assert!(!report.independently_verified);
}

#[test]
fn pending_original_blocks_report_after_one_hundred_completed_attempts() {
    let base = Instant::now();
    let mut capture = Capture::new(cohort(CacheState::Cold), 101).unwrap();
    for original in 1..=100 {
        complete(
            &mut capture,
            original,
            base,
            1,
            ObservedOutcome::ReadyReported,
        );
    }
    let at = start_at(base, 101);
    let pending = capture.begin(101, GENERATION, at).unwrap();
    assert!(capture.report().is_err());

    capture
        .finish(
            pending,
            at + Duration::from_micros(1),
            observation(101, ObservedOutcome::Cancelled),
        )
        .unwrap();
    let report = capture.report().unwrap();
    assert_eq!(report.gate.attempts, 101);
    assert_eq!(report.gate.successes, 100);
    assert_eq!(report.records.len(), 101);
    let cancelled = report
        .records
        .iter()
        .find(|r| r.original_id == 101)
        .unwrap();
    assert_eq!(cancelled.elapsed_us, Some(1));
    assert_eq!(
        cancelled.observation.as_ref().unwrap().outcome,
        ObservedOutcome::Cancelled
    );
    assert!(!report.independently_verified);
}

#[test]
fn transport_observations_are_retained_without_any_ready_success() {
    let base = Instant::now();
    let mut capture = Capture::new(cohort(CacheState::Cold), 100).unwrap();
    for original in 1..=100 {
        complete(
            &mut capture,
            original,
            base,
            1,
            ObservedOutcome::TransportOnly,
        );
    }
    let report = capture.report().unwrap();
    assert_eq!(report.gate.attempts, 100);
    assert_eq!(report.gate.successes, 0);
    assert_eq!(report.gate.p50_us, None);
    assert_eq!(report.gate.p95_us, None);
    assert_eq!(report.gate.p99_us, None);
    assert_eq!(report.gate.successful_p50_us, None);
    assert_eq!(report.records.len(), 100);
    assert!(report
        .records
        .iter()
        .all(|r| { r.observation.as_ref().unwrap().outcome == ObservedOutcome::TransportOnly }));
    assert!(!report.gate.passed);
    assert!(!report.independently_verified);
}

#[test]
fn fast_failure_occupies_the_worst_rank_in_the_full_original_denominator() {
    let base = Instant::now();
    let mut capture = Capture::new(cohort(CacheState::Cold), 101).unwrap();
    for original in 1..=100 {
        complete(
            &mut capture,
            original,
            base,
            original as u64,
            ObservedOutcome::ReadyReported,
        );
    }
    complete(&mut capture, 101, base, 0, ObservedOutcome::Failed);

    let report = capture.report().unwrap();
    assert_eq!((report.gate.attempts, report.gate.successes), (101, 100));
    assert_eq!(
        (report.gate.p50_us, report.gate.p95_us, report.gate.p99_us),
        (Some(51), Some(96), Some(100))
    );
    assert_eq!(
        (
            report.gate.successful_p50_us,
            report.gate.successful_p95_us,
            report.gate.successful_p99_us,
        ),
        (Some(50), Some(95), Some(99))
    );
    let failed = report
        .records
        .iter()
        .find(|r| r.original_id == 101)
        .unwrap();
    assert_eq!(failed.elapsed_us, Some(0));
    assert_eq!(
        failed.observation.as_ref().unwrap().outcome,
        ObservedOutcome::Failed
    );
    assert!(report.gate.passed);
    assert!(!report.independently_verified);
}

#[test]
fn frozen_cohort_keys_round_trip_and_each_requires_its_own_hundred_originals() {
    let base = Instant::now();
    let cold_key = cohort(CacheState::Cold);
    let mut warm_key = cohort(CacheState::Warm);
    warm_key.host = "synthetic-intel-b".into();
    warm_key.architecture = Architecture::Intel;
    warm_key.environment_sha256 =
        "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into();
    let cold_start_key = cohort(CacheState::ColdServiceStart);
    let mut cold = Capture::new(cold_key.clone(), 100).unwrap();
    let mut warm = Capture::new(warm_key.clone(), 100).unwrap();
    let mut cold_start = Capture::new(cold_start_key.clone(), 100).unwrap();

    for original in 1..=100 {
        complete(&mut cold, original, base, 1, ObservedOutcome::ReadyReported);
    }
    for original in 101..=199 {
        complete(&mut warm, original, base, 1, ObservedOutcome::ReadyReported);
    }
    for original in 201..=299 {
        complete(
            &mut cold_start,
            original,
            base,
            1,
            ObservedOutcome::ReadyReported,
        );
    }
    assert_same_cohort(&cold.report().unwrap().cohort, &cold_key);
    assert!(warm.report().is_err());
    assert!(cold_start.report().is_err());

    complete(&mut warm, 200, base, 1, ObservedOutcome::ReadyReported);
    complete(
        &mut cold_start,
        300,
        base,
        1,
        ObservedOutcome::ReadyReported,
    );
    let cold_report = cold.report().unwrap();
    let warm_report = warm.report().unwrap();
    let start_report = cold_start.report().unwrap();
    assert_same_cohort(&cold_report.cohort, &cold_key);
    assert_same_cohort(&warm_report.cohort, &warm_key);
    assert_same_cohort(&start_report.cohort, &cold_start_key);
    for report in [&cold_report, &warm_report, &start_report] {
        assert_eq!(report.gate.attempts, 100);
        assert_eq!(report.records.len(), 100);
        assert!(!report.independently_verified);
    }
}

#[test]
fn rejected_stage_events_do_not_change_recorded_timing() {
    use rdc_fc1_discovery::AttemptStage;
    let base = Instant::now();
    let mut capture = Capture::new(cohort(CacheState::Cold), 100).unwrap();
    let id = capture.begin(1, GENERATION, base).unwrap();
    assert!(capture
        .stage_end(id, AttemptStage::Connect, base + Duration::from_micros(50))
        .is_err());
    capture
        .stage_start(id, AttemptStage::Connect, base + Duration::from_micros(1))
        .unwrap();
    assert!(capture
        .stage_start(id, AttemptStage::Connect, base + Duration::from_micros(60))
        .is_err());
    capture
        .stage_end(id, AttemptStage::Connect, base + Duration::from_micros(2))
        .unwrap();
    assert!(capture
        .stage_end(id, AttemptStage::Connect, base + Duration::from_micros(70))
        .is_err());
    capture
        .finish(
            id,
            base + Duration::from_micros(3),
            observation(1, ObservedOutcome::ReadyReported),
        )
        .unwrap();
    let raw = capture.raw_records();
    assert_eq!(raw[0].elapsed_us, Some(3));
    assert_eq!(
        raw[0]
            .stage_intervals_us
            .iter()
            .find(|(s, _)| *s == AttemptStage::Connect)
            .unwrap()
            .1,
        Some(1)
    );
}
#[test]
fn sub_microsecond_excess_cannot_pass_strict_failure_maximum() {
    let base = Instant::now();
    let mut key = cohort(CacheState::Cold);
    key.scenario = Scenario::FailureFeedback;
    let mut capture = Capture::new(key, 100).unwrap();
    for original in 1..=100 {
        let at = start_at(base, original);
        let id = capture.begin(original, GENERATION, at).unwrap();
        let end =
            at + Duration::from_secs(5) + Duration::from_nanos(if original == 100 { 1 } else { 0 });
        capture
            .finish(
                id,
                end,
                observation(original, ObservedOutcome::ActionableFailure),
            )
            .unwrap();
    }
    assert!(
        !capture.report().unwrap().gate.passed,
        "rounding must not hide a real duration exceeding the maximum"
    );
}
#[test]
fn every_security_flag_reaches_the_existing_acceptance_gate() {
    let base = Instant::now();
    for flags in [
        SecurityFlags {
            false_ready: true,
            ..SecurityFlags::default()
        },
        SecurityFlags {
            unauthorized_grant: true,
            ..SecurityFlags::default()
        },
        SecurityFlags {
            implicit_replay: true,
            ..SecurityFlags::default()
        },
    ] {
        let mut capture = Capture::new(cohort(CacheState::Cold), 100).unwrap();
        for original in 1..=100 {
            let at = start_at(base, original);
            let id = capture.begin(original, GENERATION, at).unwrap();
            let mut obs = observation(original, ObservedOutcome::ReadyReported);
            if original == 100 {
                obs.flags = flags;
            }
            capture
                .finish(id, at + Duration::from_micros(1), obs)
                .unwrap();
        }
        assert!(!capture.report().unwrap().gate.passed);
    }
}

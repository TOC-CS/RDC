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

fn lines(bytes: &[u8]) -> Vec<Vec<&str>> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("record\t"))
        .map(|line| line.split('\t').collect())
        .collect()
}
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn plan_digest_is_available_before_execution_and_binds_order_and_provenance() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), [5, 8], now);
    let initial = l.plan_evidence();
    assert_eq!(initial.sha256, digest(&initial.bytes));
    assert!(std::str::from_utf8(&initial.bytes)
        .unwrap()
        .starts_with("RDCFCP1\n"));
    let changed = ledger(key.clone(), [8, 5], now).plan_evidence();
    assert_ne!(initial.sha256, changed.sha256);
    let modified = BenchmarkPlan::new(
        key,
        vec![
            PlannedAttempt {
                original_id: 5,
                context: ctx(),
            },
            PlannedAttempt {
                original_id: 8,
                context: ctx(),
            },
        ],
        Provenance {
            source_sha256: "f".repeat(64),
            artifact_sha256: "c".repeat(64),
            admission_sha256: "d".repeat(64),
        },
    )
    .unwrap();
    assert_ne!(
        initial.sha256,
        RequestLedger::new(modified, now).plan_evidence().sha256
    );
    let t = l.begin(5, ctx(), now).unwrap();
    l.finish_pre_route(
        &t,
        now + Duration::from_micros(4),
        pre(ObservedOutcome::Failed),
    )
    .unwrap();
    assert_eq!(initial, l.plan_evidence());
    assert_eq!(l.export().unwrap().plan_sha256, initial.sha256);
}

#[test]
fn all_originals_and_distinct_time_origins_are_serialized() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), [91, 92, 93, 94], now);
    let t = l.begin(92, ctx(), now + Duration::from_micros(2)).unwrap();
    l.begin(93, ctx(), now + Duration::from_micros(3)).unwrap();
    l.finish_pre_route(
        &t,
        now + Duration::from_micros(10),
        pre(ObservedOutcome::Failed),
    )
    .unwrap();
    let t = l.begin(94, ctx(), now + Duration::from_micros(11)).unwrap();
    let mut inner = bound(94, 100);
    inner.raw.start_offset_us = 9;
    l.finish_bound(&t, now + Duration::from_micros(211), &key, &inner)
        .unwrap();
    let e = l.export().unwrap();
    assert_eq!(
        (e.planned, e.observed, e.missing, e.pending, e.terminal),
        (4, 3, 1, 1, 2)
    );
    assert_eq!(e.provisional_oracle_passed, None);
    let text = std::str::from_utf8(&e.bytes).unwrap();
    assert!(text.starts_with("RDCFCR1\nindependently_verified=false\nacceptance=none\n"));
    assert!(text.contains("oracle\tavailable=false"));
    assert_eq!(e.sha256, digest(&e.bytes));
    assert_eq!(e, l.export().unwrap());
    let rows = lines(&e.bytes);
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r.len() == 23));
    assert_eq!(&rows[0][1..3], ["missing", "91"]);
    assert!(rows[0][6..].iter().all(|v| *v == "-"));
    assert_eq!(&rows[1][1..3], ["terminal", "92"]);
    assert_eq!(&rows[1][6..13], ["2", "8", "pre_route", "-", "-", "-", "-"]);
    assert_eq!(rows[1][13], "Failed");
    assert_eq!(&rows[2][1..3], ["pending", "93"]);
    assert_eq!(rows[2][6], "3");
    assert!(rows[2][7..].iter().all(|v| *v == "-"));
    assert_eq!(&rows[3][1..3], ["terminal", "94"]);
    assert_eq!(
        &rows[3][5..14],
        [
            "9",
            "11",
            "200",
            "route_bound",
            "1",
            "7",
            "9",
            "100",
            "ReadyReported"
        ]
    );
    assert_eq!(&rows[3][18..], ["-", "12", "20", "30", "40"]);
}

#[test]
fn full_denominator_and_security_flags_drive_only_provisional_oracle() {
    let now = Instant::now();
    let key = cohort(Scenario::PairedConnect);
    let mut l = ledger(key.clone(), 1..=100, now);
    for id in 1..=100 {
        let t = l.begin(id, ctx(), now).unwrap();
        if id <= 2 {
            l.finish_pre_route(
                &t,
                now + Duration::from_millis(20),
                pre(ObservedOutcome::TimedOut),
            )
            .unwrap();
        } else {
            let mut b = bound(id, 100);
            if id == 3 {
                b.raw.observation.as_mut().unwrap().flags.false_ready = true;
            }
            l.finish_bound(&t, now + Duration::from_millis(2100), &key, &b)
                .unwrap();
        }
    }
    let e = l.export().unwrap();
    assert_eq!(e.terminal, 100);
    assert_eq!(e.provisional_oracle_passed, Some(false));
    let text = std::str::from_utf8(&e.bytes).unwrap();
    assert!(text.contains("oracle\tavailable=true\tattempts=100"));
    assert!(text.contains("successful_p50_us=2100000"));
    assert!(text.contains("acceptance=none"));
    let rows = lines(&e.bytes);
    assert_eq!(rows[0][13], "TimedOut");
    assert_eq!(rows[2][15], "true");
}

#[test]
fn short_complete_cohort_keeps_terminal_evidence_without_oracle() {
    let now = Instant::now();
    let mut l = ledger(cohort(Scenario::PairedConnect), [1], now);
    let t = l.begin(1, ctx(), now).unwrap();
    let mut o = pre(ObservedOutcome::Cancelled);
    o.evidence_sha256.clear();
    l.finish_pre_route(&t, now + Duration::from_nanos(1001), o)
        .unwrap();
    let e = l.export().unwrap();
    assert_eq!((e.terminal, e.provisional_oracle_passed), (1, None));
    let rows = lines(&e.bytes);
    assert_eq!(&rows[0][7..9], ["2", "pre_route"]);
    assert_eq!(&rows[0][13..15], ["Cancelled", "-"]);
    assert!(std::str::from_utf8(&e.bytes)
        .unwrap()
        .contains("oracle\tavailable=false"));
}

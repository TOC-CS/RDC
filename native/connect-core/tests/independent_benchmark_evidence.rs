//! Synthetic capture evidence only; no socket, DNS lookup or authorization.
use fast_connect_gate::Scenario;
use rdc_connect_core::benchmark_evidence::{export, BenchmarkPlan, PlannedAttempt, Provenance};
use rdc_connect_core::route_capture::{AttemptContext, ConnectionCapture};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CohortKey, EndpointObservation, ObservedOutcome, RunMode,
    SecurityFlags,
};
use rdc_fc1_discovery::{
    AttemptStage, ConfiguredPeer, ConfiguredPeerFallback, DnsSdMdnsProvider, ProviderError,
    ProviderOutput, ProviderRequest,
};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

struct Unavailable;
impl DnsSdMdnsProvider for Unavailable {
    fn poll(
        &mut self,
        _: &ProviderRequest,
        _: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unavailable)
    }
}
fn cohort() -> CohortKey {
    CohortKey {
        run_id: 17,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Warm,
        host: "offline-export-fixture".into(),
        architecture: Architecture::Arm64,
        environment_sha256: "a".repeat(64),
        mode: RunMode::Synthetic,
    }
}
fn context() -> AttemptContext {
    AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation: 9,
    }
}
fn provenance() -> Provenance {
    Provenance {
        source_sha256: "b".repeat(64),
        artifact_sha256: "c".repeat(64),
        admission_sha256: "d".repeat(64),
    }
}
fn planned(ids: impl IntoIterator<Item = u128>) -> Vec<PlannedAttempt> {
    ids.into_iter()
        .map(|original_id| PlannedAttempt {
            original_id,
            context: context(),
        })
        .collect()
}
fn capture(key: CohortKey) -> ConnectionCapture<Unavailable> {
    ConnectionCapture::new(
        Unavailable,
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("192.0.2.2", 4444, None, 10)])
            .unwrap(),
        key,
        256,
    )
    .unwrap()
}
fn add(
    c: &mut ConnectionCapture<Unavailable>,
    original_id: u128,
    ctx: AttemptContext,
    at: Instant,
    terminal: Option<ObservedOutcome>,
    flags: SecurityFlags,
) {
    let route = c.best_route(at).unwrap();
    let t = c.begin(original_id, ctx, route, at).unwrap();
    c.stage_start(&t, AttemptStage::RouteValidation, at)
        .unwrap();
    c.stage_end(
        &t,
        AttemptStage::RouteValidation,
        at + Duration::from_micros(12),
    )
    .unwrap();
    if let Some(outcome) = terminal {
        c.finish(
            &t,
            at + Duration::from_micros(27),
            EndpointObservation {
                original_id,
                route_generation: t.route_generation(),
                outcome,
                evidence_sha256: "e".repeat(64),
                flags,
            },
        )
        .unwrap();
    }
}
fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn missing_pending_and_terminal_are_distinct_and_retained() {
    let key = cohort();
    let p = BenchmarkPlan::new(key.clone(), planned([81, 19, 73]), provenance()).unwrap();
    let mut c = capture(key);
    let now = Instant::now();
    c.refresh_with_clock(|| now).unwrap();
    add(
        &mut c,
        19,
        context(),
        now,
        Some(ObservedOutcome::Cancelled),
        SecurityFlags::default(),
    );
    add(
        &mut c,
        73,
        context(),
        now + Duration::from_millis(1),
        None,
        SecurityFlags::default(),
    );
    let e = export(&p, &c).unwrap();
    assert_eq!(
        (e.planned, e.observed, e.missing, e.pending, e.terminal),
        (3, 2, 1, 1, 1)
    );
    assert_eq!(e.provisional_oracle_passed, None);
    assert_eq!(e.sha256, hex(&Sha256::digest(&e.bytes)));
    assert_eq!(e.bytes, export(&p, &c).unwrap().bytes);
    assert!(std::str::from_utf8(&e.bytes).unwrap().contains("RDCFCE1"));
}
#[test]
fn plans_reject_duplicate_zero_or_injected_fields() {
    assert!(BenchmarkPlan::new(cohort(), planned([4, 4]), provenance()).is_err());
    assert!(BenchmarkPlan::new(cohort(), planned([0]), provenance()).is_err());
    assert!(BenchmarkPlan::new(cohort(), planned([]), provenance()).is_err());
    let mut bad = cohort();
    bad.host = "host\tforged".into();
    assert!(BenchmarkPlan::new(bad, planned([1]), provenance()).is_err());
    let mut bad = provenance();
    bad.source_sha256 = "0".repeat(64);
    assert!(BenchmarkPlan::new(cohort(), planned([1]), bad).is_err());
    let mut a = planned([1]);
    a[0].context.target_id = a[0].context.peer_id;
    assert!(BenchmarkPlan::new(cohort(), a, provenance()).is_err());
}
#[test]
fn wrong_cohort_context_and_unplanned_original_are_refused() {
    let key = cohort();
    let p = BenchmarkPlan::new(key.clone(), planned([1]), provenance()).unwrap();
    let mut changed = key.clone();
    changed.mode = RunMode::Physical;
    assert!(export(&p, &capture(changed)).is_err());
    let now = Instant::now();
    let mut c = capture(key.clone());
    c.refresh_with_clock(|| now).unwrap();
    add(&mut c, 2, context(), now, None, SecurityFlags::default());
    assert!(export(&p, &c).is_err());
    let mut c = capture(key);
    c.refresh_with_clock(|| now).unwrap();
    let mut other = context();
    other.authority_generation += 1;
    add(&mut c, 1, other, now, None, SecurityFlags::default());
    assert!(export(&p, &c).is_err());
}
fn full(count: u128, negative: bool, unsafe_flag: bool) -> ConnectionCapture<Unavailable> {
    let mut c = capture(cohort());
    let now = Instant::now();
    c.refresh_with_clock(|| now).unwrap();
    for id in 1..=count {
        let outcome = if negative && id <= 2 {
            ObservedOutcome::TimedOut
        } else {
            ObservedOutcome::ReadyReported
        };
        let flags = SecurityFlags {
            false_ready: unsafe_flag && id == 1,
            ..SecurityFlags::default()
        };
        add(
            &mut c,
            id,
            context(),
            now + Duration::from_millis(id as u64),
            Some(outcome),
            flags,
        );
    }
    c
}
#[test]
fn provisional_oracle_only_after_every_predeclared_original_is_terminal() {
    let c = full(100, false, false);
    let complete = BenchmarkPlan::new(cohort(), planned(1..=100), provenance()).unwrap();
    let e = export(&complete, &c).unwrap();
    assert_eq!(e.provisional_oracle_passed, Some(true));
    assert_eq!((e.terminal, e.missing, e.pending), (100, 0, 0));
    let larger = BenchmarkPlan::new(cohort(), planned(1..=101), provenance()).unwrap();
    let e = export(&larger, &c).unwrap();
    assert_eq!(e.provisional_oracle_passed, None);
    assert_eq!((e.terminal, e.missing), (100, 1));
}
#[test]
fn failed_or_security_flagged_attempts_cannot_be_filtered_out() {
    let p = BenchmarkPlan::new(cohort(), planned(1..=100), provenance()).unwrap();
    let e = export(&p, &full(100, true, false)).unwrap();
    assert_eq!(e.provisional_oracle_passed, Some(false));
    assert_eq!(e.terminal, 100);
    let e = export(&p, &full(100, false, true)).unwrap();
    assert_eq!(e.provisional_oracle_passed, Some(false));
    assert_eq!(e.terminal, 100);
}
#[test]
fn insufficient_samples_keep_exact_raw_evidence_without_oracle() {
    let p = BenchmarkPlan::new(cohort(), planned([1]), provenance()).unwrap();
    let e = export(&p, &full(1, false, false)).unwrap();
    assert_eq!((e.planned, e.observed, e.terminal), (1, 1, 1));
    assert_eq!(e.provisional_oracle_passed, None);
}

#[test]
fn exact_rows_preserve_absent_fields_and_both_generations() {
    let key = cohort();
    let p = BenchmarkPlan::new(key.clone(), planned([91, 92, 93]), provenance()).unwrap();
    let mut c = capture(key);
    let now = Instant::now();
    c.refresh_with_clock(|| now).unwrap();
    let route = c.best_route(now).unwrap();
    let t = c.begin(92, context(), route, now).unwrap();
    c.finish(
        &t,
        now + Duration::from_micros(20),
        EndpointObservation {
            original_id: 92,
            route_generation: t.route_generation(),
            outcome: ObservedOutcome::Cancelled,
            evidence_sha256: String::new(),
            flags: SecurityFlags::default(),
        },
    )
    .unwrap();
    add(
        &mut c,
        93,
        context(),
        now + Duration::from_millis(1),
        None,
        SecurityFlags::default(),
    );
    let e = export(&p, &c).unwrap();
    let text = std::str::from_utf8(&e.bytes).unwrap();
    let rows: Vec<Vec<_>> = text
        .lines()
        .filter(|line| line.starts_with("record\t"))
        .map(|line| line.split('\t').collect())
        .collect();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.len() == 20));
    assert_eq!((&rows[0][1..3]), ["missing", "91"]);
    assert!(rows[0][6..].iter().all(|field| *field == "-"));
    assert_eq!((&rows[1][1..3]), ["terminal", "92"]);
    assert_eq!(rows[1][5], "9");
    assert_eq!(rows[1][7], t.route_generation().to_string());
    assert_ne!(rows[1][5], rows[1][7]);
    assert_eq!((&rows[1][9..12]), ["20", "Cancelled", "-"]);
    assert_eq!((&rows[2][1..3]), ["pending", "93"]);
    assert_eq!(rows[2][9], "-");
    assert_eq!(rows[2][16], "12");
    assert!(text.contains("independently_verified=false\nacceptance=none\n"));
}

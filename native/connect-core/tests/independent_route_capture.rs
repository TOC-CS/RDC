//! Independent acceptance for the fixed owner-bound ConnectionCapture API.
//!
//! The provider is unavailable by construction. Configured private-IP routes
//! are synthetic hints only, with no DNS, socket, filesystem, or process I/O.
//! Instant arithmetic supplies deterministic relative fixture times, not real
//! connection measurements. No callback or metadata establishes authority.

use fast_connect_gate::Scenario;
use rdc_connect_core::route_capture::{
    AttemptContext, AttemptToken, BoundRecord, ConnectionCapture, Error,
};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CaptureError, CohortKey, EndpointObservation, ObservedOutcome,
    RunMode, SecurityFlags,
};
use rdc_fc1_discovery::{
    AttemptStage, AuthorizationState, ConfiguredPeer, ConfiguredPeerFallback, DnsSdMdnsProvider,
    ProviderError, ProviderOutput, ProviderRequest, RouteError, RouteHandle,
};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

struct Unavailable;

impl DnsSdMdnsProvider for Unavailable {
    fn poll(
        &mut self,
        _request: &ProviderRequest,
        _output: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unavailable)
    }
}

type FixtureCapture = ConnectionCapture<Unavailable>;

fn cohort(run_id: u128) -> CohortKey {
    CohortKey {
        run_id,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Warm,
        host: "route-fixture".to_owned(),
        architecture: Architecture::Arm64,
        environment_sha256: "1".repeat(64),
        mode: RunMode::Synthetic,
    }
}

fn context(authority_generation: u64) -> AttemptContext {
    AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation,
    }
}

fn at(base: Instant, milliseconds: u64) -> Instant {
    base + Duration::from_millis(milliseconds)
}

fn capture(key: CohortKey, capacity: usize) -> FixtureCapture {
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("10.0.0.2", 4444, None, 10)]).unwrap();
    ConnectionCapture::new(Unavailable, fallback, key, capacity).unwrap()
}

fn fresh_route(capture: &mut FixtureCapture, now: Instant) -> RouteHandle {
    let report = capture.refresh_with_clock(|| now).unwrap();
    assert!(report.fallback_used);
    assert_eq!(report.accepted_candidates, 1);
    capture.best_route(now).unwrap()
}

fn observation(token: &AttemptToken, outcome: ObservedOutcome) -> EndpointObservation {
    EndpointObservation {
        original_id: token.original_id(),
        route_generation: token.route_generation(),
        outcome,
        evidence_sha256: String::new(),
        flags: SecurityFlags::default(),
    }
}

fn assert_records_equal(actual: &[BoundRecord], expected: &[BoundRecord]) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert_eq!(actual.context, expected.context);
        assert_eq!(actual.raw.original_id, expected.raw.original_id);
        assert_eq!(actual.raw.observation, expected.raw.observation);
        assert_eq!(actual.raw.elapsed_us, expected.raw.elapsed_us);
        assert_eq!(actual.raw.attempt_id, expected.raw.attempt_id);
        assert_eq!(actual.raw.route_generation, expected.raw.route_generation);
        assert_eq!(actual.raw.start_offset_us, expected.raw.start_offset_us);
        assert_eq!(
            actual.raw.stage_intervals_us,
            expected.raw.stage_intervals_us
        );
    }
}

fn assert_pending(capture: &FixtureCapture, expected: usize) {
    let records = capture.raw_records();
    assert_eq!(records.len(), expected);
    assert!(records
        .iter()
        .all(|record| record.raw.observation.is_none()));
    assert!(records.iter().all(|record| record.raw.elapsed_us.is_none()));
    assert!(matches!(
        capture.report(),
        Err(Error::Capture(CaptureError::PendingAttempts))
    ));
}

#[test]
fn foreign_owner_future_calls_leave_both_captures_and_route_clocks_untouched() {
    let base = Instant::now();
    let mut left = capture(cohort(11), 4);
    let mut right = capture(cohort(22), 4);
    let left_route = fresh_route(&mut left, base);
    let right_route = fresh_route(&mut right, base);
    assert_eq!(left_route.generation(), right_route.generation());
    let left_token = left
        .begin(101, context(7), left_route, at(base, 1))
        .unwrap();
    let right_token = right
        .begin(101, context(7), right_route, at(base, 1))
        .unwrap();
    assert_eq!(
        left.raw_records()[0].raw.attempt_id,
        right.raw_records()[0].raw.attempt_id
    );
    left.stage_start(&left_token, AttemptStage::Connect, at(base, 2))
        .unwrap();
    right
        .stage_start(&right_token, AttemptStage::Connect, at(base, 2))
        .unwrap();
    let left_before = left.raw_records();
    let right_before = right.raw_records();
    let future = at(base, 60_000);

    assert!(matches!(
        right.stage_start(&left_token, AttemptStage::Application, future),
        Err(Error::ForeignAttempt)
    ));
    assert_records_equal(&right.raw_records(), &right_before);
    assert!(matches!(
        right.stage_end(&left_token, AttemptStage::Connect, future),
        Err(Error::ForeignAttempt)
    ));
    assert_records_equal(&right.raw_records(), &right_before);
    assert!(matches!(
        right.finish(
            &left_token,
            future,
            observation(&left_token, ObservedOutcome::TransportOnly)
        ),
        Err(Error::ForeignAttempt)
    ));
    assert_records_equal(&right.raw_records(), &right_before);
    let foreign_callback = Cell::new(false);
    assert!(matches!(
        right.with_route(&left_token, future, |_, _| foreign_callback.set(true)),
        Err(Error::ForeignAttempt)
    ));
    assert!(!foreign_callback.get());
    assert_records_equal(&right.raw_records(), &right_before);
    assert_records_equal(&left.raw_records(), &left_before);

    // A rejected far-future event cannot move either capture's event clock or
    // route cache clock. The real owners still finish their current stages.
    left.stage_end(&left_token, AttemptStage::Connect, at(base, 3))
        .unwrap();
    right
        .stage_end(&right_token, AttemptStage::Connect, at(base, 3))
        .unwrap();
    left.best_route(at(base, 4)).unwrap();
    right.best_route(at(base, 4)).unwrap();
    left.with_route(&left_token, at(base, 5), |permit, bound| {
        assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
        assert_eq!(*bound, context(7));
    })
    .unwrap();
    right
        .with_route(&right_token, at(base, 5), |permit, bound| {
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
            assert_eq!(*bound, context(7));
        })
        .unwrap();
    assert_pending(&left, 1);
    assert_pending(&right, 1);
}

#[test]
fn identical_cohort_recreation_rejects_old_token_with_equal_numeric_ids() {
    let base = Instant::now();
    let key = cohort(33);
    let mut former = capture(key.clone(), 2);
    let route = fresh_route(&mut former, base);
    let old = former.begin(303, context(0), route, at(base, 1)).unwrap();
    let old_attempt = former.raw_records()[0].raw.attempt_id;
    drop(former);

    let mut recreated = capture(key.clone(), 2);
    let route = fresh_route(&mut recreated, base);
    let current = recreated
        .begin(303, context(0), route, at(base, 1))
        .unwrap();
    assert_eq!(recreated.cohort(), &key);
    assert_eq!(current.run_id(), old.run_id());
    assert_eq!(current.original_id(), old.original_id());
    assert_eq!(current.route_generation(), old.route_generation());
    assert_eq!(current.context(), old.context());
    assert_eq!(recreated.raw_records()[0].raw.attempt_id, old_attempt);
    let before = recreated.raw_records();
    assert!(matches!(
        recreated.stage_start(&old, AttemptStage::Connect, at(base, 60_000)),
        Err(Error::ForeignAttempt)
    ));
    assert!(matches!(
        recreated.with_route(&old, at(base, 60_000), |_, _| panic!(
            "foreign token dispatched"
        )),
        Err(Error::ForeignAttempt)
    ));
    assert_records_equal(&recreated.raw_records(), &before);
    recreated.best_route(at(base, 2)).unwrap();
    recreated
        .stage_start(&current, AttemptStage::Connect, at(base, 2))
        .unwrap();
    recreated
        .stage_end(&current, AttemptStage::Connect, at(base, 3))
        .unwrap();
    recreated
        .finish(
            &current,
            at(base, 4),
            observation(&current, ObservedOutcome::Uncertain),
        )
        .unwrap();
}

#[test]
fn foreign_cache_handle_cannot_admit_an_attempt_at_equal_generation() {
    let base = Instant::now();
    let mut source = capture(cohort(41), 2);
    let mut target = capture(cohort(42), 2);
    let foreign = fresh_route(&mut source, base);
    let own = fresh_route(&mut target, base);
    assert_eq!(foreign.generation(), own.generation());
    assert_eq!(foreign.address(), own.address());
    assert_eq!(foreign.port(), own.port());
    assert_eq!(foreign.expires_at(), own.expires_at());
    assert!(matches!(
        target.begin(401, context(1), foreign, at(base, 1)),
        Err(Error::Route(RouteError::StaleRouteGeneration))
    ));
    assert!(target.raw_records().is_empty());
    // Rejected admission must not consume the original ID or capacity.
    let token = target.begin(401, context(1), own, at(base, 1)).unwrap();
    target
        .with_route(&token, at(base, 2), |permit, _| {
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
        })
        .unwrap();
    assert_pending(&target, 1);
}

#[test]
fn expiry_and_route_replacement_block_dispatch_before_callback() {
    let base = Instant::now();
    let mut expired = capture(cohort(51), 2);
    let route = fresh_route(&mut expired, base);
    let expiry = route.expires_at();
    let token = expired.begin(501, context(1), route, at(base, 1)).unwrap();
    let before = expired.raw_records();
    let calls = Cell::new(0);
    assert!(matches!(
        expired.with_route(&token, expiry, |_, _| calls.set(calls.get() + 1)),
        Err(Error::Route(RouteError::ExpiredRoute))
    ));
    assert_eq!(calls.get(), 0);
    assert_records_equal(&expired.raw_records(), &before);
    assert_pending(&expired, 1);

    let mut replaced = capture(cohort(52), 2);
    let old_route = fresh_route(&mut replaced, base);
    let old_generation = old_route.generation();
    let token = replaced
        .begin(502, context(1), old_route, at(base, 1))
        .unwrap();
    let before = replaced.raw_records();
    let new_route = fresh_route(&mut replaced, at(base, 2));
    assert_ne!(new_route.generation(), old_generation);
    assert!(matches!(
        replaced.with_route(&token, at(base, 3), |_, _| calls.set(calls.get() + 1)),
        Err(Error::Route(RouteError::StaleRouteGeneration))
    ));
    assert_eq!(calls.get(), 0);
    assert_records_equal(&replaced.raw_records(), &before);
    assert_pending(&replaced, 1);
}

#[test]
fn each_original_dispatches_once_and_callback_results_never_complete_it() {
    let base = Instant::now();
    let mut capture = capture(cohort(61), 2);
    let route = fresh_route(&mut capture, base);
    let failed = capture
        .begin(601, context(0), route.clone(), at(base, 1))
        .unwrap();
    let succeeded = capture.begin(602, context(0), route, at(base, 2)).unwrap();
    let calls = Cell::new(0);
    let callback_error = capture
        .with_route(&failed, at(base, 3), |permit, bound| {
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
            assert_eq!(*bound, context(0));
            calls.set(calls.get() + 1);
            Err::<(), _>("synthetic dispatch uncertainty")
        })
        .unwrap();
    assert_eq!(callback_error, Err("synthetic dispatch uncertainty"));
    let returned = capture
        .with_route(&succeeded, at(base, 4), |_, _| {
            calls.set(calls.get() + 1);
            7
        })
        .unwrap();
    assert_eq!(returned, 7);
    assert_eq!(calls.get(), 2);
    let before = capture.raw_records();
    for token in [failed.clone(), succeeded.clone()] {
        assert!(matches!(
            capture.with_route(&token, at(base, 5), |_, _| calls.set(calls.get() + 1)),
            Err(Error::AlreadyDispatched)
        ));
    }
    assert_eq!(calls.get(), 2);
    assert_records_equal(&capture.raw_records(), &before);
    assert_pending(&capture, 2);
}

#[test]
fn callback_panic_consumes_dispatch_without_fabricating_completion() {
    let base = Instant::now();
    let mut capture = capture(cohort(71), 1);
    let route = fresh_route(&mut capture, base);
    let token = capture.begin(701, context(1), route, at(base, 1)).unwrap();
    let calls = Cell::new(0);
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        let _: Result<(), Error> = capture.with_route(&token, at(base, 2), |_, _| {
            calls.set(calls.get() + 1);
            panic!("synthetic dispatch panic");
        });
    }));
    assert!(panicked.is_err());
    assert_eq!(calls.get(), 1);
    assert_pending(&capture, 1);
    assert!(matches!(
        capture.with_route(&token.clone(), at(base, 3), |_, _| calls
            .set(calls.get() + 1)),
        Err(Error::AlreadyDispatched)
    ));
    assert_eq!(calls.get(), 1);
    capture
        .finish(
            &token,
            at(base, 4),
            observation(&token, ObservedOutcome::Uncertain),
        )
        .unwrap();
    assert_eq!(
        capture.raw_records()[0]
            .raw
            .observation
            .as_ref()
            .unwrap()
            .outcome,
        ObservedOutcome::Uncertain
    );
}

#[test]
fn rejected_finish_preserves_pending_correlation_and_accepts_exact_result() {
    let base = Instant::now();
    let key = cohort(81);
    let mut capture = capture(key.clone(), 1);
    let route = fresh_route(&mut capture, base);
    let token = capture.begin(801, context(0), route, at(base, 1)).unwrap();
    capture
        .stage_start(&token, AttemptStage::Connect, at(base, 2))
        .unwrap();
    capture
        .stage_end(&token, AttemptStage::Connect, at(base, 5))
        .unwrap();
    let before = capture.raw_records();
    let exact = observation(&token, ObservedOutcome::TransportOnly);
    let mut wrong_original = exact.clone();
    wrong_original.original_id = 802;
    let mut wrong_route = exact.clone();
    wrong_route.route_generation += 1;
    for wrong in [wrong_original, wrong_route] {
        assert!(matches!(
            capture.finish(&token, at(base, 60_000), wrong),
            Err(Error::Capture(CaptureError::ObservationMismatch))
        ));
        assert_records_equal(&capture.raw_records(), &before);
        assert_pending(&capture, 1);
    }
    capture.finish(&token, at(base, 6), exact.clone()).unwrap();
    let final_records = capture.raw_records();
    assert_eq!(capture.cohort(), &key);
    assert_eq!(token.run_id(), key.run_id);
    assert_eq!(token.context(), context(0));
    assert_eq!(final_records[0].context, context(0));
    assert_eq!(final_records[0].raw.original_id, 801);
    assert_eq!(
        final_records[0].raw.route_generation,
        token.route_generation()
    );
    assert_eq!(final_records[0].raw.elapsed_us, Some(5_000));
    assert_eq!(final_records[0].raw.observation, Some(exact));
    assert!(final_records[0]
        .raw
        .stage_intervals_us
        .contains(&(AttemptStage::Connect, Some(3_000))));

    // Mutating a returned snapshot cannot change the owner's raw evidence.
    let mut changed_snapshot = capture.raw_records();
    changed_snapshot[0].context.target_id = [9; 32];
    changed_snapshot[0].raw.original_id = 999;
    changed_snapshot[0]
        .raw
        .observation
        .as_mut()
        .unwrap()
        .outcome = ObservedOutcome::ReadyReported;
    assert_records_equal(&capture.raw_records(), &final_records);
    assert!(matches!(
        capture.finish(
            &token,
            at(base, 7),
            observation(&token, ObservedOutcome::ReadyReported)
        ),
        Err(Error::FinishedAttempt)
    ));
    assert!(matches!(
        capture.with_route(&token, at(base, 7), |_, _| panic!(
            "finished original dispatched"
        )),
        Err(Error::FinishedAttempt)
    ));
    assert_records_equal(&capture.raw_records(), &final_records);
}

#[test]
fn refresh_completion_clock_controls_configured_hint_freshness() {
    let base = Instant::now();
    let completed = at(base, 20_000);
    let mut capture = capture(cohort(91), 1);
    let mut first = true;
    capture
        .refresh_with_clock(|| {
            if first {
                first = false;
                base
            } else {
                completed
            }
        })
        .unwrap();
    let route = capture.best_route(completed).unwrap();
    assert_eq!(route.expires_at(), completed + Duration::from_secs(10));
    let token = capture.begin(901, context(0), route, completed).unwrap();
    capture
        .with_route(&token, at(completed, 1), |permit, _| {
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
        })
        .unwrap();
    assert_pending(&capture, 1);
}

#[test]
fn transport_only_report_never_claims_ready_or_independent_verification() {
    // The frozen oracle needs 100 completed records. Every fixture outcome is
    // explicitly TransportOnly; these synthetic intervals are not benchmarks.
    let base = Instant::now();
    let key = cohort(101);
    let mut capture = capture(key.clone(), 100);
    let route = fresh_route(&mut capture, base);
    for index in 0..100_u64 {
        let token = capture
            .begin(
                u128::from(index + 1),
                context(0),
                route.clone(),
                at(base, index * 3),
            )
            .unwrap();
        capture
            .with_route(&token, at(base, index * 3 + 1), |permit, bound| {
                assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
                assert_eq!(*bound, context(0));
            })
            .unwrap();
        capture
            .finish(
                &token,
                at(base, index * 3 + 2),
                observation(&token, ObservedOutcome::TransportOnly),
            )
            .unwrap();
    }
    let report = capture.report().unwrap();
    assert_eq!(report.cohort, key);
    assert!(!report.independently_verified);
    assert_eq!(report.gate.attempts, 100);
    assert_eq!(report.gate.successes, 0);
    assert!(!report.gate.passed);
    assert_eq!(report.gate.p50_us, None);
    assert_eq!(report.gate.p95_us, None);
    assert_eq!(report.records.len(), 100);
    for record in &report.records {
        assert_eq!(
            record.observation.as_ref().unwrap().outcome,
            ObservedOutcome::TransportOnly
        );
        assert_eq!(record.elapsed_us, Some(2_000));
    }
    let bound = capture.raw_records();
    for (index, record) in bound.iter().enumerate() {
        assert_eq!(record.context, context(0));
        assert_eq!(record.raw.original_id, index as u128 + 1);
        assert_eq!(record.raw.route_generation, route.generation());
        assert_eq!(record.raw.start_offset_us, index as u64 * 3_000);
    }
}

#[test]
fn only_physical_capture_dispatches_an_unclassified_provider() {
    struct Spy(std::rc::Rc<Cell<usize>>);
    impl DnsSdMdnsProvider for Spy {
        fn poll(
            &mut self,
            _: &ProviderRequest,
            _: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            self.0.set(self.0.get() + 1);
            Err(ProviderError::Unavailable)
        }
    }
    for (mode, expected) in [(RunMode::Synthetic, 0), (RunMode::Physical, 2)] {
        let calls = std::rc::Rc::new(Cell::new(0));
        let mut key = cohort(1);
        key.mode = mode;
        let fallback =
            ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("127.0.0.1", 4444, None, 10)])
                .unwrap();
        let mut capture = ConnectionCapture::new(Spy(calls.clone()), fallback, key, 2).unwrap();
        assert!(capture.refresh_live().unwrap().fallback_used);
        assert!(
            capture
                .refresh_with_clock(Instant::now)
                .unwrap()
                .fallback_used
        );
        assert_eq!(calls.get(), expected, "{mode:?}");
    }
}

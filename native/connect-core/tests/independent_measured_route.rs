//! Actual Core discovery/cache composition; synthetic provider and clock only.
use fast_connect_gate::Scenario;
use rdc_connect_core::{
    benchmark_evidence::{BenchmarkPlan, PlannedAttempt, Provenance},
    measured_route::{select_with_clock, SelectionCause, SelectionPolicy, SelectionRequest},
    request_timing::RequestLedger,
    route_capture::{AttemptContext, ConnectionCapture, Error},
};
use rdc_fc1_discovery::{
    capture::{
        Architecture, CacheState, CohortKey, EndpointObservation, ObservedOutcome, RunMode,
        SecurityFlags,
    },
    AuthorizationState, CandidateSource, ConfiguredPeer, ConfiguredPeerFallback, DnsSdMdnsProvider,
    ProviderError, ProviderOutput, ProviderRequest, RouteError,
};
use std::{
    collections::VecDeque,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

struct Provider {
    calls: Arc<AtomicUsize>,
    panic: bool,
}
impl DnsSdMdnsProvider for Provider {
    fn synthetic_safe(&self) -> bool {
        true
    }
    fn poll(
        &mut self,
        _: &ProviderRequest,
        _: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(!self.panic, "inert provider panic");
        Err(ProviderError::Unavailable)
    }
}
fn key() -> CohortKey {
    CohortKey {
        run_id: 91,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Warm,
        host: "measured-route-fixture".into(),
        architecture: Architecture::Arm64,
        environment_sha256: "a".repeat(64),
        mode: RunMode::Synthetic,
    }
}
fn ctx() -> AttemptContext {
    AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation: 99,
    }
}
fn ledger(epoch: Instant, ids: &[u128]) -> RequestLedger {
    let p = BenchmarkPlan::new(
        key(),
        ids.iter()
            .map(|&original_id| PlannedAttempt {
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
    RequestLedger::new(p, epoch)
}
fn capture(
    k: CohortKey,
    calls: &Arc<AtomicUsize>,
    fallback: bool,
    panic: bool,
) -> ConnectionCapture<Provider> {
    let hints = if fallback {
        vec![ConfiguredPeer::new("192.0.2.2", 4444, None, 10)]
    } else {
        vec![]
    };
    ConnectionCapture::new(
        Provider {
            calls: calls.clone(),
            panic,
        },
        ConfiguredPeerFallback::new(hints).unwrap(),
        k,
        1,
    )
    .unwrap()
}
fn request(id: u128, now: Instant, deadline: Instant, policy: SelectionPolicy) -> SelectionRequest {
    SelectionRequest {
        original_id: id,
        context: ctx(),
        started_at: now,
        deadline,
        policy,
    }
}
fn clock(now: Instant, millis: &[u64]) -> impl FnMut() -> Instant {
    let mut q: VecDeque<_> = millis
        .iter()
        .map(|v| now + Duration::from_millis(*v))
        .collect();
    move || q.pop_front().expect("unexpected extra clock observation")
}
fn outcome(l: &RequestLedger, index: usize) -> ObservedOutcome {
    l.raw_records()[index].pre_route.as_ref().unwrap().outcome
}
#[test]
fn actual_no_route_settles_original_without_fabricated_capture() {
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut l = ledger(now, &[1]);
    let failure = select_with_clock(
        &mut l,
        capture(key(), &calls, false, false),
        request(
            1,
            now,
            now + Duration::from_secs(1),
            SelectionPolicy::Refresh,
        ),
        clock(now, &[10, 30, 40]),
    )
    .err()
    .unwrap();
    assert!(matches!(
        failure.cause,
        SelectionCause::Capture(Error::Route(RouteError::NoFreshRoute))
    ));
    assert!(failure.terminal_recorded && failure.timing_error.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(failure.discovery.unwrap().accepted_candidates, 0);
    let r = l.raw_records();
    assert_eq!(r[0].elapsed_us, Some(40000));
    assert!(r[0].bound.is_none());
    assert_eq!(outcome(&l, 0), ObservedOutcome::Failed);
    assert!(l.report().is_err());
    assert_eq!(l.export().unwrap().terminal, 1);
}
#[test]
fn fallback_owner_route_and_exact_token_feed_existing_capture() {
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut l = ledger(now, &[1]);
    let mut selected = select_with_clock(
        &mut l,
        capture(key(), &calls, true, false),
        request(
            1,
            now,
            now + Duration::from_secs(1),
            SelectionPolicy::Refresh,
        ),
        clock(now, &[10, 30, 40]),
    )
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(selected.discovery.as_ref().unwrap().fallback_used);
    assert_eq!(selected.route.source(), CandidateSource::ConfiguredPeerHint);
    assert_eq!(selected.selected_at, now + Duration::from_millis(40));
    assert_ne!(selected.route.generation(), ctx().authority_generation);
    let t = selected
        .capture
        .begin(1, ctx(), selected.route, selected.selected_at)
        .unwrap();
    selected
        .capture
        .with_route(&t, selected.selected_at, |permit, context| {
            assert_eq!(*context, ctx());
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
        })
        .unwrap();
    let end = now + Duration::from_millis(60);
    selected
        .capture
        .finish(
            &t,
            end,
            EndpointObservation {
                original_id: 1,
                route_generation: t.route_generation(),
                outcome: ObservedOutcome::Cancelled,
                evidence_sha256: String::new(),
                flags: SecurityFlags::default(),
            },
        )
        .unwrap();
    let records = selected.capture.raw_records();
    l.finish_bound(&selected.token, end, selected.capture.cohort(), &records[0])
        .unwrap();
    assert_eq!(l.raw_records()[0].elapsed_us, Some(60000));
    assert_eq!(
        l.raw_records()[0].bound.as_ref().unwrap().elapsed_us,
        Some(20000)
    );
    assert_eq!(l.export().unwrap().terminal, 1);
}
#[test]
fn deadlines_before_and_after_provider_never_return_route() {
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut l = ledger(now, &[1, 2]);
    let deadline = now + Duration::from_millis(20);
    let a = select_with_clock(
        &mut l,
        capture(key(), &calls, true, false),
        request(1, now, deadline, SelectionPolicy::Refresh),
        clock(now, &[20]),
    )
    .err()
    .unwrap();
    assert!(matches!(a.cause, SelectionCause::Deadline));
    assert!(a.terminal_recorded);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let b = select_with_clock(
        &mut l,
        capture(key(), &calls, true, false),
        request(2, now, deadline, SelectionPolicy::Refresh),
        clock(now, &[10, 21]),
    )
    .err()
    .unwrap();
    assert!(matches!(b.cause, SelectionCause::Deadline));
    assert!(b.terminal_recorded);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(outcome(&l, 0), ObservedOutcome::TimedOut);
    assert_eq!(outcome(&l, 1), ObservedOutcome::TimedOut);
    assert_eq!(l.raw_records()[1].elapsed_us, Some(21000));
}
#[test]
fn regressing_clock_and_provider_panic_keep_original_pending_no_replay() {
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut l = ledger(now, &[1, 2]);
    let req = request(
        1,
        now,
        now + Duration::from_secs(1),
        SelectionPolicy::Refresh,
    );
    let f = select_with_clock(
        &mut l,
        capture(key(), &calls, true, false),
        req,
        clock(now, &[10, 9]),
    )
    .err()
    .unwrap();
    assert!(matches!(f.cause, SelectionCause::ClockRegression));
    assert!(!f.terminal_recorded);
    assert!(l.raw_records()[0].elapsed_us.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        select_with_clock(&mut l, capture(key(), &calls, true, false), req, || panic!(
            "duplicate sampled clock"
        ))
        .is_err()
    );
    let req2 = request(
        2,
        now,
        now + Duration::from_secs(1),
        SelectionPolicy::Refresh,
    );
    let p = catch_unwind(AssertUnwindSafe(|| {
        select_with_clock(
            &mut l,
            capture(key(), &calls, true, true),
            req2,
            clock(now, &[10]),
        )
    }));
    assert!(p.is_err());
    assert!(l.raw_records()[1].elapsed_us.is_none());
    assert!(select_with_clock(
        &mut l,
        capture(key(), &calls, true, false),
        req2,
        || panic!("duplicate sampled clock")
    )
    .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(l.export().unwrap().pending, 2);
}
#[test]
fn wrong_cohort_and_nonempty_capture_are_refused_before_poll() {
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut l = ledger(now, &[1]);
    let req = request(
        1,
        now,
        now + Duration::from_secs(1),
        SelectionPolicy::Refresh,
    );
    let mut bad = key();
    bad.run_id += 1;
    let f = select_with_clock(&mut l, capture(bad, &calls, true, false), req, || {
        panic!("wrong cohort polled clock")
    })
    .err()
    .unwrap();
    assert!(matches!(f.cause, SelectionCause::CohortMismatch));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let mut c = capture(key(), &calls, true, false);
    c.refresh_with_clock(|| now).unwrap();
    let route = c.best_route(now).unwrap();
    let _ = c.begin(99, ctx(), route, now).unwrap();
    let f = select_with_clock(&mut l, c, req, || panic!("nonempty capture polled clock"))
        .err()
        .unwrap();
    assert!(matches!(f.cause, SelectionCause::CaptureNotEmpty));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(l.export().unwrap().missing, 1);
}
#[test]
fn cached_selection_does_not_poll_and_expired_route_is_not_returned() {
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut l = ledger(now, &[1, 2]);
    let mut c = capture(key(), &calls, true, false);
    c.refresh_with_clock(|| now).unwrap();
    let s = select_with_clock(
        &mut l,
        c,
        request(
            1,
            now,
            now + Duration::from_secs(20),
            SelectionPolicy::Cached,
        ),
        clock(now, &[1, 2]),
    )
    .unwrap();
    assert!(s.discovery.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let mut c = capture(key(), &calls, true, false);
    c.refresh_with_clock(|| now).unwrap();
    let f = select_with_clock(
        &mut l,
        c,
        request(
            2,
            now,
            now + Duration::from_secs(20),
            SelectionPolicy::Cached,
        ),
        clock(now, &[9999, 10000]),
    )
    .err()
    .unwrap();
    assert!(matches!(
        f.cause,
        SelectionCause::Capture(Error::Route(RouteError::ExpiredRoute))
    ));
    assert!(f.terminal_recorded);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(outcome(&l, 1), ObservedOutcome::Failed);
}

#[test]
fn universal_native_hint_preserves_capture_identity_and_single_dispatch() {
    use rdc_connect_core::device_profile::{ConnectionMode, DeviceProfile, PROFILE_SCHEMA};
    use rdc_connect_core::universal_route::{RouteBinding, RouteDirectory, RoutePolicy, Transport};
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut native = capture(key(), &calls, true, false);
    let mut foreign = capture(key(), &calls, true, false);
    native.refresh_with_clock(|| now).unwrap();
    foreign.refresh_with_clock(|| now).unwrap();
    let b = RouteBinding::from_profile(&DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: ctx().target_id,
        target: ctx().target_id,
        mode: ConnectionMode::NativePeer,
        adapter_id: None,
        os_family: "macos".into(),
        os_version: "26".into(),
        architecture: "arm64".into(),
        device_family: "fixture".into(),
        capabilities: vec![],
    })
    .unwrap();
    let mut routes = RouteDirectory::new();
    routes
        .replace_native_discovery(&mut native, &b, vec![], now)
        .unwrap();
    let policy = RoutePolicy::new(vec![Transport::Ip]).unwrap();
    let selected = routes
        .select(&b, &policy, now, now + Duration::from_secs(1))
        .unwrap();
    assert!(routes
        .resolve_native(&selected, &b, &mut foreign, ctx(), now)
        .is_err());
    let mut wrong = ctx();
    wrong.target_id = [3; 32];
    assert!(routes
        .resolve_native(&selected, &b, &mut native, wrong, now)
        .is_err());
    let (handle, deadline) = routes
        .resolve_native(&selected, &b, &mut native, ctx(), now)
        .unwrap();
    assert_eq!(deadline, now + Duration::from_secs(1));
    let token = native.begin(1, ctx(), handle, now).unwrap();
    let mut dispatched = 0;
    native
        .with_route(&token, now, |permit, context| {
            dispatched += 1;
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
            assert_eq!(*context, ctx());
            assert_eq!(permit.port(), 4444);
        })
        .unwrap();
    assert!(matches!(
        native.with_route(&token, now, |_, _| panic!("duplicate dispatch")),
        Err(Error::AlreadyDispatched)
    ));
    assert_eq!(dispatched, 1);
    let later = now + Duration::from_millis(1);
    native.refresh_with_clock(|| later).unwrap();
    assert!(routes
        .resolve_native(&selected, &b, &mut native, ctx(), later)
        .is_err());
    routes
        .replace_native_discovery(&mut native, &b, vec![], later)
        .unwrap();
    assert!(routes
        .resolve_native(&selected, &b, &mut native, ctx(), later)
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn universal_native_discovery_does_not_implicitly_dispatch_adapter_hints() {
    use rdc_connect_core::device_profile::{ConnectionMode, DeviceProfile, PROFILE_SCHEMA};
    use rdc_connect_core::universal_route::{
        RouteBinding, RouteDirectory, RouteError as UniversalError, RouteObservation, RoutePath,
        RoutePolicy, Transport,
    };
    let now = Instant::now();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut native = capture(key(), &calls, false, false);
    native.refresh_with_clock(|| now).unwrap();
    let b = RouteBinding::from_profile(&DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: ctx().target_id,
        target: ctx().target_id,
        mode: ConnectionMode::NativePeer,
        adapter_id: None,
        os_family: "macos".into(),
        os_version: "26".into(),
        architecture: "arm64".into(),
        device_family: "fixture".into(),
        capabilities: vec![],
    })
    .unwrap();
    let mut routes = RouteDirectory::new();
    routes
        .replace_native_discovery(
            &mut native,
            &b,
            vec![RouteObservation {
                id: [9; 32],
                binding: b.clone(),
                path: RoutePath::AdapterHint {
                    transport: Transport::Bluetooth,
                    locator: [8; 32],
                },
                observed_at: now,
                expires_at: now + Duration::from_secs(1),
            }],
            now,
        )
        .unwrap();
    let ip = RoutePolicy::new(vec![Transport::Ip]).unwrap();
    assert!(matches!(
        routes.select(&b, &ip, now, now + Duration::from_secs(1)),
        Err(UniversalError::NoRoute)
    ));
    let allowed = RoutePolicy::new(vec![Transport::Ip, Transport::Bluetooth]).unwrap();
    let selected = routes
        .select(&b, &allowed, now, now + Duration::from_secs(1))
        .unwrap();
    assert!(routes
        .resolve_native(&selected, &b, &mut native, ctx(), now)
        .is_err());
    assert!(native.raw_records().is_empty());
}

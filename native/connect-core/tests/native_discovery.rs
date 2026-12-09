//! Native constructor integration. Every explicit refresh is pre-cancelled.
//! The fixture hints never produce network I/O or pairing authority.
use fast_connect_gate::Scenario;
use rdc_connect_core::native_discovery::{native_capture, NativeCaptureError};
use rdc_connect_core::route_capture::{AttemptContext, ConnectionCapture, Error};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CaptureError, CohortKey, EndpointObservation, ObservedOutcome,
    RunMode, SecurityFlags, MAX_CAPTURE_ATTEMPTS,
};
use rdc_fc1_discovery::{
    AuthorizationState, CandidateSource, ConfiguredPeer, DiscoveryError, ProviderError,
    ProviderPollStatus, RouteError, MAX_CONFIGURED_PEERS,
};
use rdc_fc1_native_dnssd::NativeDnsSdProvider;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn cohort() -> CohortKey {
    CohortKey {
        run_id: 123,
        scenario: Scenario::PairedConnect,
        cache: CacheState::Warm,
        host: "native-constructor-fixture".to_owned(),
        architecture: if cfg!(target_arch = "aarch64") {
            Architecture::Arm64
        } else {
            Architecture::Intel
        },
        environment_sha256: "1".repeat(64),
        mode: RunMode::Synthetic,
    }
}

fn hint() -> ConfiguredPeer {
    ConfiguredPeer::new("192.0.2.2", 4444, None, 10)
}

#[test]
fn construction_is_inert_and_shares_the_exact_core_provider_type() {
    let key = cohort();
    let (mut capture, flag): (ConnectionCapture<NativeDnsSdProvider>, Arc<AtomicBool>) =
        native_capture(
            "_rdc-fixture._tcp",
            1,
            Duration::from_millis(20),
            vec![hint()],
            key.clone(),
            4,
        )
        .unwrap();
    assert_eq!(capture.cohort(), &key);
    assert!(!flag.load(Ordering::Acquire));
    assert!(capture.raw_records().is_empty());
    assert!(matches!(
        capture.best_route(Instant::now()),
        Err(Error::Route(RouteError::NoFreshRoute))
    ));
}

#[test]
fn invalid_native_parameters_propagate_the_provider_error() {
    for (kind, interface, budget) in [
        ("_rdc-fixture._udp", 1, Duration::from_millis(20)),
        ("_rdc-fixture._tcp", 0, Duration::from_millis(20)),
        ("_rdc-fixture._tcp", 1, Duration::ZERO),
        ("_rdc-fixture._tcp", 1, Duration::from_millis(1001)),
    ] {
        assert!(matches!(
            native_capture(kind, interface, budget, vec![], cohort(), 4),
            Err(NativeCaptureError::Provider(
                ProviderError::MalformedResponse
            ))
        ));
    }
}

#[test]
fn invalid_fallback_and_capture_parameters_remain_distinct() {
    let budget = Duration::from_millis(20);
    assert!(matches!(
        native_capture(
            "_rdc-fixture._tcp",
            1,
            budget,
            vec![hint(); MAX_CONFIGURED_PEERS + 1],
            cohort(),
            4
        ),
        Err(NativeCaptureError::Fallback(
            DiscoveryError::TooManyConfiguredPeers
        ))
    ));
    for capacity in [0, MAX_CAPTURE_ATTEMPTS + 1] {
        assert!(matches!(
            native_capture("_rdc-fixture._tcp", 1, budget, vec![], cohort(), capacity),
            Err(NativeCaptureError::Capture(Error::Capture(
                CaptureError::InvalidCapacity
            )))
        ));
    }
    let mut invalid = cohort();
    invalid.run_id = 0;
    assert!(matches!(
        native_capture("_rdc-fixture._tcp", 1, budget, vec![], invalid, 4),
        Err(NativeCaptureError::Capture(Error::Capture(
            CaptureError::InvalidCohort
        )))
    ));
}

#[test]
fn cancellation_handles_are_per_provider_and_outlive_the_capture() {
    let (first, a) = native_capture(
        "_rdc-fixture._tcp",
        1,
        Duration::from_millis(20),
        vec![],
        cohort(),
        4,
    )
    .unwrap();
    let (_second, b) = native_capture(
        "_rdc-fixture._tcp",
        1,
        Duration::from_millis(20),
        vec![],
        cohort(),
        4,
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&a, &b));
    a.store(true, Ordering::Release);
    assert!(!b.load(Ordering::Acquire));
    drop(first);
    assert!(a.load(Ordering::Acquire));
}

#[test]
fn pre_cancelled_native_refresh_preserves_fallback_and_original_context() {
    let (mut capture, cancel) = native_capture(
        "_rdc-fixture._tcp",
        1,
        Duration::from_millis(20),
        vec![hint()],
        cohort(),
        1,
    )
    .unwrap();
    cancel.store(true, Ordering::Release);
    let now = Instant::now();
    let report = capture.refresh_with_clock(|| now).unwrap();
    assert_eq!(
        report.primary_status,
        ProviderPollStatus::Failed(ProviderError::Unavailable)
    );
    assert!(report.fallback_used);
    assert_eq!(report.accepted_candidates, 1);
    let route = capture.best_route(now).unwrap();
    let context = AttemptContext {
        peer_id: [1; 32],
        target_id: [2; 32],
        authority_generation: 900,
    };
    let token = capture.begin(71, context, route, now).unwrap();
    assert_eq!(token.context(), context);
    assert_ne!(token.route_generation(), context.authority_generation);
    capture
        .with_route(&token, now, |permit, ctx| {
            assert_eq!(*ctx, context);
            assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);
            assert_eq!(permit.source(), CandidateSource::ConfiguredPeerHint);
            assert_eq!(permit.port(), 4444);
        })
        .unwrap();
    capture
        .finish(
            &token,
            now,
            EndpointObservation {
                original_id: 71,
                route_generation: token.route_generation(),
                outcome: ObservedOutcome::Cancelled,
                evidence_sha256: String::new(),
                flags: SecurityFlags::default(),
            },
        )
        .unwrap();
    let records = capture.raw_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].context, context);
    assert_eq!(records[0].raw.original_id, 71);
    assert_eq!(
        records[0].raw.observation.as_ref().unwrap().outcome,
        ObservedOutcome::Cancelled
    );
}

#[test]
fn pre_cancelled_live_refresh_without_hints_never_creates_a_route() {
    let (mut capture, flag) = native_capture(
        "_rdc-fixture._tcp",
        1,
        Duration::from_millis(20),
        vec![],
        cohort(),
        4,
    )
    .unwrap();
    flag.store(true, Ordering::Release);
    let report = capture.refresh_live().unwrap();
    assert_eq!(
        report.primary_status,
        ProviderPollStatus::Failed(ProviderError::Unavailable)
    );
    assert_eq!(report.accepted_candidates, 0);
    assert!(matches!(
        capture.best_route(Instant::now()),
        Err(Error::Route(RouteError::NoFreshRoute))
    ));
    assert!(capture.raw_records().is_empty());
}

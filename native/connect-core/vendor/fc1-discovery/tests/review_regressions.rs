use rdc_fc1_discovery::*;
use std::time::{Duration, Instant};

#[test]
fn pending_original_remains_in_success_denominator() {
    let now = Instant::now();
    let mut ledger = AttemptLedger::new(128).unwrap();
    for _ in 0..99 {
        let id = ledger.begin_attempt(AttemptCohort::Cold, 1, now).unwrap();
        ledger
            .finish_success(
                id,
                now + Duration::from_millis(1),
                AttemptSuccessEvidence {
                    route_generation: 1,
                    kind: SuccessKind::ApplicationReady,
                },
            )
            .unwrap();
    }
    ledger.begin_attempt(AttemptCohort::Cold, 1, now).unwrap();
    let ratio = ledger.summary(AttemptCohort::Cold).success_ratio().unwrap();
    assert_eq!(ratio.numerator, 99);
    assert_eq!(
        ratio.denominator, 100,
        "pending originals must stay in the full denominator"
    );
}
#[test]
fn full_ledger_retains_raw_terminal_evidence() {
    let now = Instant::now();
    let mut ledger = AttemptLedger::new(1).unwrap();
    let original = ledger.begin_attempt(AttemptCohort::Cold, 1, now).unwrap();
    ledger
        .finish_timeout(original, now + Duration::from_millis(5))
        .unwrap();
    assert_eq!(
        ledger.begin_attempt(AttemptCohort::Cold, 1, now + Duration::from_millis(6)),
        Err(AttemptError::LedgerFull),
        "capacity must reject admission, not discard original raw timing"
    );
    assert!(ledger.record(original).is_some());
}

struct Snapshot(Vec<RawAdvertisement>);
impl DnsSdMdnsProvider for Snapshot {
    fn synthetic_safe(&self) -> bool {
        true
    }

    fn poll(
        &mut self,
        _: &ProviderRequest,
        output: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        for ad in self.0.clone() {
            output.push(ad)?;
        }
        Ok(())
    }
}
fn hint(address: &str, now: Instant) -> RawAdvertisement {
    RawAdvertisement {
        address: address.into(),
        port: 7777,
        interface: None,
        ttl_secs: 30,
        observed_at: now,
    }
}
fn no_fallback() -> ConfiguredPeerFallback {
    ConfiguredPeerFallback::new(vec![]).unwrap()
}
#[test]
fn mapped_ipv4_destinations_preserve_address_restrictions() {
    let now = Instant::now();
    for address in [
        "::ffff:224.0.0.1",
        "::ffff:0.0.0.0",
        "::ffff:255.255.255.255",
    ] {
        assert!(
            validate_advertisement(&hint(address, now), CandidateSource::DnsSdMdnsHint, now)
                .is_err(),
            "invalid mapped destination admitted: {address}"
        );
    }
}
#[test]
fn unrelated_discovery_does_not_hide_configured_peer() {
    let now = Instant::now();
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("192.0.2.20", 7777, None, 30)])
            .unwrap();
    let mut service = DiscoveryService::new(Snapshot(vec![hint("192.0.2.10", now)]), fallback);
    service.refresh(now).unwrap();
    assert!(
        service
            .routes()
            .iter()
            .any(|r| r.candidate().address().to_string() == "192.0.2.20"),
        "one advertisement must not suppress a different configured peer"
    );
}
#[test]
fn previous_service_route_handle_cannot_cross_incarnations() {
    let now = Instant::now();
    let ad = hint("192.0.2.10", now);
    let mut first = DiscoveryService::new(Snapshot(vec![ad.clone()]), no_fallback());
    first.refresh(now).unwrap();
    let old = first.best_route(now).unwrap();
    let mut reopened = DiscoveryService::new(Snapshot(vec![ad]), no_fallback());
    reopened.refresh(now).unwrap();
    assert!(
        reopened.prepare_connect(&old, now).is_err(),
        "service replacement must retire all old route handles"
    );
}

#[test]
fn configured_input_bounds_are_enforced_before_retention() {
    for peer in [
        ConfiguredPeer::new("x".repeat(65), 7777, None, 30),
        ConfiguredPeer::new(
            "192.0.2.20",
            7777,
            Some(RawInterface::named(&"x".repeat(33))),
            30,
        ),
    ] {
        assert!(ConfiguredPeerFallback::new(vec![peer]).is_err());
    }
}
#[test]
fn oversized_provider_record_is_rejected_by_the_sink() {
    let now = Instant::now();
    let mut service =
        DiscoveryService::new(Snapshot(vec![hint(&"x".repeat(65), now)]), no_fallback());
    let report = service.refresh(now).unwrap();
    assert!(
        matches!(report.primary_status, ProviderPollStatus::Failed(_)),
        "untrusted oversized fields must fail the output sink before retention"
    );
}

#[test]
fn provider_observation_during_poll_is_validated_at_completion() {
    let start = Instant::now();
    let observed = start + Duration::from_millis(5);
    let end = start + Duration::from_millis(10);
    let mut service =
        DiscoveryService::new(Snapshot(vec![hint("192.0.2.10", observed)]), no_fallback());
    let mut times = [start, end].into_iter();
    let report = service
        .refresh_with_clock(|| times.next().unwrap())
        .unwrap();
    assert_eq!(report.accepted_candidates, 1);
    assert_eq!(service.routes()[0].candidate().observed_at(), observed);
}
#[test]
fn route_expiring_during_poll_is_never_published() {
    let start = Instant::now();
    let end = start + Duration::from_secs(2);
    let mut ad = hint("192.0.2.10", start);
    ad.ttl_secs = 1;
    let mut service = DiscoveryService::new(Snapshot(vec![ad]), no_fallback());
    let mut times = [start, end].into_iter();
    let report = service
        .refresh_with_clock(|| times.next().unwrap())
        .unwrap();
    assert_eq!(report.accepted_candidates, 0);
    assert_eq!(report.primary_rejected, 1);
    assert!(service.best_route(end).is_err());
}
#[test]
fn completion_clock_regression_retains_the_high_water_mark() {
    let base = Instant::now();
    let start = base + Duration::from_secs(10);
    let mut service =
        DiscoveryService::new(Snapshot(vec![hint("192.0.2.10", base)]), no_fallback());
    let mut times = [start, base].into_iter();
    assert_eq!(
        service.refresh_with_clock(|| times.next().unwrap()),
        Err(DiscoveryError::ClockRegression)
    );
    assert_eq!(service.best_route(base), Err(RouteError::ClockRegression));
}
#[test]
fn valid_mapped_ipv4_and_ipv4_are_one_endpoint() {
    let now = Instant::now();
    let mut service = DiscoveryService::new(
        Snapshot(vec![
            hint("192.0.2.10", now),
            hint("::ffff:192.0.2.10", now),
        ]),
        no_fallback(),
    );
    let report = service.refresh(now).unwrap();
    assert_eq!(report.accepted_candidates, 1);
    assert_eq!(report.duplicates_merged, 1);
}

#[test]
fn configured_observation_tuple_is_not_aged_by_an_advertisement() {
    let old = Instant::now();
    let now = old + Duration::from_secs(29);
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("192.0.2.10", 7777, None, 30)])
            .unwrap();
    let mut service = DiscoveryService::new(Snapshot(vec![hint("192.0.2.10", old)]), fallback);
    service.refresh(now).unwrap();
    let handle = service.best_route(now + Duration::from_secs(2)).unwrap();
    assert_eq!(handle.source(), CandidateSource::ConfiguredPeerHint);
    assert_eq!(handle.expires_at(), now + Duration::from_secs(30));
    assert_eq!(service.routes()[0].candidate().observed_at(), now);
}
#[test]
fn same_source_observation_tuple_preserves_actual_ttl_origin() {
    let base = Instant::now();
    let mut older = hint("192.0.2.10", base);
    older.ttl_secs = 30;
    let mut newer = hint("192.0.2.10", base + Duration::from_secs(10));
    newer.ttl_secs = 15;
    let now = base + Duration::from_secs(20);
    let mut service = DiscoveryService::new(Snapshot(vec![older, newer]), no_fallback());
    service.refresh(now).unwrap();
    let c = service.routes()[0].candidate();
    assert_eq!(c.expires_at(), base + Duration::from_secs(25));
    assert_eq!(
        c.observed_at() + Duration::from_secs(c.ttl_secs() as u64),
        c.expires_at()
    );
}

#[test]
fn busy_refresh_preserves_generation_without_extending_lifetime() {
    struct Once(bool);
    impl DnsSdMdnsProvider for Once {
        fn synthetic_safe(&self) -> bool {
            true
        }

        fn poll(
            &mut self,
            _: &ProviderRequest,
            _: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            if self.0 {
                return Err(ProviderError::Busy);
            }
            self.0 = true;
            Ok(())
        }
    }
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("127.0.0.1", 443, None, 3)]).unwrap();
    let mut s = DiscoveryService::new(Once(false), fallback);
    let now = Instant::now();
    s.refresh(now).unwrap();
    let handle = s.best_route(now).unwrap();
    let expiry = s.prepare_connect(&handle, now).unwrap().valid_until();
    let later = now + Duration::from_secs(1);
    assert!(matches!(
        s.refresh(later),
        Err(DiscoveryError::ProviderBusy)
    ));
    assert_eq!(
        s.prepare_connect(&handle, later).unwrap().valid_until(),
        expiry
    );
    assert!(s.prepare_connect(&handle, expiry).is_err());
}

#[test]
fn default_constructor_never_polls_unclassified_provider() {
    use std::cell::Cell;
    use std::rc::Rc;
    struct Spy(Rc<Cell<usize>>);
    impl DnsSdMdnsProvider for Spy {
        fn poll(
            &mut self,
            _: &ProviderRequest,
            _: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }
    let calls = Rc::new(Cell::new(0));
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("127.0.0.1", 443, None, 30)]).unwrap();
    let mut implicit = DiscoveryService::new(Spy(calls.clone()), fallback);
    let now = Instant::now();
    implicit.refresh(now).unwrap();
    implicit.refresh_live().unwrap();
    assert_eq!(
        calls.get(),
        0,
        "default discovery must not activate an unclassified provider"
    );
    let handle = implicit.best_route(Instant::now()).unwrap();
    assert!(implicit
        .prepare_connect(&handle, Instant::now())
        .unwrap()
        .requires_loopback());
    let mut explicit = DiscoveryService::for_mode(
        Spy(calls.clone()),
        no_fallback(),
        rdc_fc1_discovery::capture::RunMode::Physical,
    );
    explicit.refresh_live().unwrap();
    assert_eq!(
        calls.get(),
        1,
        "physical discovery must remain explicit and functional"
    );
}

#[test]
fn explicit_refresh_polls_once_without_implicit_retry() {
    use std::cell::Cell;
    use std::rc::Rc;
    struct Counted(Rc<Cell<usize>>);
    impl DnsSdMdnsProvider for Counted {
        fn synthetic_safe(&self) -> bool {
            true
        }

        fn poll(
            &mut self,
            _: &ProviderRequest,
            _: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            let next = self.0.get() + 1;
            self.0.set(next);
            match next {
                1 => Ok(()),
                2 => Err(ProviderError::Busy),
                3 => Err(ProviderError::BackendFailure),
                _ => panic!("unexpected implicit provider retry"),
            }
        }
    }
    let calls = Rc::new(Cell::new(0));
    let fallback =
        ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("127.0.0.1", 443, None, 30)]).unwrap();
    let mut service = DiscoveryService::new(Counted(calls.clone()), fallback);
    let start = Instant::now();
    service.refresh(start).unwrap();
    assert_eq!(calls.get(), 1);
    let generation = service.generation();
    let route = service.best_route(start).unwrap();
    let expires = service
        .prepare_connect(&route, start)
        .unwrap()
        .valid_until();

    let next = start + Duration::from_secs(1);
    service.best_route(next).unwrap();
    service.prepare_connect(&route, next).unwrap();
    assert_eq!(calls.get(), 1, "cache access must not start discovery");

    assert!(matches!(
        service.refresh(next),
        Err(DiscoveryError::ProviderBusy)
    ));
    assert_eq!(calls.get(), 2, "contention must not retry");
    assert_eq!(service.generation(), generation);
    assert_eq!(
        service.prepare_connect(&route, next).unwrap().valid_until(),
        expires
    );

    service.refresh(start + Duration::from_secs(2)).unwrap();
    assert_eq!(calls.get(), 3, "provider failure must not retry");
}

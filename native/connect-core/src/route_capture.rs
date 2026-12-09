use std::sync::Arc;
use std::time::Instant;

use rdc_fc1_discovery::capture::{
    Capture, CaptureError, CaptureReport, CohortKey, EndpointObservation, RawAttempt,
};
use rdc_fc1_discovery::{
    AttemptId, AttemptStage, ConfiguredPeerFallback, ConnectPermit, DiscoveryError,
    DiscoveryReport, DiscoveryService, DnsSdMdnsProvider, RouteError, RouteHandle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttemptContext {
    pub peer_id: [u8; 32],
    pub target_id: [u8; 32],
    pub authority_generation: u64,
}

impl AttemptContext {
    fn is_valid(&self) -> bool {
        self.peer_id.iter().any(|&byte| byte != 0)
            && self.target_id.iter().any(|&byte| byte != 0)
            && self.peer_id != self.target_id
    }
}

#[derive(Clone, Debug)]
pub struct AttemptToken {
    owner: Arc<()>,
    original_id: u128,
    run_id: u128,
    context: AttemptContext,
    route_generation: u64,
    attempt_id: AttemptId,
    route: RouteHandle,
}

impl AttemptToken {
    pub fn original_id(&self) -> u128 {
        self.original_id
    }

    pub fn run_id(&self) -> u128 {
        self.run_id
    }

    pub fn context(&self) -> AttemptContext {
        self.context
    }

    pub fn route_generation(&self) -> u64 {
        self.route_generation
    }
}

#[derive(Debug)]
pub struct BoundRecord {
    pub context: AttemptContext,
    pub raw: RawAttempt,
}

#[derive(Debug)]
pub enum Error {
    InvalidContext,
    ForeignAttempt,
    UnknownAttempt,
    FinishedAttempt,
    AlreadyDispatched,
    Capture(CaptureError),
    Route(RouteError),
    Discovery(DiscoveryError),
}

#[derive(Debug)]
struct AttemptBinding {
    token: AttemptToken,
    dispatch_used: bool,
    terminal: bool,
}

pub struct ConnectionCapture<P: DnsSdMdnsProvider> {
    service: DiscoveryService<P>,
    capture: Capture,
    cohort: CohortKey,
    owner: Arc<()>,
    capacity: usize,
    bindings: Vec<AttemptBinding>,
}

impl<P: DnsSdMdnsProvider> ConnectionCapture<P> {
    pub fn new(
        primary: P,
        fallback: ConfiguredPeerFallback,
        cohort: CohortKey,
        capacity: usize,
    ) -> Result<Self, Error> {
        let capture = Capture::new(cohort.clone(), capacity).map_err(Error::Capture)?;
        Ok(Self {
            service: DiscoveryService::for_mode(primary, fallback, cohort.mode),
            capture,
            cohort,
            owner: Arc::new(()),
            capacity,
            bindings: Vec::with_capacity(capacity),
        })
    }

    pub fn cohort(&self) -> &CohortKey {
        &self.cohort
    }

    pub fn refresh_live(&mut self) -> Result<DiscoveryReport, Error> {
        self.service.refresh_live().map_err(Error::Discovery)
    }

    pub fn refresh_with_clock(
        &mut self,
        clock: impl FnMut() -> Instant,
    ) -> Result<DiscoveryReport, Error> {
        self.service
            .refresh_with_clock(clock)
            .map_err(Error::Discovery)
    }

    pub fn best_route(&mut self, at: Instant) -> Result<RouteHandle, Error> {
        self.service.best_route(at).map_err(Error::Route)
    }

    /// Export current native discovery hints, in existing discovery rank
    /// order. No permission is exposed. Advance the cache clock first.
    pub(crate) fn native_hints(
        &mut self,
        now: Instant,
    ) -> Result<Vec<(RouteHandle, Instant)>, Error> {
        match self.service.best_route(now) {
            Ok(_) | Err(RouteError::NoFreshRoute) => {}
            Err(error) => return Err(Error::Route(error)),
        }
        Ok(self
            .service
            .routes()
            .iter()
            .filter(|route| now < route.candidate().expires_at())
            .map(|route| (route.handle(), route.candidate().observed_at()))
            .collect())
    }

    /// Check the originating cache incarnation and freshness without exposing
    /// a ConnectPermit or consuming an attempt.
    pub(crate) fn validate_native_hint(
        &mut self,
        hint: &RouteHandle,
        now: Instant,
    ) -> Result<(), Error> {
        self.service
            .prepare_connect(hint, now)
            .map(|_| ())
            .map_err(Error::Route)
    }

    pub fn begin(
        &mut self,
        original_id: u128,
        context: AttemptContext,
        route: RouteHandle,
        at: Instant,
    ) -> Result<AttemptToken, Error> {
        if !context.is_valid() {
            return Err(Error::InvalidContext);
        }

        // Route validity must come from the owning service's private cache
        // incarnation, never from public generation/endpoint metadata.
        let _permit = self
            .service
            .prepare_connect(&route, at)
            .map_err(Error::Route)?;
        let route_generation = route.generation();
        let attempt_id = self
            .capture
            .begin(original_id, route_generation, at)
            .map_err(Error::Capture)?;

        let token = AttemptToken {
            owner: Arc::clone(&self.owner),
            original_id,
            run_id: self.cohort.run_id,
            context,
            route_generation,
            attempt_id,
            route,
        };
        debug_assert!(self.bindings.len() < self.capacity);
        self.bindings.push(AttemptBinding {
            token: token.clone(),
            dispatch_used: false,
            terminal: false,
        });
        Ok(token)
    }

    pub fn stage_start(
        &mut self,
        token: &AttemptToken,
        stage: AttemptStage,
        at: Instant,
    ) -> Result<(), Error> {
        let index = self.active_token_index(token)?;
        let attempt_id = self.bindings[index].token.attempt_id;
        self.capture
            .stage_start(attempt_id, stage, at)
            .map_err(Error::Capture)
    }

    pub fn stage_end(
        &mut self,
        token: &AttemptToken,
        stage: AttemptStage,
        at: Instant,
    ) -> Result<(), Error> {
        let index = self.active_token_index(token)?;
        let attempt_id = self.bindings[index].token.attempt_id;
        self.capture
            .stage_end(attempt_id, stage, at)
            .map_err(Error::Capture)
    }

    pub fn with_route<T>(
        &mut self,
        token: &AttemptToken,
        at: Instant,
        dispatch: impl FnOnce(&ConnectPermit, &AttemptContext) -> T,
    ) -> Result<T, Error> {
        let index = self.active_token_index(token)?;
        if self.bindings[index].dispatch_used {
            return Err(Error::AlreadyDispatched);
        }

        let route = self.bindings[index].token.route.clone();
        let context = self.bindings[index].token.context;
        let permit = self
            .service
            .prepare_connect(&route, at)
            .map_err(Error::Route)?;

        // Consume dispatch before entering untrusted callback code so errors and
        // panics cannot make a second dispatch possible.
        self.bindings[index].dispatch_used = true;
        Ok(dispatch(&permit, &context))
    }

    /// Rechecks this owner's opaque route without issuing another dispatch.
    /// Owner and terminal checks precede the service's clock or cache access.
    /// A dispatched, nonterminal attempt may be checked again before its probe
    /// and final observation; its single-use dispatch flag is never reset.
    pub fn revalidate_route(&mut self, token: &AttemptToken, at: Instant) -> Result<(), Error> {
        let index = self.active_token_index(token)?;
        let route = self.bindings[index].token.route.clone();
        self.service
            .prepare_connect(&route, at)
            .map(|_| ())
            .map_err(Error::Route)
    }

    pub fn finish(
        &mut self,
        token: &AttemptToken,
        at: Instant,
        observation: EndpointObservation,
    ) -> Result<(), Error> {
        let index = self.active_token_index(token)?;
        let attempt_id = self.bindings[index].token.attempt_id;
        self.capture
            .finish(attempt_id, at, observation)
            .map_err(Error::Capture)?;
        self.bindings[index].terminal = true;
        Ok(())
    }

    pub fn raw_records(&self) -> Vec<BoundRecord> {
        let capacity = self.bindings.len().min(self.capacity);
        let mut records = Vec::with_capacity(capacity);
        for raw in self.capture.raw_records() {
            if let Some(binding) = self.bindings.iter().find(|binding| {
                binding.token.original_id == raw.original_id
                    && binding.token.route_generation == raw.route_generation
                    && binding.token.attempt_id.get() == raw.attempt_id
            }) {
                records.push(BoundRecord {
                    context: binding.token.context,
                    raw,
                });
            }
        }
        records
    }

    pub fn report(&self) -> Result<CaptureReport, Error> {
        self.capture.report().map_err(Error::Capture)
    }

    fn active_token_index(&self, token: &AttemptToken) -> Result<usize, Error> {
        let index = self.token_index(token)?;
        if self.bindings[index].terminal {
            return Err(Error::FinishedAttempt);
        }
        Ok(index)
    }

    fn token_index(&self, token: &AttemptToken) -> Result<usize, Error> {
        // This owner check must remain the first token-dependent operation.
        if !Arc::ptr_eq(&self.owner, &token.owner) {
            return Err(Error::ForeignAttempt);
        }

        let index = self
            .bindings
            .iter()
            .position(|binding| binding.token.attempt_id == token.attempt_id)
            .ok_or(Error::UnknownAttempt)?;
        let registered = &self.bindings[index].token;
        if registered.original_id != token.original_id
            || registered.run_id != token.run_id
            || registered.context != token.context
            || registered.route_generation != token.route_generation
            || registered.route != token.route
            || !Arc::ptr_eq(&registered.owner, &token.owner)
        {
            return Err(Error::ForeignAttempt);
        }
        Ok(index)
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::time::Duration;

    use fast_connect_gate::Scenario;
    use rdc_fc1_discovery::capture::{
        Architecture, CacheState, ObservedOutcome, RunMode, SecurityFlags,
    };
    use rdc_fc1_discovery::{
        AuthorizationState, ConfiguredPeer, ProviderError, ProviderOutput, ProviderRequest,
    };

    use super::*;

    #[derive(Clone, Copy, Debug)]
    struct UnavailableProvider;

    impl DnsSdMdnsProvider for UnavailableProvider {
        fn poll(
            &mut self,
            _request: &ProviderRequest,
            _output: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            Err(ProviderError::Unavailable)
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    struct RawState {
        context: AttemptContext,
        original_id: u128,
        observation: Option<EndpointObservation>,
        elapsed_us: Option<u64>,
        attempt_id: u64,
        route_generation: u64,
        start_offset_us: u64,
        stage_intervals_us: Vec<(AttemptStage, Option<u64>)>,
    }

    fn raw_state(records: &[BoundRecord]) -> Vec<RawState> {
        records
            .iter()
            .map(|record| RawState {
                context: record.context,
                original_id: record.raw.original_id,
                observation: record.raw.observation.clone(),
                elapsed_us: record.raw.elapsed_us,
                attempt_id: record.raw.attempt_id,
                route_generation: record.raw.route_generation,
                start_offset_us: record.raw.start_offset_us,
                stage_intervals_us: record.raw.stage_intervals_us.clone(),
            })
            .collect()
    }

    fn cohort(run_id: u128) -> CohortKey {
        CohortKey {
            run_id,
            scenario: Scenario::PairedConnect,
            cache: CacheState::Cold,
            host: "capture-host".to_owned(),
            architecture: Architecture::Arm64,
            environment_sha256: "ab".repeat(32),
            mode: RunMode::Synthetic,
        }
    }

    fn context() -> AttemptContext {
        AttemptContext {
            peer_id: [1; 32],
            target_id: [2; 32],
            authority_generation: 0,
        }
    }

    fn observation(original_id: u128, route_generation: u64) -> EndpointObservation {
        EndpointObservation {
            original_id,
            route_generation,
            outcome: ObservedOutcome::TransportOnly,
            evidence_sha256: String::new(),
            flags: SecurityFlags::default(),
        }
    }

    fn refreshed(
        run_id: u128,
        at: Instant,
    ) -> (ConnectionCapture<UnavailableProvider>, RouteHandle) {
        let fallback =
            ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("10.0.0.2", 4444, None, 10)])
                .unwrap();
        let mut capture =
            ConnectionCapture::new(UnavailableProvider, fallback, cohort(run_id), 8).unwrap();
        capture.refresh_with_clock(|| at).unwrap();
        let route = capture.best_route(at).unwrap();
        (capture, route)
    }

    #[test]
    fn context_validation_and_correlation_getters_are_exact() {
        let at = Instant::now();
        let (mut capture, route) = refreshed(7, at);
        let generation = route.generation();
        let invalid = [
            AttemptContext {
                peer_id: [0; 32],
                ..context()
            },
            AttemptContext {
                target_id: [0; 32],
                ..context()
            },
            AttemptContext {
                peer_id: [3; 32],
                target_id: [3; 32],
                authority_generation: 9,
            },
        ];

        for invalid_context in invalid {
            assert!(matches!(
                capture.begin(1, invalid_context, route.clone(), at),
                Err(Error::InvalidContext)
            ));
        }
        assert!(capture.raw_records().is_empty());

        let token = capture.begin(1, context(), route, at).unwrap();
        assert_eq!(token.original_id(), 1);
        assert_eq!(token.run_id(), 7);
        assert_eq!(token.context(), context());
        assert_eq!(token.route_generation(), generation);
    }

    #[test]
    fn same_cohort_foreign_tokens_leave_capture_and_route_clock_unchanged() {
        let at = Instant::now();
        let (mut source, source_route) = refreshed(11, at);
        let (mut target, target_route) = refreshed(11, at);
        let source_token = source.begin(99, context(), source_route, at).unwrap();
        let target_token = target.begin(99, context(), target_route, at).unwrap();
        assert_eq!(
            source_token.route_generation(),
            target_token.route_generation()
        );

        let source_before = raw_state(&source.raw_records());
        let target_before = raw_state(&target.raw_records());
        let future = at + Duration::from_secs(30);
        let mut callbacks = 0;

        assert!(matches!(
            target.stage_start(&source_token, AttemptStage::Discovery, future),
            Err(Error::ForeignAttempt)
        ));
        assert!(matches!(
            target.stage_end(&source_token, AttemptStage::Discovery, future),
            Err(Error::ForeignAttempt)
        ));
        assert!(matches!(
            target.finish(
                &source_token,
                future,
                observation(99, target_token.route_generation())
            ),
            Err(Error::ForeignAttempt)
        ));
        assert!(matches!(
            target.with_route(&source_token, future, |_, _| {
                callbacks += 1;
            }),
            Err(Error::ForeignAttempt)
        ));

        assert_eq!(callbacks, 0);
        assert_eq!(raw_state(&source.raw_records()), source_before);
        assert_eq!(raw_state(&target.raw_records()), target_before);

        assert_eq!(
            target.with_route(&target_token, at, |_, _| 7_u8).unwrap(),
            7
        );
        target
            .finish(
                &target_token,
                at + Duration::from_millis(1),
                observation(99, target_token.route_generation()),
            )
            .unwrap();
    }

    #[test]
    fn different_cohort_foreign_tokens_are_rejected_before_capture_lookup() {
        let at = Instant::now();
        let (mut source, source_route) = refreshed(21, at);
        let (mut target, target_route) = refreshed(22, at);
        let foreign = source.begin(7, context(), source_route, at).unwrap();
        let mut callbacks = 0;

        assert!(matches!(
            target.stage_start(&foreign, AttemptStage::Discovery, at),
            Err(Error::ForeignAttempt)
        ));
        assert!(matches!(
            target.finish(&foreign, at, observation(7, foreign.route_generation())),
            Err(Error::ForeignAttempt)
        ));
        assert!(matches!(
            target.with_route(&foreign, at, |_, _| {
                callbacks += 1;
            }),
            Err(Error::ForeignAttempt)
        ));
        assert_eq!(callbacks, 0);
        assert!(target.raw_records().is_empty());

        let own = target.begin(8, context(), target_route, at).unwrap();
        target.with_route(&own, at, |_, _| {}).unwrap();
    }

    #[test]
    fn dispatch_is_one_shot_across_clones_errors_and_panics() {
        let at = Instant::now();
        let (mut capture, route) = refreshed(31, at);
        let token = capture.begin(1, context(), route, at).unwrap();
        let clone = token.clone();
        let mut callbacks = 0;

        let first = capture
            .with_route(&token, at, |_, _| {
                callbacks += 1;
                Err::<(), &'static str>("callback error")
            })
            .unwrap();
        assert_eq!(first, Err("callback error"));

        let second = capture
            .with_route(&clone, at + Duration::from_millis(1), |_, _| {
                callbacks += 1;
                Ok::<(), &'static str>(())
            })
            .unwrap_err();
        assert!(matches!(second, Error::AlreadyDispatched));
        assert_eq!(callbacks, 1);

        let (mut capture, route) = refreshed(32, at);
        let token = capture.begin(2, context(), route, at).unwrap();
        let caught = catch_unwind(AssertUnwindSafe(|| {
            let result: Result<(), Error> =
                capture.with_route(&token, at, |_, _| panic!("intentional callback panic"));
            assert!(result.is_ok());
        }));
        assert!(caught.is_err());

        let mut callback_after_panic = false;
        let retry = capture.with_route(&token, at + Duration::from_millis(1), |_, _| {
            callback_after_panic = true;
        });
        assert!(matches!(retry, Err(Error::AlreadyDispatched)));
        assert!(!callback_after_panic);
    }

    #[test]
    fn expired_route_is_rejected_before_callback() {
        let at = Instant::now();
        let (mut capture, route) = refreshed(41, at);
        let token = capture.begin(3, context(), route, at).unwrap();
        let mut callbacks = 0;

        let result = capture.with_route(&token, at + Duration::from_secs(11), |_, _| {
            callbacks += 1;
        });
        assert!(matches!(result, Err(Error::Route(_))));
        assert_eq!(callbacks, 0);
        assert!(capture.raw_records()[0].raw.observation.is_none());
    }

    #[test]
    fn finish_mismatch_preserves_attempt_until_corrected_observation_succeeds() {
        let at = Instant::now();
        let (mut capture, route) = refreshed(51, at);
        let generation = route.generation();
        let token = capture.begin(123, context(), route, at).unwrap();
        let finish_at = at + Duration::from_millis(2);

        assert!(matches!(
            capture.finish(&token, finish_at, observation(124, generation)),
            Err(Error::Capture(CaptureError::ObservationMismatch))
        ));
        let pending = capture.raw_records();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].raw.observation.is_none());

        let corrected = observation(123, generation);
        capture
            .finish(&token, finish_at, corrected.clone())
            .unwrap();
        let records = capture.raw_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].context, context());
        assert_eq!(records[0].raw.observation, Some(corrected.clone()));

        assert!(matches!(
            capture.finish(&token, finish_at + Duration::from_millis(1), corrected),
            Err(Error::FinishedAttempt)
        ));
    }

    #[test]
    fn successful_callback_does_not_complete_or_verify_pending_attempt() {
        let at = Instant::now();
        let (mut capture, route) = refreshed(61, at);
        let token = capture.begin(55, context(), route, at).unwrap();

        let callback_value = capture
            .with_route(&token, at, |permit, callback_context| {
                assert_eq!(*callback_context, context());
                assert!(matches!(
                    permit.authorization(),
                    AuthorizationState::NotEstablished
                ));
                true
            })
            .unwrap();
        assert!(callback_value);

        let records = capture.raw_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].context, context());
        assert!(records[0].raw.observation.is_none());
        assert!(capture.report().is_err());
    }
}

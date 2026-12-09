use crate::{
    benchmark_evidence::{sha256_hex, PlanEvidence},
    device_profile::ConnectionMode,
    durable::DurableCore,
    measured_route::{SelectedRequest, SelectionRequest},
    outbound_attempt::*,
    pairing::{Generation, LeafPin},
    request_timing::*,
    route_capture::{self, *},
    session_exchange::SessionOffer,
    session_stream::DeadlineIo,
    Outcome,
};
use rdc_fc1_discovery::capture::{CaptureError, CohortKey, ObservedOutcome, SecurityFlags};
use rdc_fc1_discovery::{ConnectPermit, DnsSdMdnsProvider, RouteError};
use std::time::Instant;

const PRE_ROUTE_DOMAIN: &[u8] = b"rdc_fc1.request_controller.pre_route";
const PRE_ROUTE_VERSION: u16 = 1;
const PRE_ROUTE_VERIFICATION: bool = false;

#[derive(Clone, Debug)]
pub struct OutboundSettings {
    pub local_pin: LeafPin,
    pub remote_pin: LeafPin,
    pub local_offer: SessionOffer,
}

#[derive(Debug)]
pub enum ControllerError {
    InvalidSelection,
    CohortMismatch,
    CaptureNotEmpty,
    InvalidSettings,
    AlreadyRun,
    ClockRegression,
    Deadline,
    Timing(Box<TimingError>),
    Outbound(Box<AttemptFailure>),
    BoundMismatch,
}

pub struct RequestController<P: DnsSdMdnsProvider> {
    token: RequestToken,
    request: SelectionRequest,
    cohort: CohortKey,
    plan: PlanEvidence,
    selected_at: Instant,
    route_generation: u64,
    attempt: OutboundAttempt<P>,
    used: bool,
    terminal_recorded: bool,
    pre_route_evidence: Option<PreRouteEvidence>,
}

#[derive(Debug)]
pub struct RequestFailure {
    cause: ControllerError,
    finalization_error: Option<Box<ControllerError>>,
    terminal_recorded: bool,
    attempt_evidence: Option<Box<AttemptEvidence>>,
    pre_route_evidence: Option<Box<PreRouteEvidence>>,
}

#[derive(Clone, Debug)]
pub struct PreRouteEvidence {
    original_id: u128,
    context: AttemptContext,
    outcome: ObservedOutcome,
    canonical_bytes: Box<[u8]>,
    sha256: Box<str>,
}

impl<P: DnsSdMdnsProvider> RequestController<P> {
    pub fn new(
        ledger: &RequestLedger,
        selected: SelectedRequest<P>,
        settings: OutboundSettings,
    ) -> Result<Self, ControllerError> {
        ledger
            .validate_pending_request(
                &selected.token,
                selected.request.original_id,
                selected.request.context,
                selected.request.started_at,
            )
            .map_err(|error| ControllerError::Timing(Box::new(error)))?;

        if ledger.selection_cohort() != selected.capture.cohort() {
            return Err(ControllerError::CohortMismatch);
        }
        if !selected.capture.raw_records().is_empty() {
            return Err(ControllerError::CaptureNotEmpty);
        }

        let SelectedRequest {
            capture,
            route,
            token,
            request,
            selected_at,
            discovery: _,
        } = selected;
        let route_generation = route.generation();
        let route_expires_at = route.expires_at();
        let a = request.context.peer_id;
        let b = request.context.target_id;
        let zero = [0u8; 32];

        if request.started_at > selected_at
            || selected_at >= request.deadline
            || selected_at >= route_expires_at
            || request.original_id == 0
            || request.context.authority_generation == 0
            || a == zero
            || b == zero
            || a == b
        {
            return Err(ControllerError::InvalidSelection);
        }

        let OutboundSettings {
            local_pin,
            remote_pin,
            local_offer,
        } = settings;
        if local_pin.0 == zero || remote_pin.0 == zero || local_offer.nonce == zero {
            return Err(ControllerError::InvalidSettings);
        }
        let profile = &local_offer.profile;
        if profile.validate(a).is_err() {
            return Err(ControllerError::InvalidSettings);
        }
        if profile.mode != ConnectionMode::NativePeer {
            return Err(ControllerError::InvalidSettings);
        }
        if !matches!(
            profile.qualified_version(a, "rdc.fixture.read"),
            Ok(Some(1))
        ) {
            return Err(ControllerError::InvalidSettings);
        }

        let cohort = capture.cohort().clone();
        let plan = ledger.plan_evidence();
        let spec = AttemptSpec {
            original_id: request.original_id,
            route,
            local_peer: a,
            remote_peer: b,
            local_generation: Generation(request.context.authority_generation),
            local_pin,
            remote_pin,
            local_offer,
            deadline: request.deadline,
        };
        let attempt = OutboundAttempt::new(capture, spec);

        Ok(Self {
            token,
            request,
            cohort,
            plan,
            selected_at,
            route_generation,
            attempt,
            used: false,
            terminal_recorded: false,
            pre_route_evidence: None,
        })
    }

    pub fn run<S, F>(
        &mut self,
        ledger: &mut RequestLedger,
        store: &DurableCore,
        connector: F,
    ) -> Result<ReadyConnection<S>, RequestFailure>
    where
        S: DeadlineIo,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
    {
        self.run_with_clock(ledger, store, connector, Instant::now)
    }

    pub fn run_with_clock<S, F, C>(
        &mut self,
        ledger: &mut RequestLedger,
        store: &DurableCore,
        connector: F,
        mut clock: C,
    ) -> Result<ReadyConnection<S>, RequestFailure>
    where
        S: DeadlineIo,
        F: FnOnce(
            &ConnectPermit,
            &AttemptToken,
            &AttemptSpec,
            Instant,
        ) -> Result<AuthenticatedStream<S>, ConnectorError>,
        C: FnMut() -> Instant,
    {
        if self.used {
            return Err(self.controller_failure(ControllerError::AlreadyRun));
        }

        if let Err(error) = ledger.claim_outbound(
            &self.token,
            self.request.original_id,
            self.request.context,
            self.request.started_at,
        ) {
            return Err(self.controller_failure(ControllerError::Timing(Box::new(error))));
        }
        self.used = true;

        let mut tracker = ClockTracker::new(self.selected_at);
        let initial = clock();
        if !tracker.observe(initial) {
            return Err(self.controller_failure(ControllerError::ClockRegression));
        }
        if initial >= self.request.deadline {
            let (pre_route, finalization) = self.finalize_pre_route(
                ledger,
                &mut clock,
                &mut tracker,
                "deadline",
                ObservedOutcome::TimedOut,
                None,
            );
            let mut failure = self.controller_failure(ControllerError::Deadline);
            failure.pre_route_evidence = pre_route.map(Box::new);
            failure.finalization_error = finalization.map(Box::new);
            return Err(failure);
        }

        let mut first_sample = Some(initial);
        let inner_clock = || {
            if let Some(sample) = first_sample.take() {
                sample
            } else {
                let sample = clock();
                let _ = tracker.observe(sample);
                sample
            }
        };
        let result = self.attempt.run_with_clock(store, connector, inner_clock);

        match result {
            Ok(mut ready) => {
                let returned = ready.evidence().clone();

                if tracker.regressed() {
                    ready.close();
                    let mut failure = self.controller_failure(ControllerError::ClockRegression);
                    failure.attempt_evidence = Some(Box::new(returned));
                    return Err(failure);
                }

                let bound = match self.validate_bound_evidence(&returned, true) {
                    Some(bound) => bound,
                    None => {
                        ready.close();
                        let mut failure = self.controller_failure(ControllerError::BoundMismatch);
                        failure.attempt_evidence = Some(Box::new(returned));
                        return Err(failure);
                    }
                };

                let completion = clock();
                if !tracker.observe(completion) {
                    ready.close();
                    let mut failure = self.controller_failure(ControllerError::ClockRegression);
                    failure.attempt_evidence = Some(Box::new(returned));
                    return Err(failure);
                }
                if completion >= self.request.deadline {
                    ready.close();
                    let mut failure = self.controller_failure(ControllerError::Deadline);
                    failure.attempt_evidence = Some(Box::new(returned));
                    return Err(failure);
                }

                match ledger.finish_bound(&self.token, completion, &self.cohort, &bound) {
                    Ok(()) => {
                        self.terminal_recorded = true;
                        Ok(ready)
                    }
                    Err(error) => {
                        ready.close();
                        let mut failure =
                            self.controller_failure(ControllerError::Timing(Box::new(error)));
                        failure.attempt_evidence = Some(Box::new(returned));
                        Err(failure)
                    }
                }
            }
            Err(inner_failure) => {
                let evidence = inner_failure.evidence().clone();
                let inner_finalization_fault = inner_failure.finalization_error().is_some();
                let mut pre_route = None;
                let mut finalization_error = None;
                let records = self.attempt.capture().raw_records();
                if tracker.regressed() {
                    finalization_error = Some(ControllerError::ClockRegression);
                } else if !inner_finalization_fault {
                    if records.is_empty() {
                        if let Some(outcome) = pre_route_outcome(inner_failure.cause()) {
                            let (pre, finalization) = self.finalize_pre_route(
                                ledger,
                                &mut clock,
                                &mut tracker,
                                attempt_error_tag(inner_failure.cause()),
                                outcome,
                                Some(&evidence),
                            );
                            pre_route = pre;
                            finalization_error = finalization;
                        }
                    } else if records.iter().any(|row| row.raw.observation.is_some()) {
                        if let Some(bound) = self.validate_bound_evidence(&evidence, false) {
                            let completion = clock();
                            if !tracker.observe(completion) {
                                finalization_error = Some(ControllerError::ClockRegression);
                            } else {
                                match ledger.finish_bound(
                                    &self.token,
                                    completion,
                                    &self.cohort,
                                    &bound,
                                ) {
                                    Ok(()) => self.terminal_recorded = true,
                                    Err(error) => {
                                        finalization_error =
                                            Some(ControllerError::Timing(Box::new(error)))
                                    }
                                }
                            }
                        } else {
                            finalization_error = Some(ControllerError::BoundMismatch);
                        }
                    }
                }

                let mut failure =
                    RequestFailure::new(ControllerError::Outbound(Box::new(inner_failure)));
                failure.terminal_recorded = self.terminal_recorded;
                failure.attempt_evidence = Some(Box::new(evidence));
                failure.pre_route_evidence = pre_route.map(Box::new);
                failure.finalization_error = finalization_error.map(Box::new);
                Err(failure)
            }
        }
    }

    pub fn plan_evidence(&self) -> &PlanEvidence {
        &self.plan
    }

    pub fn capture(&self) -> &ConnectionCapture<P> {
        self.attempt.capture()
    }

    pub fn attempt_evidence(&self) -> Option<&AttemptEvidence> {
        self.attempt.terminal_evidence()
    }

    pub fn pre_route_evidence(&self) -> Option<&PreRouteEvidence> {
        self.pre_route_evidence.as_ref()
    }

    fn controller_failure(&self, cause: ControllerError) -> RequestFailure {
        let mut failure = RequestFailure::new(cause);
        failure.terminal_recorded = self.terminal_recorded;
        failure.attempt_evidence = self.attempt.terminal_evidence().cloned().map(Box::new);
        failure.pre_route_evidence = self.pre_route_evidence.clone().map(Box::new);
        failure
    }

    fn validate_bound_evidence(
        &self,
        returned: &AttemptEvidence,
        expect_ready: bool,
    ) -> Option<BoundRecord> {
        let capture = self.attempt.capture();
        if capture.cohort() != &self.cohort {
            return None;
        }

        let mut records = capture.raw_records();
        if records.len() != 1 {
            return None;
        }
        let bound = records.pop()?;
        let raw = &bound.raw;
        let endpoint = raw.observation.as_ref()?;

        if bound.context != self.request.context
            || raw.original_id != self.request.original_id
            || raw.route_generation != self.route_generation
            || raw.attempt_id == 0
            || endpoint.original_id != raw.original_id
            || endpoint.route_generation != raw.route_generation
        {
            return None;
        }

        let retained = self.attempt.terminal_evidence()?;
        if retained != returned {
            return None;
        }

        if returned.run_id() != self.cohort.run_id
            || returned.original_id() != self.request.original_id
            || returned.context() != self.request.context
            || returned.route_generation() != self.route_generation
            || returned.observation() != Some(endpoint.outcome)
            || raw.elapsed_us != returned.elapsed_us()
        {
            return None;
        }

        let returned_hash = returned.sha256_hex();
        if endpoint.evidence_sha256.as_str() != returned_hash.as_str() {
            return None;
        }
        if sha256_hex(&returned.canonical_bytes()) != returned_hash {
            return None;
        }
        let retained_hash = retained.sha256_hex();
        if sha256_hex(&retained.canonical_bytes()) != retained_hash {
            return None;
        }

        raw.elapsed_us?;
        if expect_ready {
            if endpoint.outcome != ObservedOutcome::ReadyReported
                || !matches!(returned.decoded_outcome(), Some(Outcome::Value(_)))
                || returned.probe_id() != Some(self.request.original_id.to_be_bytes())
            {
                return None;
            }
            match returned.session_id() {
                Some(session_id) if session_id != [0u8; 32] => {}
                _ => return None,
            }
        } else if endpoint.outcome == ObservedOutcome::ReadyReported {
            return None;
        }

        Some(bound)
    }

    fn finalize_pre_route<C>(
        &mut self,
        ledger: &mut RequestLedger,
        clock: &mut C,
        tracker: &mut ClockTracker,
        cause_tag: &'static str,
        outcome: ObservedOutcome,
        inner: Option<&AttemptEvidence>,
    ) -> (Option<PreRouteEvidence>, Option<ControllerError>)
    where
        C: FnMut() -> Instant,
    {
        if tracker.regressed() {
            return (None, Some(ControllerError::ClockRegression));
        }
        if !self.attempt.capture().raw_records().is_empty() {
            return (None, None);
        }

        let inner_hash = match inner {
            Some(evidence) => match inner_evidence_hash(evidence) {
                Ok(hash) => hash,
                Err(error) => return (None, Some(error)),
            },
            None => None,
        };

        let completion = clock();
        if !tracker.observe(completion) {
            return (None, Some(ControllerError::ClockRegression));
        }
        let elapsed_us = match elapsed_us_ceil(self.request.started_at, completion) {
            Some(elapsed_us) => elapsed_us,
            None => return (None, Some(ControllerError::ClockRegression)),
        };
        if let Some(evidence) = inner {
            if let Some(inner_elapsed) = evidence.elapsed_us() {
                if elapsed_us < inner_elapsed {
                    return (None, Some(ControllerError::ClockRegression));
                }
            }
        }

        let pre_route = PreRouteEvidence::new(
            &self.plan,
            self.request.original_id,
            self.request.context,
            cause_tag,
            outcome,
            elapsed_us,
            inner_hash,
        );
        self.pre_route_evidence = Some(pre_route.clone());

        let observation = PreRouteObservation {
            outcome,
            evidence_sha256: pre_route.sha256_hex(),
            flags: SecurityFlags::default(),
        };
        match ledger.finish_pre_route(&self.token, completion, observation) {
            Ok(()) => {
                self.terminal_recorded = true;
                (Some(pre_route), None)
            }
            Err(error) => (
                Some(pre_route),
                Some(ControllerError::Timing(Box::new(error))),
            ),
        }
    }
}

impl RequestFailure {
    fn new(cause: ControllerError) -> Self {
        Self {
            cause,
            finalization_error: None,
            terminal_recorded: false,
            attempt_evidence: None,
            pre_route_evidence: None,
        }
    }

    pub fn cause(&self) -> &ControllerError {
        &self.cause
    }

    pub fn finalization_error(&self) -> Option<&ControllerError> {
        self.finalization_error.as_deref()
    }

    pub fn terminal_recorded(&self) -> bool {
        self.terminal_recorded
    }

    pub fn attempt_evidence(&self) -> Option<&AttemptEvidence> {
        self.attempt_evidence.as_deref()
    }

    pub fn pre_route_evidence(&self) -> Option<&PreRouteEvidence> {
        self.pre_route_evidence.as_deref()
    }
}

impl PreRouteEvidence {
    fn new(
        plan: &PlanEvidence,
        original_id: u128,
        context: AttemptContext,
        cause_tag: &'static str,
        outcome: ObservedOutcome,
        elapsed_us: u64,
        inner_sha256: Option<String>,
    ) -> Self {
        let outcome_tag = observed_outcome_tag(outcome);
        let mut canonical = Vec::new();

        push_length_prefixed(&mut canonical, PRE_ROUTE_DOMAIN);
        canonical.extend_from_slice(&PRE_ROUTE_VERSION.to_be_bytes());
        canonical.push(if PRE_ROUTE_VERIFICATION { 1 } else { 0 });
        push_length_prefixed(&mut canonical, plan.sha256.as_bytes());
        canonical.extend_from_slice(&original_id.to_be_bytes());
        canonical.extend_from_slice(&context.peer_id);
        canonical.extend_from_slice(&context.target_id);
        canonical.extend_from_slice(&context.authority_generation.to_be_bytes());
        push_length_prefixed(&mut canonical, cause_tag.as_bytes());
        push_length_prefixed(&mut canonical, outcome_tag.as_bytes());
        canonical.extend_from_slice(&elapsed_us.to_be_bytes());
        match inner_sha256.as_ref() {
            Some(hash) => {
                canonical.push(1);
                push_length_prefixed(&mut canonical, hash.as_bytes());
            }
            None => canonical.push(0),
        }

        let sha256 = sha256_hex(&canonical);
        Self {
            original_id,
            context,
            outcome,
            canonical_bytes: canonical.into_boxed_slice(),
            sha256: sha256.into_boxed_str(),
        }
    }

    pub fn original_id(&self) -> u128 {
        self.original_id
    }

    pub fn context(&self) -> AttemptContext {
        self.context
    }

    pub fn outcome(&self) -> ObservedOutcome {
        self.outcome
    }

    pub fn canonical_bytes(&self) -> Vec<u8> {
        self.canonical_bytes.to_vec()
    }

    pub fn sha256_hex(&self) -> String {
        self.sha256.to_string()
    }
}

struct ClockTracker {
    floor: Instant,
    latest: Option<Instant>,
    regressed: bool,
}

impl ClockTracker {
    fn new(floor: Instant) -> Self {
        Self {
            floor,
            latest: None,
            regressed: false,
        }
    }

    fn observe(&mut self, sample: Instant) -> bool {
        if self.regressed || sample < self.floor || self.latest.is_some_and(|prior| sample < prior)
        {
            self.regressed = true;
            return false;
        }
        self.latest = Some(sample);
        true
    }

    fn regressed(&self) -> bool {
        self.regressed
    }
}

fn elapsed_us_ceil(start: Instant, end: Instant) -> Option<u64> {
    let duration = end.checked_duration_since(start)?;
    let whole = duration.as_secs().checked_mul(1_000_000)?;
    let fractional = u64::from(duration.subsec_nanos()).div_ceil(1_000);
    whole.checked_add(fractional)
}

fn push_length_prefixed(output: &mut Vec<u8>, bytes: &[u8]) {
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(bytes);
}

fn inner_evidence_hash(evidence: &AttemptEvidence) -> Result<Option<String>, ControllerError> {
    let canonical = evidence.canonical_bytes();
    let hash = evidence.sha256_hex();
    if canonical.is_empty() {
        if hash.is_empty() {
            Ok(None)
        } else {
            Ok(Some(hash))
        }
    } else if sha256_hex(&canonical).as_str() == hash.as_str() {
        Ok(Some(hash))
    } else {
        Err(ControllerError::BoundMismatch)
    }
}

fn pre_route_outcome(error: &AttemptError) -> Option<ObservedOutcome> {
    match error {
        AttemptError::Admission(_) | AttemptError::InvalidInput => Some(ObservedOutcome::Failed),
        AttemptError::Store(_) => Some(ObservedOutcome::Uncertain),
        AttemptError::Deadline => Some(ObservedOutcome::TimedOut),
        AttemptError::Capture(error) => match error.as_ref() {
            route_capture::Error::Route(RouteError::ExpiredRoute) => {
                Some(ObservedOutcome::TimedOut)
            }
            route_capture::Error::Route(RouteError::NoFreshRoute)
            | route_capture::Error::Route(RouteError::StaleRouteGeneration)
            | route_capture::Error::Route(RouteError::UnknownRoute)
            | route_capture::Error::Route(RouteError::RouteHandleMismatch) => {
                Some(ObservedOutcome::Failed)
            }
            _ => None,
        },
        _ => None,
    }
}

fn observed_outcome_tag(outcome: ObservedOutcome) -> &'static str {
    match outcome {
        ObservedOutcome::CandidateVisible => "candidate_visible",
        ObservedOutcome::ReadyReported => "ready_reported",
        ObservedOutcome::ActionableFailure => "actionable_failure",
        ObservedOutcome::TransportOnly => "transport_only",
        ObservedOutcome::Failed => "failed",
        ObservedOutcome::TimedOut => "timed_out",
        ObservedOutcome::Cancelled => "cancelled",
        ObservedOutcome::Interrupted => "interrupted",
        ObservedOutcome::Uncertain => "uncertain",
    }
}

fn attempt_error_tag(error: &AttemptError) -> &'static str {
    match error {
        AttemptError::InvalidInput => "outbound.invalid_input",
        AttemptError::AlreadyRun => "outbound.already_run",
        AttemptError::ClockRegression => "outbound.clock_regression",
        AttemptError::Deadline => "outbound.deadline",
        AttemptError::Capture(error) => route_capture_error_tag(error.as_ref()),
        AttemptError::Store(_) => "outbound.store",
        AttemptError::Admission(_) => "outbound.admission",
        AttemptError::AuthenticationMismatch => "outbound.authentication_mismatch",
        AttemptError::Connector(error) => match error {
            ConnectorError::Io(_) => "outbound.connector.io",
            ConnectorError::Authentication => "outbound.connector.authentication",
            ConnectorError::Cancelled => "outbound.connector.cancelled",
            ConnectorError::Uncertain => "outbound.connector.uncertain",
        },
        AttemptError::Stream(_) => "outbound.stream",
        AttemptError::ProbeOutcome(_) => "outbound.probe_outcome",
    }
}

fn route_capture_error_tag(error: &route_capture::Error) -> &'static str {
    match error {
        route_capture::Error::InvalidContext => "outbound.capture.invalid_context",
        route_capture::Error::ForeignAttempt => "outbound.capture.foreign_attempt",
        route_capture::Error::UnknownAttempt => "outbound.capture.unknown_attempt",
        route_capture::Error::FinishedAttempt => "outbound.capture.finished_attempt",
        route_capture::Error::AlreadyDispatched => "outbound.capture.already_dispatched",
        route_capture::Error::Capture(error) => match error {
            CaptureError::NonMonotonicClock => "outbound.capture.non_monotonic_clock",
            CaptureError::ClockOverflow => "outbound.capture.clock_overflow",
            CaptureError::Oracle(_) => "outbound.capture.oracle",
            _ => "outbound.capture.error",
        },
        route_capture::Error::Route(error) => match error {
            RouteError::ClockRegression => "outbound.capture.route_clock_regression",
            RouteError::NoFreshRoute => "outbound.capture.no_fresh_route",
            RouteError::StaleRouteGeneration => "outbound.capture.stale_route_generation",
            RouteError::UnknownRoute => "outbound.capture.unknown_route",
            RouteError::RouteHandleMismatch => "outbound.capture.route_handle_mismatch",
            RouteError::ExpiredRoute => "outbound.capture.expired_route",
        },
        route_capture::Error::Discovery(_) => "outbound.capture.discovery",
    }
}

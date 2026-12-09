//! Single-use measured route selection for the outbound caller.
//! Selection provides a fresh, untrusted hint, never pairing or Ready authority.
use crate::request_timing::{PreRouteObservation, RequestLedger, RequestToken, TimingError};
use crate::route_capture::{AttemptContext, ConnectionCapture, Error};
use rdc_fc1_discovery::capture::{ObservedOutcome, SecurityFlags};
use rdc_fc1_discovery::{
    DiscoveryError, DiscoveryReport, DnsSdMdnsProvider, RouteError, RouteHandle,
};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionPolicy {
    Refresh,
    Cached,
}

#[derive(Clone, Copy, Debug)]
pub struct SelectionRequest {
    pub original_id: u128,
    pub context: AttemptContext,
    /// Caller-observed admission/start, including preceding queue time.
    pub started_at: Instant,
    pub deadline: Instant,
    pub policy: SelectionPolicy,
}

#[derive(Debug)]
pub enum SelectionCause {
    Timing(TimingError),
    CohortMismatch,
    CaptureNotEmpty,
    ClockRegression,
    Deadline,
    Capture(Error),
}

#[derive(Debug)]
pub struct SelectionFailure {
    pub cause: SelectionCause,
    /// False retains missing or pending evidence rather than inventing a result.
    pub terminal_recorded: bool,
    pub timing_error: Option<TimingError>,
    pub discovery: Option<DiscoveryReport>,
}

/// The original owner and opaque route move together into the outbound caller.
/// This is not an authenticated connection. The caller must revalidate the
/// route, exact pairing and returned remote evidence through the Core gates.
pub struct SelectedRequest<P: DnsSdMdnsProvider> {
    pub capture: ConnectionCapture<P>,
    pub route: RouteHandle,
    pub token: RequestToken,
    pub request: SelectionRequest,
    pub selected_at: Instant,
    pub discovery: Option<DiscoveryReport>,
}

fn unsettled(cause: SelectionCause, discovery: Option<DiscoveryReport>) -> SelectionFailure {
    SelectionFailure {
        cause,
        terminal_recorded: false,
        timing_error: None,
        discovery,
    }
}

fn settle(
    ledger: &mut RequestLedger,
    token: &RequestToken,
    at: Instant,
    cause: SelectionCause,
    discovery: Option<DiscoveryReport>,
) -> SelectionFailure {
    let outcome = if matches!(cause, SelectionCause::Deadline) {
        ObservedOutcome::TimedOut
    } else {
        ObservedOutcome::Failed
    };
    // No fabricated endpoint evidence, stage interval or evidence hash.
    let recorded = ledger.finish_pre_route(
        token,
        at,
        PreRouteObservation {
            outcome,
            evidence_sha256: String::new(),
            flags: SecurityFlags::default(),
        },
    );
    SelectionFailure {
        cause,
        terminal_recorded: recorded.is_ok(),
        timing_error: recorded.err(),
        discovery,
    }
}

pub fn select<P: DnsSdMdnsProvider>(
    ledger: &mut RequestLedger,
    capture: ConnectionCapture<P>,
    request: SelectionRequest,
) -> Result<SelectedRequest<P>, SelectionFailure> {
    select_with_clock(ledger, capture, request, Instant::now)
}

/// Begin before any provider poll. Cached selection never performs refresh.
/// A bounded provider may return after the deadline; no late route is exposed.
/// This cannot forcibly interrupt an arbitrary provider. A regressing clock
/// or callback panic leaves the original pending and cannot authorize replay.
pub fn select_with_clock<P: DnsSdMdnsProvider>(
    ledger: &mut RequestLedger,
    mut capture: ConnectionCapture<P>,
    request: SelectionRequest,
    mut clock: impl FnMut() -> Instant,
) -> Result<SelectedRequest<P>, SelectionFailure> {
    if capture.cohort() != ledger.selection_cohort() {
        return Err(unsettled(SelectionCause::CohortMismatch, None));
    }
    if !capture.raw_records().is_empty() {
        return Err(unsettled(SelectionCause::CaptureNotEmpty, None));
    }
    let token = ledger
        .begin(request.original_id, request.context, request.started_at)
        .map_err(|e| unsettled(SelectionCause::Timing(e), None))?;

    let mut last = clock();
    if last < request.started_at {
        return Err(unsettled(SelectionCause::ClockRegression, None));
    }
    if last >= request.deadline {
        return Err(settle(ledger, &token, last, SelectionCause::Deadline, None));
    }

    let discovery = if request.policy == SelectionPolicy::Refresh {
        let mut initial = Some(last);
        let mut regressed = false;
        let result = capture.refresh_with_clock(|| {
            let at = initial.take().unwrap_or_else(&mut clock);
            if at < last {
                regressed = true;
            } else {
                last = at;
            }
            at
        });
        if regressed
            || matches!(
                &result,
                Err(Error::Discovery(DiscoveryError::ClockRegression))
            )
        {
            return Err(unsettled(SelectionCause::ClockRegression, result.ok()));
        }
        if last >= request.deadline {
            return Err(settle(
                ledger,
                &token,
                last,
                SelectionCause::Deadline,
                result.ok(),
            ));
        }
        match result {
            Ok(report) => Some(report),
            Err(e) => {
                return Err(settle(
                    ledger,
                    &token,
                    last,
                    SelectionCause::Capture(e),
                    None,
                ))
            }
        }
    } else {
        None
    };

    let route = capture.best_route(last);
    let selected_at = clock();
    if selected_at < last || matches!(&route, Err(Error::Route(RouteError::ClockRegression))) {
        return Err(unsettled(SelectionCause::ClockRegression, discovery));
    }
    if selected_at >= request.deadline {
        return Err(settle(
            ledger,
            &token,
            selected_at,
            SelectionCause::Deadline,
            discovery,
        ));
    }
    let route = match route {
        Ok(route) if selected_at < route.expires_at() => route,
        Ok(_) => {
            return Err(settle(
                ledger,
                &token,
                selected_at,
                SelectionCause::Capture(Error::Route(RouteError::ExpiredRoute)),
                discovery,
            ))
        }
        Err(e) => {
            return Err(settle(
                ledger,
                &token,
                selected_at,
                SelectionCause::Capture(e),
                discovery,
            ))
        }
    };
    Ok(SelectedRequest {
        capture,
        route,
        token,
        request,
        selected_at,
        discovery,
    })
}

//! Bounded, read-only request diagnostics. An observed successful response is
//! historical evidence, never proof that a connection is currently Ready.
use crate::request_timing::{RequestLedger, RequestRecord};
use rdc_fc1_discovery::{
    capture::{ObservedOutcome, RunMode, SecurityFlags},
    AttemptStage,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticStatus {
    NotStarted,
    Pending,
    Observed(ObservedOutcome),
    SecurityViolation(ObservedOutcome),
}

/// Safe projection: no peer identities, addresses, session keys, evidence
/// digests or authority grants. Missing timing and flags stay absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestDiagnostic {
    pub run_id: u128,
    pub original_id: u128,
    pub mode: RunMode,
    pub status: DiagnosticStatus,
    pub started_offset_us: Option<u64>,
    pub full_elapsed_us: Option<u64>,
    pub route_generation: Option<u64>,
    pub route_elapsed_us: Option<u64>,
    pub stage_intervals_us: Vec<(AttemptStage, Option<u64>)>,
    pub security_flags: Option<SecurityFlags>,
}

/// Returns None for an unknown original. This does not start, retry or settle
/// a request, change authorization, or consult a wall clock.
pub fn inspect(ledger: &RequestLedger, original_id: u128) -> Option<RequestDiagnostic> {
    let record = ledger.diagnostic_record(original_id)?;
    let cohort = ledger.selection_cohort();
    Some(project(record, cohort.run_id, cohort.mode))
}

fn project(record: RequestRecord, run_id: u128, mode: RunMode) -> RequestDiagnostic {
    let observation = match (&record.pre_route, &record.bound) {
        (Some(pre), None) => Some((pre.outcome, pre.flags)),
        (None, Some(raw)) => raw.observation.as_ref().map(|obs| (obs.outcome, obs.flags)),
        _ => None,
    };
    let status = match observation {
        Some((outcome, flags))
            if flags.false_ready || flags.unauthorized_grant || flags.implicit_replay =>
        {
            DiagnosticStatus::SecurityViolation(outcome)
        }
        Some((outcome, _)) => DiagnosticStatus::Observed(outcome),
        None if record.started_offset_us.is_some() => DiagnosticStatus::Pending,
        None => DiagnosticStatus::NotStarted,
    };
    let (route_generation, route_elapsed_us, stage_intervals_us) = match record.bound {
        Some(raw) => (
            Some(raw.route_generation),
            raw.elapsed_us,
            raw.stage_intervals_us,
        ),
        None => (None, None, Vec::new()),
    };
    RequestDiagnostic {
        run_id,
        original_id: record.original_id,
        mode,
        status,
        started_offset_us: record.started_offset_us,
        full_elapsed_us: record.elapsed_us,
        route_generation,
        route_elapsed_us,
        stage_intervals_us,
        security_flags: observation.map(|(_, flags)| flags),
    }
}

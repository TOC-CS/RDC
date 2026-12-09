use crate::route_capture::{self, AttemptContext, BoundRecord, ConnectionCapture};
use fast_connect_gate::{GateError, Scenario};
use rdc_fc1_discovery::capture::{
    Architecture, CacheState, CaptureError, CohortKey, ObservedOutcome, RawAttempt, RunMode,
    MAX_CAPTURE_ATTEMPTS,
};
use rdc_fc1_discovery::{AttemptStage, DnsSdMdnsProvider};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceError {
    InvalidPlan(&'static str),
    CohortMismatch,
    InvalidCapture(&'static str),
    Capture,
}

impl fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPlan(m) => write!(f, "invalid plan: {m}"),
            Self::CohortMismatch => write!(f, "capture cohort mismatch"),
            Self::InvalidCapture(m) => write!(f, "invalid capture: {m}"),
            Self::Capture => write!(f, "capture report failed"),
        }
    }
}
impl std::error::Error for EvidenceError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAttempt {
    pub original_id: u128,
    pub context: AttemptContext,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub source_sha256: String,
    pub artifact_sha256: String,
    pub admission_sha256: String,
}

pub struct BenchmarkPlan {
    cohort: CohortKey,
    planned: Vec<PlannedAttempt>,
    provenance: Provenance,
}

/// Canonical predeclared plan bytes. Persist and independently review before
/// dispatch; a digest alone cannot establish when the plan was committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEvidence {
    pub bytes: Vec<u8>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceExport {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub planned: usize,
    pub observed: usize,
    pub missing: usize,
    pub pending: usize,
    pub terminal: usize,
    pub provisional_oracle_passed: Option<bool>,
}

impl BenchmarkPlan {
    pub fn plan_evidence(&self) -> PlanEvidence {
        let mut out = String::from("RDCFCP1\n");
        append_plan_header(&mut out, self);
        out.push_str("columns\toriginal_id\tpeer_id\ttarget_id\tauthority_generation\n");
        for attempt in &self.planned {
            writeln!(
                out,
                "planned\t{}\t{}\t{}\t{}",
                attempt.original_id,
                hex(&attempt.context.peer_id),
                hex(&attempt.context.target_id),
                attempt.context.authority_generation
            )
            .unwrap();
        }
        let bytes = out.into_bytes();
        PlanEvidence {
            sha256: sha256_hex(&bytes),
            bytes,
        }
    }

    pub(crate) fn timing_cohort(&self) -> &CohortKey {
        &self.cohort
    }
    pub(crate) fn timing_provenance(&self) -> &Provenance {
        &self.provenance
    }
    pub(crate) fn timing_planned(&self) -> &[PlannedAttempt] {
        &self.planned
    }
    pub fn new(
        cohort: CohortKey,
        planned: Vec<PlannedAttempt>,
        provenance: Provenance,
    ) -> Result<Self, EvidenceError> {
        if planned.is_empty() || planned.len() > MAX_CAPTURE_ATTEMPTS {
            return Err(EvidenceError::InvalidPlan("plan length"));
        }
        validate_cohort(&cohort)?;
        if !valid_hash(&provenance.source_sha256)
            || !valid_hash(&provenance.artifact_sha256)
            || !valid_hash(&provenance.admission_sha256)
        {
            return Err(EvidenceError::InvalidPlan("provenance hash"));
        }
        let mut ids = BTreeSet::new();
        for attempt in &planned {
            if attempt.original_id == 0 || !ids.insert(attempt.original_id) {
                return Err(EvidenceError::InvalidPlan("original id"));
            }
            let c = &attempt.context;
            if c.peer_id == [0; 32] || c.target_id == [0; 32] || c.peer_id == c.target_id {
                return Err(EvidenceError::InvalidPlan("peer/target"));
            }
        }
        Ok(Self {
            cohort,
            planned,
            provenance,
        })
    }
}

pub fn export<P: DnsSdMdnsProvider>(
    plan: &BenchmarkPlan,
    capture: &ConnectionCapture<P>,
) -> Result<EvidenceExport, EvidenceError> {
    let capture_cohort = capture.cohort();
    if capture_cohort != &plan.cohort {
        return Err(EvidenceError::CohortMismatch);
    }

    let index: BTreeMap<u128, usize> = plan
        .planned
        .iter()
        .enumerate()
        .map(|(i, p)| (p.original_id, i))
        .collect();
    let records = capture.raw_records();
    let mut slots: Vec<Option<&BoundRecord>> = vec![None; plan.planned.len()];

    let mut attempt_ids = BTreeSet::new();
    for record in &records {
        let raw = &record.raw;
        let Some(&i) = index.get(&raw.original_id) else {
            return Err(EvidenceError::InvalidCapture("unexpected record"));
        };
        if slots[i].is_some() {
            return Err(EvidenceError::InvalidCapture("duplicate record"));
        }
        if record.context != plan.planned[i].context {
            return Err(EvidenceError::InvalidCapture("context"));
        }
        // Discovery-cache generation and pairing authority generation are
        // independently correlated values. Never equate their numeric values.
        if raw.attempt_id == 0 || raw.route_generation == 0 || !attempt_ids.insert(raw.attempt_id) {
            return Err(EvidenceError::InvalidCapture("attempt identity"));
        }
        let stages = stage_values(&raw.stage_intervals_us)?;
        if raw.observation.is_some() != raw.elapsed_us.is_some() {
            return Err(EvidenceError::InvalidCapture("terminal timing"));
        }
        if let Some(elapsed) = raw.elapsed_us {
            if raw.start_offset_us.checked_add(elapsed).is_none()
                || stages.iter().flatten().any(|duration| *duration > elapsed)
            {
                return Err(EvidenceError::InvalidCapture("duration"));
            }
        }
        if let Some(observation) = &raw.observation {
            let required = matches!(
                observation.outcome,
                ObservedOutcome::CandidateVisible
                    | ObservedOutcome::ReadyReported
                    | ObservedOutcome::ActionableFailure
            );
            if observation.original_id != raw.original_id
                || observation.route_generation != raw.route_generation
                || ((required || !observation.evidence_sha256.is_empty())
                    && !valid_hash(&observation.evidence_sha256))
            {
                return Err(EvidenceError::InvalidCapture("observation"));
            }
        }
        slots[i] = Some(record);
    }

    let mut observed = 0;
    let mut pending = 0;
    let mut terminal = 0;
    for record in slots.iter().flatten() {
        observed += 1;
        if record.raw.observation.is_some() {
            terminal += 1;
        } else {
            pending += 1;
        }
    }
    let missing = plan.planned.len() - observed;

    let mut oracle = None;
    if missing == 0 && pending == 0 {
        match capture.report() {
            Ok(report) => {
                if report.cohort != plan.cohort
                    || report.independently_verified
                    || report.gate.attempts != terminal
                    || report.gate.successes > terminal
                    || report.records.len() != records.len()
                    || !report
                        .records
                        .iter()
                        .zip(&records)
                        .all(|(raw, bound)| same_raw(raw, &bound.raw))
                {
                    return Err(EvidenceError::InvalidCapture("report reconciliation"));
                }
                oracle = Some(report.gate);
            }
            Err(e) => {
                if !matches!(
                    e,
                    route_capture::Error::Capture(CaptureError::Oracle(
                        GateError::InsufficientSamples
                    ))
                ) {
                    return Err(EvidenceError::Capture);
                }
            }
        }
    }
    let passed = oracle.as_ref().map(|report| report.passed);

    let mut out = String::new();
    out.push_str("RDCFCE1\nindependently_verified=false\nacceptance=none\n");
    append_plan_header(&mut out, plan);
    out.push_str("columns\tstatus\toriginal_id\tpeer_id\ttarget_id\tauthority_generation\tattempt_id\troute_generation\tstart_offset_us\telapsed_us\toutcome\tevidence_sha256\tfalse_ready\tunauthorized_grant\timplicit_replay\tDiscovery\tRouteValidation\tConnect\tTransport\tApplication\n");

    for (i, planned) in plan.planned.iter().enumerate() {
        let slot = slots[i];
        let status = match slot {
            None => "missing",
            Some(r) if r.raw.observation.is_none() => "pending",
            Some(_) => "terminal",
        };
        write!(
            out,
            "record\t{}\t{}\t{}\t{}\t{}",
            status,
            planned.original_id,
            hex(&planned.context.peer_id),
            hex(&planned.context.target_id),
            planned.context.authority_generation
        )
        .unwrap();
        match slot {
            None => {
                for _ in 0..14 {
                    out.push_str("\t-");
                }
            }
            Some(record) => {
                let raw = &record.raw;
                let stages = stage_values(&raw.stage_intervals_us)?;
                write!(
                    out,
                    "\t{}\t{}\t{}\t{}",
                    raw.attempt_id,
                    raw.route_generation,
                    raw.start_offset_us,
                    opt(raw.elapsed_us)
                )
                .unwrap();
                match &raw.observation {
                    None => {
                        for _ in 0..5 {
                            out.push_str("\t-");
                        }
                    }
                    Some(o) => write!(
                        out,
                        "\t{}\t{}\t{}\t{}\t{}",
                        outcome_label(o.outcome),
                        if o.evidence_sha256.is_empty() {
                            "-"
                        } else {
                            &o.evidence_sha256
                        },
                        o.flags.false_ready,
                        o.flags.unauthorized_grant,
                        o.flags.implicit_replay
                    )
                    .unwrap(),
                }
                for value in stages {
                    write!(out, "\t{}", opt(value)).unwrap();
                }
            }
        }
        out.push('\n');
    }

    writeln!(
        out,
        "counts\tplanned={}\tobserved={}\tmissing={}\tpending={}\tterminal={}\tprovisional_oracle_passed={}",
        plan.planned.len(), observed, missing, pending, terminal, bool_text(passed)
    ).unwrap();
    append_oracle(&mut out, oracle.as_ref());

    let bytes = out.into_bytes();
    debug_assert!(bytes.is_ascii());
    let sha256 = sha256_hex(&bytes);
    Ok(EvidenceExport {
        bytes,
        sha256,
        planned: plan.planned.len(),
        observed,
        missing,
        pending,
        terminal,
        provisional_oracle_passed: passed,
    })
}

pub(crate) fn append_plan_header(out: &mut String, plan: &BenchmarkPlan) {
    writeln!(
        out,
        "cohort\trun_id={}\tscenario={}\tcache={}\thost={}\tarchitecture={}\tenvironment_sha256={}\tmode={}",
        plan.cohort.run_id,
        scenario_label(plan.cohort.scenario),
        cache_label(plan.cohort.cache),
        plan.cohort.host,
        architecture_label(plan.cohort.architecture),
        plan.cohort.environment_sha256,
        mode_label(plan.cohort.mode)
    ).unwrap();
    writeln!(
        out,
        "provenance\tsource_sha256={}\tartifact_sha256={}\tadmission_sha256={}",
        plan.provenance.source_sha256,
        plan.provenance.artifact_sha256,
        plan.provenance.admission_sha256
    )
    .unwrap();
}

pub(crate) fn append_oracle(out: &mut String, oracle: Option<&fast_connect_gate::Report>) {
    if let Some(report) = oracle {
        writeln!(
            out,
            "oracle\tavailable=true\tattempts={}\tsuccesses={}\tp50_us={}\tp95_us={}\tp99_us={}\tsuccessful_p50_us={}\tsuccessful_p95_us={}\tsuccessful_p99_us={}\tmax_success_us={}\tmax_observed_us={}\tpassed={}",
            report.attempts,
            report.successes,
            opt(report.p50_us),
            opt(report.p95_us),
            opt(report.p99_us),
            opt(report.successful_p50_us),
            opt(report.successful_p95_us),
            opt(report.successful_p99_us),
            opt(report.max_success_us),
            opt(report.max_observed_us),
            bool_text(Some(report.passed))
        ).unwrap();
    } else {
        out.push_str("oracle\tavailable=false\n");
    }
}

fn validate_cohort(c: &CohortKey) -> Result<(), EvidenceError> {
    let host = c.host.as_bytes();
    if c.run_id == 0
        || host.is_empty()
        || host.len() > 64
        || !host.iter().any(u8::is_ascii_alphanumeric)
        || !host
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || !valid_hash(&c.environment_sha256)
    {
        return Err(EvidenceError::InvalidPlan("cohort"));
    }
    Ok(())
}

fn valid_hash(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 64
        && b.iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
        && b.iter().any(|c| *c != b'0')
}

fn same_raw(a: &RawAttempt, b: &RawAttempt) -> bool {
    a.original_id == b.original_id
        && a.attempt_id == b.attempt_id
        && a.route_generation == b.route_generation
        && a.start_offset_us == b.start_offset_us
        && a.elapsed_us == b.elapsed_us
        && a.observation == b.observation
        && a.stage_intervals_us == b.stage_intervals_us
}

pub(crate) fn stage_values(
    stages: &[(AttemptStage, Option<u64>)],
) -> Result<[Option<u64>; 5], EvidenceError> {
    if stages.len() != 5 {
        return Err(EvidenceError::InvalidCapture("stage count"));
    }
    let mut values = [None; 5];
    let mut seen = [false; 5];
    for (stage, value) in stages {
        let i = match stage {
            AttemptStage::Discovery => 0,
            AttemptStage::RouteValidation => 1,
            AttemptStage::Connect => 2,
            AttemptStage::Transport => 3,
            AttemptStage::Application => 4,
        };
        if seen[i] {
            return Err(EvidenceError::InvalidCapture("duplicate stage"));
        }
        seen[i] = true;
        values[i] = *value;
    }
    Ok(values)
}
fn scenario_label(value: Scenario) -> &'static str {
    match value {
        Scenario::Discovery => "Discovery",
        Scenario::PairedConnect => "PairedConnect",
        Scenario::PairMachine => "PairMachine",
        Scenario::Reconnect => "Reconnect",
        Scenario::BridgeDirect => "BridgeDirect",
        Scenario::PairTotal => "PairTotal",
        Scenario::FailureFeedback => "FailureFeedback",
    }
}
fn cache_label(value: CacheState) -> &'static str {
    match value {
        CacheState::Cold => "Cold",
        CacheState::Warm => "Warm",
        CacheState::ColdServiceStart => "ColdServiceStart",
    }
}
fn architecture_label(value: Architecture) -> &'static str {
    match value {
        Architecture::Arm64 => "Arm64",
        Architecture::Intel => "Intel",
    }
}
fn mode_label(value: RunMode) -> &'static str {
    match value {
        RunMode::Synthetic => "Synthetic",
        RunMode::Physical => "Physical",
    }
}
pub(crate) fn outcome_label(value: ObservedOutcome) -> &'static str {
    match value {
        ObservedOutcome::CandidateVisible => "CandidateVisible",
        ObservedOutcome::ReadyReported => "ReadyReported",
        ObservedOutcome::ActionableFailure => "ActionableFailure",
        ObservedOutcome::TransportOnly => "TransportOnly",
        ObservedOutcome::Failed => "Failed",
        ObservedOutcome::TimedOut => "TimedOut",
        ObservedOutcome::Cancelled => "Cancelled",
        ObservedOutcome::Interrupted => "Interrupted",
        ObservedOutcome::Uncertain => "Uncertain",
    }
}
pub(crate) fn opt(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |v| v.to_string())
}

pub(crate) fn bool_text(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "true",
        Some(false) => "false",
        None => "-",
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex(&digest[..])
}

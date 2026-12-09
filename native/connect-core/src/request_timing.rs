use crate::benchmark_evidence::{
    append_oracle, append_plan_header, bool_text, hex, opt, outcome_label, sha256_hex,
    stage_values, BenchmarkPlan, PlanEvidence, Provenance,
};
use crate::route_capture::{AttemptContext, BoundRecord};
use fast_connect_gate::{assess, GateError, Outcome, Report, Sample, Scenario};
use rdc_fc1_discovery::capture::{
    CohortKey, EndpointObservation, ObservedOutcome, RawAttempt, SecurityFlags,
};
use rdc_fc1_discovery::AttemptStage;
use std::fmt::{self, Write};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreRouteObservation {
    pub outcome: ObservedOutcome,
    pub evidence_sha256: String,
    pub flags: SecurityFlags,
}

#[derive(Clone)]
pub struct RequestToken {
    owner: Arc<()>,
    index: usize,
    original_id: u128,
    context: AttemptContext,
}

impl fmt::Debug for RequestToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RequestToken(..)")
    }
}

pub enum TimingError {
    NonMonotonicTime,
    TimeOutOfRange,
    UnknownAttempt,
    DuplicateAttempt,
    ForeignToken,
    NotPending,
    AlreadyTerminal,
    InvalidObservation,
    InvalidEvidence,
    CohortMismatch,
    IdentityMismatch,
    MissingBoundData,
    InvalidStages,
    ElapsedOrder,
    Incomplete,
    Gate(GateError),
}

impl fmt::Debug for TimingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::NonMonotonicTime => "NonMonotonicTime",
            Self::TimeOutOfRange => "TimeOutOfRange",
            Self::UnknownAttempt => "UnknownAttempt",
            Self::DuplicateAttempt => "DuplicateAttempt",
            Self::ForeignToken => "ForeignToken",
            Self::NotPending => "NotPending",
            Self::AlreadyTerminal => "AlreadyTerminal",
            Self::InvalidObservation => "InvalidObservation",
            Self::InvalidEvidence => "InvalidEvidence",
            Self::CohortMismatch => "CohortMismatch",
            Self::IdentityMismatch => "IdentityMismatch",
            Self::MissingBoundData => "MissingBoundData",
            Self::InvalidStages => "InvalidStages",
            Self::ElapsedOrder => "ElapsedOrder",
            Self::Incomplete => "Incomplete",
            Self::Gate(_) => return f.write_str("Gate(..)"),
        };
        f.write_str(name)
    }
}

#[derive(Clone, Debug)]
pub struct RequestRecord {
    pub original_id: u128,
    pub context: AttemptContext,
    pub started_offset_us: Option<u64>,
    pub elapsed_us: Option<u64>,
    pub pre_route: Option<PreRouteObservation>,
    pub bound: Option<RawAttempt>,
}

/// Full-request evidence, distinct from the route-bound RDCFCE1 schema.
/// Results are observations, never proof of authority or physical acceptance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestEvidenceExport {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub plan_sha256: String,
    pub planned: usize,
    pub observed: usize,
    pub missing: usize,
    pub pending: usize,
    pub terminal: usize,
    pub provisional_oracle_passed: Option<bool>,
}

pub struct RequestReport {
    pub cohort: CohortKey,
    pub provenance: Provenance,
    pub gate: Report,
    pub independently_verified: bool,
    pub records: Vec<RequestRecord>,
}

struct Started {
    at: Instant,
    offset_us: u64,
}

enum Terminal {
    PreRoute {
        elapsed_us: u64,
        observation: PreRouteObservation,
    },
    Bound {
        elapsed_us: u64,
        raw: RawAttempt,
    },
}

struct Slot {
    original_id: u128,
    context: AttemptContext,
    started: Option<Started>,
    terminal: Option<Terminal>,
    #[cfg(unix)]
    outbound_claimed: bool,
}

impl Slot {
    fn record(&self) -> RequestRecord {
        let started_offset_us = self.started.as_ref().map(|started| started.offset_us);
        let (elapsed_us, pre_route, bound) = match &self.terminal {
            None => (None, None, None),
            Some(Terminal::PreRoute {
                elapsed_us,
                observation,
            }) => (Some(*elapsed_us), Some(observation.clone()), None),
            Some(Terminal::Bound { elapsed_us, raw }) => {
                (Some(*elapsed_us), None, Some(raw.clone()))
            }
        };

        RequestRecord {
            original_id: self.original_id,
            context: self.context,
            started_offset_us,
            elapsed_us,
            pre_route,
            bound,
        }
    }
}

pub struct RequestLedger {
    owner: Arc<()>,
    epoch: Instant,
    plan: BenchmarkPlan,
    slots: Vec<Slot>,
}

impl RequestLedger {
    #[cfg(unix)]
    pub(crate) fn validate_pending_request(
        &self,
        token: &RequestToken,
        original: u128,
        context: AttemptContext,
        started_at: Instant,
    ) -> Result<(), TimingError> {
        self.validate_pending_request_index(token, original, context, started_at)
            .map(|_| ())
    }

    #[cfg(unix)]
    pub(crate) fn claim_outbound(
        &mut self,
        token: &RequestToken,
        original: u128,
        context: AttemptContext,
        started_at: Instant,
    ) -> Result<(), TimingError> {
        let index = self.validate_pending_request_index(token, original, context, started_at)?;
        let slot = &mut self.slots[index];
        if slot.outbound_claimed {
            return Err(TimingError::DuplicateAttempt);
        }
        slot.outbound_claimed = true;
        Ok(())
    }

    #[cfg(unix)]
    fn validate_pending_request_index(
        &self,
        token: &RequestToken,
        original: u128,
        context: AttemptContext,
        started_at: Instant,
    ) -> Result<usize, TimingError> {
        let (index, stored_started_at) = self.token_start(token)?;
        let slot = self.slots.get(index).ok_or(TimingError::IdentityMismatch)?;
        if slot.original_id != original
            || slot.context != context
            || stored_started_at != started_at
        {
            return Err(TimingError::IdentityMismatch);
        }
        Ok(index)
    }
    pub(crate) fn selection_cohort(&self) -> &CohortKey {
        self.plan.timing_cohort()
    }

    pub fn new(plan: BenchmarkPlan, epoch: Instant) -> Self {
        let slots = plan
            .timing_planned()
            .iter()
            .map(|planned| Slot {
                original_id: planned.original_id,
                context: planned.context,
                started: None,
                terminal: None,
                #[cfg(unix)]
                outbound_claimed: false,
            })
            .collect();

        Self {
            owner: Arc::new(()),
            epoch,
            plan,
            slots,
        }
    }

    pub fn begin(
        &mut self,
        original_id: u128,
        context: AttemptContext,
        at: Instant,
    ) -> Result<RequestToken, TimingError> {
        let offset_us = checked_elapsed_us(self.epoch, at)?;
        let index = self
            .slots
            .iter()
            .position(|slot| slot.original_id == original_id)
            .ok_or(TimingError::UnknownAttempt)?;
        let slot = &mut self.slots[index];
        if slot.context != context {
            return Err(TimingError::IdentityMismatch);
        }
        if slot.started.is_some() {
            return Err(TimingError::DuplicateAttempt);
        }
        slot.started = Some(Started { at, offset_us });

        Ok(RequestToken {
            owner: Arc::clone(&self.owner),
            index,
            original_id,
            context,
        })
    }

    pub fn finish_pre_route(
        &mut self,
        token: &RequestToken,
        at: Instant,
        observation: PreRouteObservation,
    ) -> Result<(), TimingError> {
        let (index, started_at) = self.token_start(token)?;
        let elapsed_us = checked_elapsed_us(started_at, at)?;
        checked_elapsed_us(self.epoch, at)?;
        validate_pre_route(self.plan.timing_cohort().scenario, &observation)?;
        self.complete(
            index,
            Terminal::PreRoute {
                elapsed_us,
                observation,
            },
        )
    }

    pub fn finish_bound(
        &mut self,
        token: &RequestToken,
        at: Instant,
        cohort: &CohortKey,
        bound: &BoundRecord,
    ) -> Result<(), TimingError> {
        let (index, started_at) = self.token_start(token)?;
        let full_elapsed_us = checked_elapsed_us(started_at, at)?;

        checked_elapsed_us(self.epoch, at)?;
        if cohort != self.plan.timing_cohort() {
            return Err(TimingError::CohortMismatch);
        }

        let slot = self.slots.get(index).ok_or(TimingError::ForeignToken)?;
        validate_bound(slot, full_elapsed_us, bound)?;
        let raw = bound.raw.clone();

        self.complete(
            index,
            Terminal::Bound {
                elapsed_us: full_elapsed_us,
                raw,
            },
        )
    }

    pub(crate) fn diagnostic_record(&self, original_id: u128) -> Option<RequestRecord> {
        self.slots
            .iter()
            .find(|slot| slot.original_id == original_id)
            .map(Slot::record)
    }

    pub fn raw_records(&self) -> Vec<RequestRecord> {
        let mut records = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            records.push(slot.record());
        }
        records
    }

    /// The immutable plan can be recorded before the first request is admitted.
    pub fn plan_evidence(&self) -> PlanEvidence {
        self.plan.plan_evidence()
    }

    /// Serialize all planned requests, including missing and pending slots.
    /// The full request clock and route-local clock have separate origins.
    /// A caller must authenticate observation provenance independently.
    pub fn export(&self) -> Result<RequestEvidenceExport, TimingError> {
        let records = self.raw_records();
        let planned = records.len();
        let observed = records
            .iter()
            .filter(|r| r.started_offset_us.is_some())
            .count();
        let terminal = records.iter().filter(|r| r.elapsed_us.is_some()).count();
        let missing = planned - observed;
        let pending = observed - terminal;
        let oracle = if missing == 0 && pending == 0 {
            match self.report() {
                Ok(report) => Some(report.gate),
                Err(TimingError::Gate(GateError::InsufficientSamples)) => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let passed = oracle.as_ref().map(|r| r.passed);
        let plan_sha256 = self.plan_evidence().sha256;
        let mut out = String::from("RDCFCR1\nindependently_verified=false\nacceptance=none\n");
        writeln!(out, "plan_sha256={}", plan_sha256).unwrap();
        append_plan_header(&mut out, &self.plan);
        out.push_str("columns\tstatus\toriginal_id\tpeer_id\ttarget_id\tauthority_generation\trequest_start_offset_us\trequest_elapsed_us\tobservation_source\tattempt_id\troute_generation\tcapture_start_offset_us\tcapture_elapsed_us\toutcome\tevidence_sha256\tfalse_ready\tunauthorized_grant\timplicit_replay\tDiscovery\tRouteValidation\tConnect\tTransport\tApplication\n");
        for r in &records {
            let status = match (r.started_offset_us, r.elapsed_us) {
                (None, None) => "missing",
                (Some(_), None) => "pending",
                (Some(_), Some(_)) => "terminal",
                (None, Some(_)) => return Err(TimingError::Incomplete),
            };
            write!(
                out,
                "record\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                status,
                r.original_id,
                hex(&r.context.peer_id),
                hex(&r.context.target_id),
                r.context.authority_generation,
                opt(r.started_offset_us),
                opt(r.elapsed_us)
            )
            .unwrap();
            match (&r.pre_route, &r.bound, status) {
                (None, None, "missing" | "pending") => out.push_str(&"\t-".repeat(15)),
                (Some(o), None, "terminal") => {
                    out.push_str("\tpre_route\t-\t-\t-\t-");
                    append_observation(&mut out, o.outcome, &o.evidence_sha256, &o.flags);
                    out.push_str(&"\t-".repeat(5));
                }
                (None, Some(b), "terminal") => {
                    let o = b.observation.as_ref().ok_or(TimingError::Incomplete)?;
                    write!(
                        out,
                        "\troute_bound\t{}\t{}\t{}\t{}",
                        b.attempt_id,
                        b.route_generation,
                        b.start_offset_us,
                        opt(b.elapsed_us)
                    )
                    .unwrap();
                    append_observation(&mut out, o.outcome, &o.evidence_sha256, &o.flags);
                    for v in stage_values(&b.stage_intervals_us)
                        .map_err(|_| TimingError::InvalidStages)?
                    {
                        write!(out, "\t{}", opt(v)).unwrap();
                    }
                }
                _ => return Err(TimingError::Incomplete),
            }
            out.push('\n');
        }
        writeln!(out, "counts\tplanned={}\tobserved={}\tmissing={}\tpending={}\tterminal={}\tprovisional_oracle_passed={}",
            planned, observed, missing, pending, terminal, bool_text(passed)).unwrap();
        append_oracle(&mut out, oracle.as_ref());
        let bytes = out.into_bytes();
        debug_assert!(bytes.is_ascii());
        Ok(RequestEvidenceExport {
            sha256: sha256_hex(&bytes),
            bytes,
            plan_sha256,
            planned,
            observed,
            missing,
            pending,
            terminal,
            provisional_oracle_passed: passed,
        })
    }

    pub fn report(&self) -> Result<RequestReport, TimingError> {
        if self.slots.iter().any(|slot| slot.terminal.is_none()) {
            return Err(TimingError::Incomplete);
        }

        let records = self.raw_records();
        let mut samples = Vec::with_capacity(records.len());
        let scenario = self.plan.timing_cohort().scenario;

        for record in &records {
            let elapsed_us = record.elapsed_us.ok_or(TimingError::Incomplete)?;
            let (outcome, flags) = match (&record.pre_route, &record.bound) {
                (Some(pre_route), None) => (&pre_route.outcome, &pre_route.flags),
                (None, Some(raw)) => match raw.observation.as_ref() {
                    Some(observation) => (&observation.outcome, &observation.flags),
                    None => return Err(TimingError::Incomplete),
                },
                _ => return Err(TimingError::Incomplete),
            };

            samples.push(Sample {
                original_id: record.original_id,
                elapsed_us,
                outcome: gate_outcome(&scenario, outcome),
                false_ready: flags.false_ready,
                unauthorized_grant: flags.unauthorized_grant,
                implicit_replay: flags.implicit_replay,
            });
        }

        let gate = assess(scenario, &samples).map_err(TimingError::Gate)?;

        Ok(RequestReport {
            cohort: self.plan.timing_cohort().clone(),
            provenance: self.plan.timing_provenance().clone(),
            gate,
            independently_verified: false,
            records,
        })
    }

    fn token_start(&self, token: &RequestToken) -> Result<(usize, Instant), TimingError> {
        if !Arc::ptr_eq(&self.owner, &token.owner) {
            return Err(TimingError::ForeignToken);
        }

        let slot = self
            .slots
            .get(token.index)
            .ok_or(TimingError::ForeignToken)?;
        if slot.original_id != token.original_id || slot.context != token.context {
            return Err(TimingError::ForeignToken);
        }

        let started = slot.started.as_ref().ok_or(TimingError::NotPending)?;
        if slot.terminal.is_some() {
            return Err(TimingError::AlreadyTerminal);
        }
        Ok((token.index, started.at))
    }

    fn complete(&mut self, index: usize, terminal: Terminal) -> Result<(), TimingError> {
        let slot = self.slots.get_mut(index).ok_or(TimingError::ForeignToken)?;
        if slot.started.is_none() {
            return Err(TimingError::NotPending);
        }
        if slot.terminal.is_some() {
            return Err(TimingError::AlreadyTerminal);
        }
        slot.terminal = Some(terminal);
        Ok(())
    }
}

fn append_observation(
    out: &mut String,
    outcome: ObservedOutcome,
    evidence: &str,
    flags: &SecurityFlags,
) {
    write!(
        out,
        "\t{}\t{}\t{}\t{}\t{}",
        outcome_label(outcome),
        if evidence.is_empty() { "-" } else { evidence },
        flags.false_ready,
        flags.unauthorized_grant,
        flags.implicit_replay
    )
    .unwrap();
}

fn validate_pre_route(
    scenario: Scenario,
    observation: &PreRouteObservation,
) -> Result<(), TimingError> {
    if matches!(
        &observation.outcome,
        ObservedOutcome::ReadyReported | ObservedOutcome::TransportOnly
    ) {
        return Err(TimingError::InvalidObservation);
    }
    if observation.outcome == ObservedOutcome::CandidateVisible && scenario != Scenario::Discovery {
        return Err(TimingError::InvalidObservation);
    }
    validate_evidence(&observation.outcome, &observation.evidence_sha256)
}

fn validate_bound_observation(observation: &EndpointObservation) -> Result<(), TimingError> {
    // Preserve existing capture semantics: the cohort oracle decides whether
    // the observed outcome can count as success. This is not authority.
    validate_evidence(&observation.outcome, &observation.evidence_sha256)
}

fn validate_bound(
    slot: &Slot,
    full_elapsed_us: u64,
    bound: &BoundRecord,
) -> Result<(), TimingError> {
    if bound.context != slot.context || bound.raw.original_id != slot.original_id {
        return Err(TimingError::IdentityMismatch);
    }
    if bound.raw.route_generation == 0 || bound.raw.attempt_id == 0 {
        return Err(TimingError::IdentityMismatch);
    }

    let inner_elapsed_us = bound.raw.elapsed_us.ok_or(TimingError::MissingBoundData)?;
    let observation = bound
        .raw
        .observation
        .as_ref()
        .ok_or(TimingError::MissingBoundData)?;

    if observation.original_id != slot.original_id
        || observation.route_generation != bound.raw.route_generation
    {
        return Err(TimingError::IdentityMismatch);
    }

    validate_bound_observation(observation)?;

    if inner_elapsed_us > full_elapsed_us
        || bound
            .raw
            .start_offset_us
            .checked_add(inner_elapsed_us)
            .is_none()
    {
        return Err(TimingError::ElapsedOrder);
    }
    if !valid_stages(&bound.raw.stage_intervals_us, inner_elapsed_us) {
        return Err(TimingError::InvalidStages);
    }
    Ok(())
}

fn validate_evidence(outcome: &ObservedOutcome, evidence_sha256: &str) -> Result<(), TimingError> {
    let required = matches!(
        outcome,
        ObservedOutcome::CandidateVisible
            | ObservedOutcome::ReadyReported
            | ObservedOutcome::ActionableFailure
    );

    if evidence_sha256.is_empty() {
        return if required {
            Err(TimingError::InvalidEvidence)
        } else {
            Ok(())
        };
    }

    if valid_evidence_hash(evidence_sha256) {
        Ok(())
    } else {
        Err(TimingError::InvalidEvidence)
    }
}

fn valid_evidence_hash(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 64
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        && bytes.iter().any(|byte| *byte != b'0')
}

fn valid_stages(stages: &[(AttemptStage, Option<u64>)], inner_elapsed_us: u64) -> bool {
    if stages.len() != 5 {
        return false;
    }

    let mut seen = [false; 5];
    for (stage, duration) in stages {
        let index = match stage {
            AttemptStage::Discovery => 0,
            AttemptStage::RouteValidation => 1,
            AttemptStage::Connect => 2,
            AttemptStage::Transport => 3,
            AttemptStage::Application => 4,
        };

        if seen[index] {
            return false;
        }
        seen[index] = true;

        if let Some(duration) = duration {
            if *duration > inner_elapsed_us {
                return false;
            }
        }
    }

    seen.iter().all(|present| *present)
}

fn gate_outcome(scenario: &Scenario, outcome: &ObservedOutcome) -> Outcome {
    match outcome {
        ObservedOutcome::CandidateVisible => {
            if matches!(scenario, Scenario::Discovery) {
                Outcome::Ready
            } else {
                Outcome::Uncertain
            }
        }
        ObservedOutcome::ReadyReported => {
            if matches!(scenario, Scenario::Discovery | Scenario::FailureFeedback) {
                Outcome::Uncertain
            } else {
                Outcome::Ready
            }
        }
        ObservedOutcome::ActionableFailure => {
            if matches!(scenario, Scenario::FailureFeedback) {
                Outcome::ActionableFailure
            } else {
                Outcome::Uncertain
            }
        }
        ObservedOutcome::TimedOut => Outcome::TimedOut,
        ObservedOutcome::Cancelled => Outcome::Cancelled,
        _ => Outcome::Uncertain,
    }
}

fn checked_elapsed_us(from: Instant, to: Instant) -> Result<u64, TimingError> {
    let duration = to
        .checked_duration_since(from)
        .ok_or(TimingError::NonMonotonicTime)?;
    let whole = duration.as_micros();
    if whole > u64::MAX as u128 {
        return Err(TimingError::TimeOutOfRange);
    }

    let mut micros = whole as u64;
    if duration.subsec_nanos() % 1_000 != 0 {
        micros = micros.checked_add(1).ok_or(TimingError::TimeOutOfRange)?;
    }
    Ok(micros)
}

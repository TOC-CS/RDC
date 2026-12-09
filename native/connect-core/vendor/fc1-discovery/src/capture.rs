//! Observation capture only. S1 validates endpoint evidence and owns authority.
use crate::{
    AttemptCohort, AttemptId, AttemptLedger, AttemptStage, AttemptState, AttemptSuccessEvidence,
    FailureKind, SuccessKind,
};
use fast_connect_gate::{assess, GateError, Outcome, Report, Sample, Scenario};
use std::time::{Duration, Instant};

pub const MAX_CAPTURE_ATTEMPTS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheState {
    Cold,
    Warm,
    ColdServiceStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Architecture {
    Arm64,
    Intel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    Synthetic,
    Physical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CohortKey {
    pub run_id: u128,
    pub scenario: Scenario,
    pub cache: CacheState,
    pub host: String,
    pub architecture: Architecture,
    pub environment_sha256: String,
    pub mode: RunMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SecurityFlags {
    pub false_ready: bool,
    pub unauthorized_grant: bool,
    pub implicit_replay: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedOutcome {
    CandidateVisible,
    ReadyReported,
    ActionableFailure,
    TransportOnly,
    Failed,
    TimedOut,
    Cancelled,
    Interrupted,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointObservation {
    pub original_id: u128,
    pub route_generation: u64,
    pub outcome: ObservedOutcome,
    pub evidence_sha256: String,
    pub flags: SecurityFlags,
}

#[derive(Clone, Debug)]
pub struct RawAttempt {
    pub original_id: u128,
    pub observation: Option<EndpointObservation>,
    pub elapsed_us: Option<u64>,
    pub attempt_id: u64,
    pub route_generation: u64,
    pub start_offset_us: u64,
    pub stage_intervals_us: Vec<(AttemptStage, Option<u64>)>,
}

#[derive(Debug)]
pub struct CaptureReport {
    pub cohort: CohortKey,
    pub gate: Report,
    pub records: Vec<RawAttempt>,
    pub independently_verified: bool,
}

#[derive(Debug)]
pub enum CaptureError {
    InvalidCohort,
    InvalidCapacity,
    InvalidOriginalId,
    DuplicateOriginalId,
    CapacityExceeded,
    UnknownAttempt,
    AttemptNotInProgress,
    ObservationMismatch,
    InvalidEvidenceHash,
    NonMonotonicClock,
    ClockOverflow,
    DuplicateTerminal,
    LedgerRejected,
    PendingAttempts,
    IncompleteRecord,
    Oracle(GateError),
}

struct ActiveStage {
    stage: AttemptStage,
    started_at: Instant,
    base_us: u64,
}

struct CaptureEntry {
    original_id: u128,
    attempt_id: AttemptId,
    route_generation: u64,
    start_offset_us: u64,
    observation: Option<EndpointObservation>,
    elapsed_us: Option<u64>,
    last_event_at: Instant,
    active_stages: Vec<ActiveStage>,
}

pub struct Capture {
    cohort: CohortKey,
    ledger: AttemptLedger,
    capacity: usize,
    epoch: Option<Instant>,
    entries: Vec<CaptureEntry>,
}

impl std::fmt::Debug for Capture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Capture")
            .field("cohort", &self.cohort)
            .field("capacity", &self.capacity)
            .field("attempts", &self.entries.len())
            .finish()
    }
}

enum LedgerCompletion {
    Success(SuccessKind),
    Failure,
    Timeout,
    Cancelled,
}

impl LedgerCompletion {
    fn for_outcome(outcome: ObservedOutcome) -> Self {
        match outcome {
            ObservedOutcome::CandidateVisible => Self::Success(SuccessKind::TransportEstablished),
            ObservedOutcome::ReadyReported => Self::Success(SuccessKind::ApplicationReady),
            ObservedOutcome::TransportOnly => Self::Success(SuccessKind::TransportEstablished),
            ObservedOutcome::ActionableFailure
            | ObservedOutcome::Failed
            | ObservedOutcome::Interrupted
            | ObservedOutcome::Uncertain => Self::Failure,
            ObservedOutcome::TimedOut => Self::Timeout,
            ObservedOutcome::Cancelled => Self::Cancelled,
        }
    }
}

fn all_stages() -> [AttemptStage; 5] {
    [
        AttemptStage::Discovery,
        AttemptStage::RouteValidation,
        AttemptStage::Connect,
        AttemptStage::Transport,
        AttemptStage::Application,
    ]
}

fn same_stage(left: &AttemptStage, right: &AttemptStage) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

fn valid_nonzero_hash(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 64
        && bytes
            .iter()
            .all(|&byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && bytes.iter().any(|&byte| byte != b'0')
}

fn valid_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && host != "."
        && host != ".."
        && bytes.iter().any(|&byte| byte.is_ascii_alphanumeric())
        && bytes
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn validate_cohort(cohort: &CohortKey) -> Result<(), CaptureError> {
    if cohort.run_id == 0
        || !valid_host(&cohort.host)
        || !valid_nonzero_hash(&cohort.environment_sha256)
    {
        return Err(CaptureError::InvalidCohort);
    }
    Ok(())
}

fn validate_evidence(observation: &EndpointObservation) -> Result<(), CaptureError> {
    let required = matches!(
        observation.outcome,
        ObservedOutcome::CandidateVisible
            | ObservedOutcome::ReadyReported
            | ObservedOutcome::ActionableFailure
    );

    if observation.evidence_sha256.is_empty() {
        if required {
            return Err(CaptureError::InvalidEvidenceHash);
        }
        return Ok(());
    }

    if !valid_nonzero_hash(&observation.evidence_sha256) {
        return Err(CaptureError::InvalidEvidenceHash);
    }
    Ok(())
}

fn duration_to_u64(duration: Duration) -> Result<u64, CaptureError> {
    // Conservatively round upward so a real boundary excess cannot pass the oracle.
    let micros = duration.as_nanos().div_ceil(1_000);
    if micros > u64::MAX as u128 {
        return Err(CaptureError::ClockOverflow);
    }
    Ok(micros as u64)
}

fn oracle_outcome(scenario: Scenario, observed: ObservedOutcome) -> Outcome {
    match observed {
        ObservedOutcome::TimedOut => Outcome::TimedOut,
        ObservedOutcome::Cancelled => Outcome::Cancelled,
        ObservedOutcome::CandidateVisible if scenario == Scenario::Discovery => Outcome::Ready,
        ObservedOutcome::ActionableFailure if scenario == Scenario::FailureFeedback => {
            Outcome::ActionableFailure
        }
        ObservedOutcome::ReadyReported
            if scenario != Scenario::Discovery && scenario != Scenario::FailureFeedback =>
        {
            Outcome::Ready
        }
        _ => Outcome::Uncertain,
    }
}

impl Capture {
    pub fn new(cohort: CohortKey, capacity: usize) -> Result<Self, CaptureError> {
        if capacity == 0 || capacity > MAX_CAPTURE_ATTEMPTS {
            return Err(CaptureError::InvalidCapacity);
        }
        validate_cohort(&cohort)?;

        let ledger = AttemptLedger::new(capacity).map_err(|_| CaptureError::LedgerRejected)?;

        Ok(Self {
            cohort,
            ledger,
            capacity,
            epoch: None,
            entries: Vec::with_capacity(capacity),
        })
    }

    pub fn begin(
        &mut self,
        original_id: u128,
        route_generation: u64,
        at: Instant,
    ) -> Result<AttemptId, CaptureError> {
        if original_id == 0 {
            return Err(CaptureError::InvalidOriginalId);
        }
        if self
            .entries
            .iter()
            .any(|entry| entry.original_id == original_id)
        {
            return Err(CaptureError::DuplicateOriginalId);
        }
        if self.entries.len() >= self.capacity {
            return Err(CaptureError::CapacityExceeded);
        }

        let start_offset_us = match self.epoch {
            Some(epoch) => {
                let offset = at
                    .checked_duration_since(epoch)
                    .ok_or(CaptureError::NonMonotonicClock)?;
                duration_to_u64(offset)?
            }
            None => 0,
        };

        let attempt_cohort = match self.cohort.cache {
            CacheState::Cold | CacheState::ColdServiceStart => AttemptCohort::Cold,
            CacheState::Warm => AttemptCohort::Warm,
        };

        let attempt_id = self
            .ledger
            .begin_attempt(attempt_cohort, route_generation, at)
            .map_err(|_| CaptureError::LedgerRejected)?;

        if self.epoch.is_none() {
            self.epoch = Some(at);
        }

        self.entries.push(CaptureEntry {
            original_id,
            attempt_id,
            route_generation,
            start_offset_us,
            observation: None,
            elapsed_us: None,
            last_event_at: at,
            active_stages: Vec::new(),
        });

        Ok(attempt_id)
    }

    pub fn stage_start(
        &mut self,
        attempt_id: AttemptId,
        stage: AttemptStage,
        at: Instant,
    ) -> Result<(), CaptureError> {
        let index = self
            .entry_index(attempt_id)
            .ok_or(CaptureError::UnknownAttempt)?;

        let base_us;
        {
            let entry = &self.entries[index];
            let record = self
                .ledger
                .record(attempt_id)
                .ok_or(CaptureError::UnknownAttempt)?;

            if !matches!(record.state(), AttemptState::InProgress) {
                return Err(CaptureError::AttemptNotInProgress);
            }
            if at < entry.last_event_at || at.checked_duration_since(record.started_at()).is_none()
            {
                return Err(CaptureError::NonMonotonicClock);
            }

            base_us = match record.stage_duration(stage) {
                Some(duration) => duration_to_u64(duration)?,
                None => 0,
            };
        }

        self.ledger
            .begin_stage(attempt_id, stage, at)
            .map_err(|_| CaptureError::LedgerRejected)?;

        let entry = &mut self.entries[index];
        entry.last_event_at = at;
        if let Some(position) = entry
            .active_stages
            .iter()
            .position(|active| same_stage(&active.stage, &stage))
        {
            entry.active_stages.remove(position);
        }
        entry.active_stages.push(ActiveStage {
            stage,
            started_at: at,
            base_us,
        });

        Ok(())
    }

    pub fn stage_end(
        &mut self,
        attempt_id: AttemptId,
        stage: AttemptStage,
        at: Instant,
    ) -> Result<(), CaptureError> {
        let index = self
            .entry_index(attempt_id)
            .ok_or(CaptureError::UnknownAttempt)?;

        {
            let entry = &self.entries[index];
            let record = self
                .ledger
                .record(attempt_id)
                .ok_or(CaptureError::UnknownAttempt)?;

            if !matches!(record.state(), AttemptState::InProgress) {
                return Err(CaptureError::AttemptNotInProgress);
            }
            if at < entry.last_event_at || at.checked_duration_since(record.started_at()).is_none()
            {
                return Err(CaptureError::NonMonotonicClock);
            }

            if let Some(active) = entry
                .active_stages
                .iter()
                .find(|active| same_stage(&active.stage, &stage))
            {
                let duration = at
                    .checked_duration_since(active.started_at)
                    .ok_or(CaptureError::NonMonotonicClock)?;
                let delta_us = duration_to_u64(duration)?;
                active
                    .base_us
                    .checked_add(delta_us)
                    .ok_or(CaptureError::ClockOverflow)?;
            }
        }

        self.ledger
            .end_stage(attempt_id, stage, at)
            .map_err(|_| CaptureError::LedgerRejected)?;

        let entry = &mut self.entries[index];
        entry.last_event_at = at;
        if let Some(position) = entry
            .active_stages
            .iter()
            .position(|active| same_stage(&active.stage, &stage))
        {
            entry.active_stages.remove(position);
        }

        Ok(())
    }

    pub fn finish(
        &mut self,
        attempt_id: AttemptId,
        at: Instant,
        observation: EndpointObservation,
    ) -> Result<(), CaptureError> {
        let index = self
            .entry_index(attempt_id)
            .ok_or(CaptureError::UnknownAttempt)?;

        let elapsed_us;
        let completion;
        {
            let entry = &self.entries[index];
            let record = self
                .ledger
                .record(attempt_id)
                .ok_or(CaptureError::UnknownAttempt)?;

            if !matches!(record.state(), AttemptState::InProgress) || entry.observation.is_some() {
                return Err(CaptureError::DuplicateTerminal);
            }

            if observation.original_id != entry.original_id
                || observation.route_generation != entry.route_generation
                || observation.route_generation != record.route_generation()
            {
                return Err(CaptureError::ObservationMismatch);
            }

            validate_evidence(&observation)?;

            if at < entry.last_event_at {
                return Err(CaptureError::NonMonotonicClock);
            }

            let elapsed = at
                .checked_duration_since(record.started_at())
                .ok_or(CaptureError::NonMonotonicClock)?;
            elapsed_us = duration_to_u64(elapsed)?;

            for stage in all_stages() {
                if let Some(duration) = record.stage_duration(stage) {
                    let _ = duration_to_u64(duration)?;
                }
            }

            completion = LedgerCompletion::for_outcome(observation.outcome);
        }

        let route_generation = observation.route_generation;
        match completion {
            LedgerCompletion::Success(kind) => {
                self.ledger
                    .finish_success(
                        attempt_id,
                        at,
                        AttemptSuccessEvidence {
                            route_generation,
                            kind,
                        },
                    )
                    .map_err(|_| CaptureError::LedgerRejected)?;
            }
            LedgerCompletion::Failure => {
                self.ledger
                    .finish_failure(attempt_id, at, FailureKind::Internal)
                    .map_err(|_| CaptureError::LedgerRejected)?;
            }
            LedgerCompletion::Timeout => {
                self.ledger
                    .finish_timeout(attempt_id, at)
                    .map_err(|_| CaptureError::LedgerRejected)?;
            }
            LedgerCompletion::Cancelled => {
                self.ledger
                    .finish_cancelled(attempt_id, at)
                    .map_err(|_| CaptureError::LedgerRejected)?;
            }
        }

        let ledger_elapsed_us = {
            let record = self
                .ledger
                .record(attempt_id)
                .ok_or(CaptureError::LedgerRejected)?;
            if matches!(record.state(), AttemptState::InProgress) {
                return Err(CaptureError::LedgerRejected);
            }
            record
                .terminal_duration()
                .and_then(|duration| duration_to_u64(duration).ok())
        };

        let entry = &mut self.entries[index];
        if ledger_elapsed_us != Some(elapsed_us) {
            return Err(CaptureError::LedgerRejected);
        }
        entry.elapsed_us = Some(elapsed_us);
        entry.observation = Some(observation);
        entry.last_event_at = at;

        Ok(())
    }

    pub fn raw_records(&self) -> Vec<RawAttempt> {
        let mut raw_records = Vec::with_capacity(self.entries.len());

        for entry in &self.entries {
            let record = self.ledger.record(entry.attempt_id);
            let pending = record
                .map(|attempt| matches!(attempt.state(), AttemptState::InProgress))
                .unwrap_or(true);

            let elapsed_us = if pending {
                None
            } else {
                entry.elapsed_us.or_else(|| {
                    record
                        .and_then(|attempt| attempt.terminal_duration())
                        .and_then(|duration| duration_to_u64(duration).ok())
                })
            };

            let mut stage_intervals_us = Vec::with_capacity(5);
            for stage in all_stages() {
                let duration_us = record
                    .and_then(|attempt| attempt.stage_duration(stage))
                    .and_then(|duration| duration_to_u64(duration).ok());
                stage_intervals_us.push((stage, duration_us));
            }

            raw_records.push(RawAttempt {
                original_id: entry.original_id,
                observation: entry.observation.clone(),
                elapsed_us,
                attempt_id: entry.attempt_id.get(),
                route_generation: entry.route_generation,
                start_offset_us: entry.start_offset_us,
                stage_intervals_us,
            });
        }

        raw_records
    }

    pub fn report(&self) -> Result<CaptureReport, CaptureError> {
        if self.ledger.records().len() != self.entries.len() {
            return Err(CaptureError::LedgerRejected);
        }

        for entry in &self.entries {
            let record = self
                .ledger
                .record(entry.attempt_id)
                .ok_or(CaptureError::LedgerRejected)?;
            if matches!(record.state(), AttemptState::InProgress) {
                return Err(CaptureError::PendingAttempts);
            }
        }

        let mut samples = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let record = self
                .ledger
                .record(entry.attempt_id)
                .ok_or(CaptureError::LedgerRejected)?;
            let observation = entry
                .observation
                .as_ref()
                .ok_or(CaptureError::IncompleteRecord)?;

            let elapsed_us = match entry.elapsed_us {
                Some(elapsed_us) => elapsed_us,
                None => {
                    let duration = record
                        .terminal_duration()
                        .ok_or(CaptureError::IncompleteRecord)?;
                    duration_to_u64(duration)?
                }
            };

            samples.push(Sample {
                original_id: entry.original_id,
                elapsed_us,
                outcome: oracle_outcome(self.cohort.scenario, observation.outcome),
                false_ready: observation.flags.false_ready,
                unauthorized_grant: observation.flags.unauthorized_grant,
                implicit_replay: observation.flags.implicit_replay,
            });
        }

        let gate = assess(self.cohort.scenario, &samples).map_err(CaptureError::Oracle)?;

        Ok(CaptureReport {
            cohort: self.cohort.clone(),
            gate,
            records: self.raw_records(),
            independently_verified: false,
        })
    }

    fn entry_index(&self, attempt_id: AttemptId) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.attempt_id == attempt_id)
    }
}

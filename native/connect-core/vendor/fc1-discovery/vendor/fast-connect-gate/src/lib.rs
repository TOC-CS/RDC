//! Planning reference only: no network, runtime or benchmark collection.
//! One predeclared cohort per call. Failed expected-ready trials occupy the
//! worst ranks, regardless of how quickly they failed. Caller must retain and
//! reconcile every actual original, provenance, and independently checked flags.
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Discovery,
    PairedConnect,
    PairMachine,
    Reconnect,
    BridgeDirect,
    PairTotal,
    FailureFeedback,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ready,
    ActionableFailure,
    TimedOut,
    Uncertain,
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub original_id: u128,
    pub elapsed_us: u64,
    pub outcome: Outcome,
    pub false_ready: bool,
    pub unauthorized_grant: bool,
    pub implicit_replay: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateError {
    InsufficientSamples,
    InvalidOriginal,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub attempts: usize,
    pub successes: usize,
    pub p50_us: Option<u64>,
    pub p95_us: Option<u64>,
    pub p99_us: Option<u64>,
    pub successful_p50_us: Option<u64>,
    pub successful_p95_us: Option<u64>,
    pub successful_p99_us: Option<u64>,
    pub max_success_us: Option<u64>,
    pub max_observed_us: Option<u64>,
    pub passed: bool,
}
fn rank(sorted_successes: &[u64], denominator: usize, percentile: usize) -> Option<u64> {
    if denominator == 0 {
        return None;
    }
    // Avoid multiplication overflow on large platform-sized counts.
    let n = denominator / 100 * percentile + (denominator % 100 * percentile).div_ceil(100);
    sorted_successes.get(n - 1).copied()
}
fn limits(s: Scenario) -> Option<(u64, u64)> {
    match s {
        Scenario::Discovery => Some((1_000_000, 3_000_000)),
        Scenario::PairedConnect | Scenario::Reconnect => Some((500_000, 2_000_000)),
        Scenario::PairMachine | Scenario::BridgeDirect => Some((2_000_000, 5_000_000)),
        Scenario::PairTotal | Scenario::FailureFeedback => None,
    }
}
pub fn assess(scenario: Scenario, samples: &[Sample]) -> Result<Report, GateError> {
    if samples.len() < 100 {
        return Err(GateError::InsufficientSamples);
    }
    let mut originals = BTreeSet::new();
    if samples
        .iter()
        .any(|x| x.original_id == 0 || !originals.insert(x.original_id))
    {
        return Err(GateError::InvalidOriginal);
    }
    let expected = if scenario == Scenario::FailureFeedback {
        Outcome::ActionableFailure
    } else {
        Outcome::Ready
    };
    let mut successes: Vec<u64> = samples
        .iter()
        .filter(|x| x.outcome == expected)
        .map(|x| x.elapsed_us)
        .collect();
    successes.sort_unstable();
    let n = samples.len();
    let ok = successes.len();
    let p50 = rank(&successes, n, 50);
    let p95 = rank(&successes, n, 95);
    let p99 = rank(&successes, n, 99);
    let security_ok = samples
        .iter()
        .all(|x| !x.false_ready && !x.unauthorized_grant && !x.implicit_replay);
    // Proposed reliability floor 99%; use integer arithmetic without overflow.
    let reliable = n - ok <= n / 100;
    let limit_ok = match scenario {
        Scenario::FailureFeedback => ok == n && successes.last().is_some_and(|&x| x <= 5_000_000),
        Scenario::PairTotal => p50.is_some_and(|x| x < 15_000_000),
        _ => {
            let (a, b) = limits(scenario).expect("defined ready scenario");
            p50.is_some_and(|x| x <= a) && p95.is_some_and(|x| x <= b)
        }
    };
    Ok(Report {
        attempts: n,
        successes: ok,
        p50_us: p50,
        p95_us: p95,
        p99_us: p99,
        successful_p50_us: rank(&successes, ok, 50),
        successful_p95_us: rank(&successes, ok, 95),
        successful_p99_us: rank(&successes, ok, 99),
        max_success_us: successes.last().copied(),
        max_observed_us: samples.iter().map(|x| x.elapsed_us).max(),
        passed: security_ok && reliable && limit_ok,
    })
}

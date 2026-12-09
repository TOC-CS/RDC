//! FC5 bounded host-instance admission and accounting.
//!
//! This is mechanism, not a listener, authenticator, replay authority, telemetry
//! provider, or router. A trusted adapter must:
//!
//! * construct bindings only after authentication/authorization;
//! * supply calibrated capacity samples—never raw universal CPU thresholds;
//! * share one `Arc<HostAdmission>` across every connection and forwarding path;
//! * reserve before accepting work and call `begin_effect` immediately before
//!   the actual local effect, connector, or forwarding operation;
//! * settle only after owned work/resources settle.
//!
//! Dropping an admitted grant never releases capacity. It retains the entry as
//! uncertain until explicit recovery settlement. No operation is auto-replayed.
//! Merely using this module in a fixture provides no live protection.

use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

mod observations;
pub use observations::{NativeCpuObservation, NativeTelemetryConfig};
mod pressure;
pub mod production;
pub use pressure::HostPressureLimits;
use pressure::PressureGate;

pub const HARD_MAX_ENTRIES: usize = 1024;
// Unique within this process; durable recovery must also bind authenticated host and original.
static NEXT_ADMISSION_TICKET: AtomicU64 = AtomicU64::new(1);

// Preserve the preexisting monotonic process-wide allocation and exhaustion
// semantics using atomics supported by the minimum Rust toolchain.
fn allocate_ticket(counter: &AtomicU64) -> Option<u64> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1)?;
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(current),
            Err(observed) => current = observed,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Resources {
    /// Calibrated product-work units, not a CPU percentage.
    pub work_units: u64,
    /// Owned/queued bytes attributable to this work.
    pub buffered_bytes: u64,
    /// Calibrated expensive-operation permits.
    pub expensive_ops: u64,
}

impl Resources {
    fn is_zero(self) -> bool {
        self == Self::default()
    }

    fn checked_add(self, rhs: Self) -> Option<Self> {
        Some(Self {
            work_units: self.work_units.checked_add(rhs.work_units)?,
            buffered_bytes: self.buffered_bytes.checked_add(rhs.buffered_bytes)?,
            expensive_ops: self.expensive_ops.checked_add(rhs.expensive_ops)?,
        })
    }

    fn checked_sub(self, rhs: Self) -> Option<Self> {
        Some(Self {
            work_units: self.work_units.checked_sub(rhs.work_units)?,
            buffered_bytes: self.buffered_bytes.checked_sub(rhs.buffered_bytes)?,
            expensive_ops: self.expensive_ops.checked_sub(rhs.expensive_ops)?,
        })
    }

    fn fits(self, capacity: Self) -> bool {
        self.work_units <= capacity.work_units
            && self.buffered_bytes <= capacity.buffered_bytes
            && self.expensive_ops <= capacity.expensive_ops
    }

    fn min(self, other: Self) -> Self {
        Self {
            work_units: self.work_units.min(other.work_units),
            buffered_bytes: self.buffered_bytes.min(other.buffered_bytes),
            expensive_ops: self.expensive_ops.min(other.expensive_ops),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfigError {
    EntryLimit,
    TargetLimit,
    SessionLimit,
    HostCapacity,
    TargetCapacity,
    RetryPolicy,
    ReplayRetention,
    OperationLifetime,
    RecoveryReserve,
    ResourceInventory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TelemetryPolicy {
    Required,
    AllowCapabilityQualified,
}

#[derive(Clone, Debug)]
pub struct AdmissionConfig {
    pub max_entries: usize,
    pub max_targets: usize,
    pub max_sessions: usize,
    pub per_target_capacity: Resources,
    pub host_capacity: Resources,
    pub hub_capacity: Resources,
    pub telemetry_policy: TelemetryPolicy,
    pub replay_retention: Duration,
    pub max_operation_lifetime: Duration,
    pub busy_retry_after: Duration,
    pub max_retry_after: Duration,
}

impl AdmissionConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        if self.max_entries == 0 || self.max_entries > HARD_MAX_ENTRIES {
            return Err(ConfigError::EntryLimit);
        }
        if self.max_targets == 0 || self.max_targets > self.max_entries {
            return Err(ConfigError::TargetLimit);
        }
        if self.max_sessions == 0 || self.max_sessions > self.max_entries {
            return Err(ConfigError::SessionLimit);
        }
        if self.host_capacity.work_units == 0 {
            return Err(ConfigError::HostCapacity);
        }
        if self.per_target_capacity.work_units == 0
            || !self.per_target_capacity.fits(self.host_capacity)
        {
            return Err(ConfigError::TargetCapacity);
        }
        if self.replay_retention.is_zero() {
            return Err(ConfigError::ReplayRetention);
        }
        if self.max_operation_lifetime.is_zero() {
            return Err(ConfigError::OperationLifetime);
        }
        if self.busy_retry_after < Duration::from_millis(1)
            || self.max_retry_after < self.busy_retry_after
        {
            return Err(ConfigError::RetryPolicy);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkMode {
    Ordinary,
    Exclusive,
    Expensive,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkClass {
    pub id: u16,
    pub mode: WorkMode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkDemand {
    /// Demand on the local endpoint/host.
    pub local: Resources,
    /// Product-flow demand when this host also relays/forwards the work.
    /// This is not an OS NAT or kernel-forwarding measurement.
    pub hub: Resources,
    pub class: WorkClass,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct StableTarget {
    physical_device: [u8; 32],
    target: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthenticatedTarget {
    physical_device: [u8; 32],
    target: [u8; 32],
    session_id: [u8; 32],
    route_id: [u8; 32],
    route_generation: u64,
}

impl AuthenticatedTarget {
    /// `physical_device` and `target` must come from the trusted authenticated
    /// adapter. Session/route changes do not change the stable target key.
    pub fn from_authenticated_parts(
        physical_device: [u8; 32],
        target: [u8; 32],
        session_id: [u8; 32],
        route_id: [u8; 32],
        route_generation: u64,
    ) -> Result<Self, AdmissionError> {
        if physical_device == [0; 32]
            || target == [0; 32]
            || session_id == [0; 32]
            || route_id == [0; 32]
            || route_generation == 0
        {
            return Err(AdmissionError::InvalidBinding);
        }
        Ok(Self {
            physical_device,
            target,
            session_id,
            route_id,
            route_generation,
        })
    }

    fn stable_key(&self) -> StableTarget {
        StableTarget {
            physical_device: self.physical_device,
            target: self.target,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OriginalOperation {
    id: [u8; 16],
    payload_digest: [u8; 32],
}

impl OriginalOperation {
    pub fn from_authenticated_parts(
        id: [u8; 16],
        payload_digest: [u8; 32],
    ) -> Result<Self, AdmissionError> {
        if id == [0; 16] || payload_digest == [0; 32] {
            return Err(AdmissionError::InvalidBinding);
        }
        Ok(Self { id, payload_digest })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkBinding {
    target: AuthenticatedTarget,
    original: OriginalOperation,
    deadline: Instant,
}

impl WorkBinding {
    pub fn new(
        target: AuthenticatedTarget,
        original: OriginalOperation,
        deadline: Instant,
    ) -> Self {
        Self {
            target,
            original,
            deadline,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    #[cfg(unix)]
    pub(crate) fn durable_intent(
        &self,
        owner: DurableOwner,
        store_scope: [u8; 32],
        demand: WorkDemand,
    ) -> crate::resource_intent::ResourceIntent {
        crate::resource_intent::ResourceIntent {
            store_scope,
            physical_device: self.target.physical_device,
            peer: owner.peer,
            target: self.target.target,
            authority_generation: owner.generation,
            route_id: self.target.route_id,
            session_id: self.target.session_id,
            route_generation: self.target.route_generation,
            original_id: self.original.id,
            payload_digest: self.original.payload_digest,
            demand,
            state: crate::resource_intent::IntentState::Prepared,
            response_digest: [0; 32],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AdmissionTicket(u64);

impl AdmissionTicket {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BusyReason {
    EntryCapacity,
    TargetLimit,
    SessionLimit,
    TargetCapacity,
    HostCapacity,
    HubCapacity,
    TargetExpensiveBusy,
    ResourceClassBusy,
    TicketSpaceExhausted,
    RecoveryCapacity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Busy {
    pub reason: BusyReason,
    pub retry_after: Duration,
    max_retry_after: Duration,
}

impl Busy {
    /// Bounded exponential backoff with deterministic, caller-seeded jitter.
    /// The caller should use a timer; this module has no polling loop.
    pub fn retry_delay(&self, attempt: u8, jitter_seed: u64) -> Duration {
        let base = duration_ms(self.retry_after).max(1);
        let max = duration_ms(self.max_retry_after).max(base);
        let factor = 1u64
            .checked_shl(u32::from(attempt.min(16)))
            .unwrap_or(u64::MAX);
        let capped = base.saturating_mul(factor).min(max);
        let jitter_bound = capped / 4;
        let jitter = if jitter_bound == 0 {
            0
        } else {
            jitter_seed % (jitter_bound + 1)
        };
        Duration::from_millis(capped.saturating_add(jitter).min(max))
    }
}

fn duration_ms(duration: Duration) -> u64 {
    duration.as_millis().min(u64::MAX as u128) as u64
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdmissionError {
    InvalidBinding,
    InvalidDemand,
    InvalidDeadline,
    DeadlineExceeded,
    TelemetryRequired,
    StaleTelemetry,
    Conflict,
    Busy(Busy),
    StateUnavailable,
    TicketNotFound,
    BindingMismatch,
    InvalidTransition,
    ClockRange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TelemetryValidity {
    Valid,
    CapabilityQualified,
    Unknown,
    Stale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PerMille(u16);

impl PerMille {
    pub fn new(value: u16) -> Option<Self> {
        (value <= 1_000).then_some(Self(value))
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

/// Measured CPU utilization. This is deliberately distinct from host load.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MeasuredCpu(PerMille);

impl MeasuredCpu {
    pub fn from_per_mille(value: u16) -> Option<Self> {
        PerMille::new(value).map(Self)
    }

    pub fn get(self) -> u16 {
        self.0.get()
    }
}

/// Normalized load per logical core in milli-load units; 1000 means 1.0.
/// Values above 1000 are valid and are not CPU utilization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NormalizedLoadPerCore(u32);

impl NormalizedLoadPerCore {
    pub const fn from_milli_per_core(value: u32) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

mod cpu_ticks {
    /// Cumulative CPU tick counters from one caller-managed sampling domain.
    ///
    /// `ticks` is ordered as user, system, nice, idle. All values must use the same
    /// caller-defined tick unit and aggregation across `logical_cores`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CpuTickSnapshot {
        /// Change to a different value on boot, sample-source changes, counter
        /// discontinuities, or CPU topology changes.
        pub source_epoch: u64,
        /// Number of logical cores represented. This must be nonzero and consistent.
        pub logical_cores: u32,
        /// Cumulative user, system, nice, and idle ticks, in that order.
        pub ticks: [u64; 4],
    }

    /// Cumulative `(busy, total)` counts at the start and end of an interval.
    pub(super) type CpuTickInterval = ((u64, u64), (u64, u64));

    fn cumulative_counts(snapshot: CpuTickSnapshot) -> Option<(u64, u64)> {
        let busy = snapshot.ticks[0]
            .checked_add(snapshot.ticks[1])?
            .checked_add(snapshot.ticks[2])?;
        let total = busy.checked_add(snapshot.ticks[3])?;
        Some((busy, total))
    }

    /// Validates two snapshots and returns their cumulative `(busy, total)` counts.
    ///
    /// Busy is user + system + nice; total additionally includes idle. Returns
    /// `None` for mismatched epochs or core counts, zero cores, any component
    /// decrease, endpoint arithmetic overflow, or no advance in total ticks.
    /// Results are cumulative endpoint counts.
    ///
    /// The caller must keep snapshots in one cumulative tick domain, preserve the
    /// documented component ordering, and change `source_epoch` whenever that
    /// domain or CPU topology changes. Tick units and any time conversion are the
    /// caller's responsibility.
    pub(super) fn checked_interval(
        start: CpuTickSnapshot,
        end: CpuTickSnapshot,
    ) -> Option<CpuTickInterval> {
        if start.source_epoch != end.source_epoch
            || start.logical_cores == 0
            || end.logical_cores == 0
            || start.logical_cores != end.logical_cores
        {
            return None;
        }

        if start
            .ticks
            .iter()
            .zip(end.ticks.iter())
            .any(|(start, end)| end < start)
        {
            return None;
        }

        let start_counts = cumulative_counts(start)?;
        let end_counts = cumulative_counts(end)?;
        if end_counts.1 <= start_counts.1 {
            return None;
        }

        Some((start_counts, end_counts))
    }

    #[cfg(test)]
    mod cpu_tick_tests {
        use super::{checked_interval, CpuTickSnapshot};

        const fn snap(source_epoch: u64, logical_cores: u32, ticks: [u64; 4]) -> CpuTickSnapshot {
            CpuTickSnapshot {
                source_epoch,
                logical_cores,
                ticks,
            }
        }

        #[test]
        fn returns_counts_for_mixed_and_all_idle_intervals() {
            let start = snap(3, 4, [10, 20, 0, 100]);

            let mixed_end = snap(3, 4, [10, 24, 0, 103]);
            assert_eq!(
                checked_interval(start, mixed_end),
                Some(((30, 130), (34, 137)))
            );

            let idle_end = snap(3, 4, [10, 20, 0, 125]);
            assert_eq!(
                checked_interval(start, idle_end),
                Some(((30, 130), (30, 155)))
            );
        }

        #[test]
        fn rejects_metadata_changes_hidden_rollback_and_no_elapsed_ticks() {
            let start = snap(3, 4, [10, 20, 0, 100]);

            assert_eq!(checked_interval(start, snap(4, 4, [10, 20, 0, 101])), None);
            assert_eq!(
                checked_interval(snap(3, 0, [0; 4]), snap(3, 0, [0, 0, 0, 1])),
                None
            );
            assert_eq!(checked_interval(start, snap(3, 0, [10, 20, 0, 101])), None);
            assert_eq!(checked_interval(start, snap(3, 4, [9, 24, 0, 103])), None);
            assert_eq!(checked_interval(start, start), None);
        }

        #[test]
        fn rejects_overflow_but_accepts_high_representable_counts() {
            let start_overflow = snap(1, 1, [u64::MAX, 1, 0, 0]);
            assert_eq!(checked_interval(start_overflow, start_overflow), None);

            let valid_start = snap(1, 1, [u64::MAX, 0, 0, 0]);
            let end_overflow = snap(1, 1, [u64::MAX, 1, 0, 0]);
            assert_eq!(checked_interval(valid_start, end_overflow), None);

            let high_start = snap(1, 1, [u64::MAX - 1, 0, 0, 0]);
            let total_overflow = snap(1, 1, [u64::MAX - 1, 0, 0, 2]);
            assert_eq!(checked_interval(high_start, total_overflow), None);

            let high_end = snap(1, 1, [u64::MAX, 0, 0, 0]);
            assert_eq!(
                checked_interval(high_start, high_end),
                Some(((u64::MAX - 1, u64::MAX - 1), (u64::MAX, u64::MAX)))
            );

            let total_max_end = snap(1, 1, [u64::MAX - 1, 0, 0, 1]);
            assert_eq!(
                checked_interval(high_start, total_max_end),
                Some(((u64::MAX - 1, u64::MAX - 1), (u64::MAX - 1, u64::MAX)))
            );
        }
    }
}
pub use cpu_ticks::CpuTickSnapshot;

impl HostWindow {
    /// Validate each cumulative counter before summing. A reset can otherwise
    /// be hidden by increases in other counters. Supply the original expiry,
    /// aggregate load rounded up in millionths and calibrated total budgets.
    /// Pass the result, including None, to TelemetrySample::from_host_window.
    pub fn from_cpu_ticks(
        start: CpuTickSnapshot,
        end: CpuTickSnapshot,
        load_micros: u64,
        valid_until: Instant,
        host: Resources,
        hub: Resources,
    ) -> Option<Self> {
        let ((first_busy, first_total), (last_busy, last_total)) =
            cpu_ticks::checked_interval(start, end)?;
        Some(Self {
            start: HostCpuCounters {
                busy_ticks: first_busy,
                total_ticks: first_total,
            },
            end: HostCpuCounters {
                busy_ticks: last_busy,
                total_ticks: last_total,
            },
            logical_cores: start.logical_cores,
            load_micros,
            valid_until,
            host,
            hub,
        })
    }
}

mod host_window_math {
    pub(super) fn normalized(
        busy_delta: u64,
        total_delta: u64,
        load_micros: u64,
        logical_cores: u32,
    ) -> Option<(u16, u32)> {
        if total_delta == 0 || busy_delta > total_delta || logical_cores == 0 {
            return None;
        }

        // Widen before multiplying: u64::MAX * 1000 fits comfortably in u128.
        let busy = (u128::from(busy_delta) * 1000).div_ceil(u128::from(total_delta));
        let load = (u128::from(load_micros) * 1000).div_ceil(u128::from(logical_cores) * 1_000_000);

        Some((u16::try_from(busy).ok()?, u32::try_from(load).ok()?))
    }

    #[cfg(test)]
    mod tests {
        use super::normalized;

        #[test]
        fn rejects_invalid_inputs() {
            assert_eq!(normalized(0, 0, 0, 1), None);
            assert_eq!(normalized(2, 1, 0, 1), None);
            assert_eq!(normalized(0, 1, 0, 0), None);
        }

        #[test]
        fn busy_rounds_up_without_overflow() {
            assert_eq!(normalized(1, 1001, 0, 1), Some((1, 0)));
            assert_eq!(normalized(1, u64::MAX, 0, 1), Some((1, 0)));
            assert_eq!(normalized(u64::MAX, u64::MAX, 0, 1), Some((1000, 0)));
        }

        #[test]
        fn load_is_per_core_rounded_up_and_not_capped() {
            assert_eq!(normalized(1, 2, 2_500_000, 1), Some((500, 2500)));
            assert_eq!(normalized(0, 1, 3_000_000, 2), Some((0, 1500)));
            assert_eq!(normalized(0, 1, 1, 1), Some((0, 1)));
        }

        #[test]
        fn load_representability_boundary() {
            assert_eq!(normalized(0, 1, 4_294_967_295_000, 1), Some((0, u32::MAX)));
            assert_eq!(normalized(0, 1, 4_294_967_295_001, 1), None);
        }

        #[test]
        fn maximum_inputs_do_not_overflow() {
            assert_eq!(
                normalized(u64::MAX, u64::MAX, u64::MAX, u32::MAX),
                Some((1000, 4_294_968))
            );
            assert_eq!(normalized(0, 1, u64::MAX, 1), None);
        }
    }
}

/// Aggregate, cumulative host ticks in the same units. Total includes busy.
#[derive(Clone, Copy, Debug)]
pub struct HostCpuCounters {
    pub busy_ticks: u64,
    pub total_ticks: u64,
}

/// One observation across a stable host, counter source and logical core set.
/// The collector must omit the window on restart, counter discontinuity, topology
/// change or missing required evidence. It supplies total calibrated budgets
/// (including in-flight work) and the original expiry, never a renewed deadline.
#[derive(Clone, Copy, Debug)]
pub struct HostWindow {
    pub start: HostCpuCounters,
    pub end: HostCpuCounters,
    /// Aggregate load average in millionths, rounded up by the collector.
    pub load_micros: u64,
    pub logical_cores: u32,
    pub valid_until: Instant,
    pub host: Resources,
    pub hub: Resources,
}

impl HostWindow {
    fn measurements(self) -> Option<(MeasuredCpu, NormalizedLoadPerCore)> {
        if self.start.busy_ticks > self.start.total_ticks
            || self.end.busy_ticks > self.end.total_ticks
        {
            return None;
        }
        let busy = self.end.busy_ticks.checked_sub(self.start.busy_ticks)?;
        let total = self.end.total_ticks.checked_sub(self.start.total_ticks)?;
        let (cpu, load) =
            host_window_math::normalized(busy, total, self.load_micros, self.logical_cores)?;
        Some((
            MeasuredCpu::from_per_mille(cpu)?,
            NormalizedLoadPerCore::from_milli_per_core(load),
        ))
    }
}

impl TelemetrySample {
    /// Publish every result through HostAdmission::update_telemetry, including
    /// unknown samples, to clear older evidence on measurement loss. Admission
    /// owns expiry, pressure policy and accounting. Conversion applies no limits.
    pub fn from_host_window(generation: u64, window: Option<HostWindow>) -> Self {
        let Some(w) = window else {
            return Self::unknown(generation);
        };
        let Some((cpu, load)) = w.measurements() else {
            return Self::unknown(generation);
        };
        Self::calibrated(
            generation,
            w.valid_until,
            w.host,
            w.hub,
            Some(cpu),
            Some(load),
        )
    }
}

#[derive(Clone, Debug)]
pub struct TelemetrySample {
    pub generation: u64,
    pub validity: TelemetryValidity,
    pub valid_until: Option<Instant>,
    /// Calibrated total envelope, including attributable OS service activity,
    /// monitoring cost, memory/thermal/energy constraints, and local+hub demand.
    pub calibrated_host: Resources,
    pub calibrated_hub: Resources,
    pub measured_cpu: Option<MeasuredCpu>,
    pub normalized_load: Option<NormalizedLoadPerCore>,
}

impl TelemetrySample {
    pub fn calibrated(
        generation: u64,
        valid_until: Instant,
        calibrated_host: Resources,
        calibrated_hub: Resources,
        measured_cpu: Option<MeasuredCpu>,
        normalized_load: Option<NormalizedLoadPerCore>,
    ) -> Self {
        Self {
            generation,
            validity: TelemetryValidity::Valid,
            valid_until: Some(valid_until),
            calibrated_host,
            calibrated_hub,
            measured_cpu,
            normalized_load,
        }
    }

    pub fn capability_qualified(
        generation: u64,
        valid_until: Instant,
        conservative_host: Resources,
        conservative_hub: Resources,
    ) -> Self {
        Self {
            generation,
            validity: TelemetryValidity::CapabilityQualified,
            valid_until: Some(valid_until),
            calibrated_host: conservative_host,
            calibrated_hub: conservative_hub,
            measured_cpu: None,
            normalized_load: None,
        }
    }

    pub fn unknown(generation: u64) -> Self {
        Self {
            generation,
            validity: TelemetryValidity::Unknown,
            valid_until: None,
            calibrated_host: Resources::default(),
            calibrated_hub: Resources::default(),
            measured_cpu: None,
            normalized_load: None,
        }
    }

    pub fn stale(generation: u64) -> Self {
        Self {
            validity: TelemetryValidity::Stale,
            ..Self::unknown(generation)
        }
    }
}

#[derive(Clone, Copy)]
struct Evidence {
    qualification: TelemetryValidity,
    host: Resources,
    hub: Resources,
    measured_cpu: Option<MeasuredCpu>,
    normalized_load: Option<NormalizedLoadPerCore>,
    expires_at: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Settlement {
    Completed,
    NotStarted,
    NoEffect,
    Recovered,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lifecycle {
    Reserved,
    EffectStarted,
    Uncertain,
    Settled(Settlement),
}

impl Lifecycle {
    fn is_active(self) -> bool {
        !matches!(self, Self::Settled(_))
    }

    fn duplicate_state(self) -> DuplicateState {
        match self {
            Self::Reserved => DuplicateState::Reserved,
            Self::EffectStarted => DuplicateState::EffectStarted,
            Self::Uncertain => DuplicateState::Uncertain,
            Self::Settled(settlement) => DuplicateState::Settled(settlement),
        }
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DurableOwner {
    pub(crate) store: [u64; 4],
    pub(crate) peer: [u8; 32],
    pub(crate) generation: u64,
}

#[cfg(unix)]
pub(crate) struct DurableRecoveryEvidence {
    pub(crate) owner: DurableOwner,
    pub(crate) original_id: [u8; 16],
    pub(crate) target: [u8; 32],
    pub(crate) payload_digest: [u8; 32],
}

struct Entry {
    ticket: AdmissionTicket,
    binding: WorkBinding,
    demand: WorkDemand,
    lifecycle: Lifecycle,
    replay_until: Instant,
    #[cfg(unix)]
    durable_owner: Option<DurableOwner>,
    #[cfg(unix)]
    restored_scope: Option<[u8; 32]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DuplicateState {
    Reserved,
    EffectStarted,
    Uncertain,
    Settled(Settlement),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DuplicateNotice {
    pub ticket: AdmissionTicket,
    pub state: DuplicateState,
}

#[must_use]
pub enum Admission {
    Admitted(AdmissionGrant),
    /// No new reservation or effect authorization is created.
    Duplicate(DuplicateNotice),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UncertainResolution {
    RecoveredAndSettled,
    ConfirmedNoEffect,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[must_use]
pub struct UncertainReceipt {
    ticket: AdmissionTicket,
    binding: WorkBinding,
}

impl UncertainReceipt {
    pub fn ticket(&self) -> AdmissionTicket {
        self.ticket
    }

    pub fn binding(&self) -> &WorkBinding {
        &self.binding
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TelemetryStatus {
    pub generation: Option<u64>,
    pub usable: bool,
    pub qualification: Option<TelemetryValidity>,
    pub measured_cpu: Option<MeasuredCpu>,
    pub normalized_load: Option<NormalizedLoadPerCore>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmissionSnapshot {
    pub entries: usize,
    pub active: usize,
    pub uncertain: usize,
    pub active_sessions: usize,
    pub telemetry_generation: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GrantPhase {
    Reserved,
    EffectStarted,
}

/// Exact authenticated read-only query scope. The trusted execution owner
/// must verify peer authority against the durable store; this type is only
/// a resource binding, never proof of authority or settlement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryQuery {
    target: AuthenticatedTarget,
    peer: [u8; 32],
    original_id: [u8; 16],
    deadline: Instant,
}

impl RecoveryQuery {
    pub fn new(
        target: AuthenticatedTarget,
        peer: [u8; 32],
        original_id: [u8; 16],
        deadline: Instant,
    ) -> Result<Self, AdmissionError> {
        if peer == [0; 32] || original_id == [0; 16] {
            return Err(AdmissionError::InvalidBinding);
        }
        Ok(Self {
            target,
            peer,
            original_id,
            deadline,
        })
    }
}

/// Shared host-instance state. There is no background thread, service, queue,
/// timer, or manager. All admission mutations are atomic under one short-held
/// mutex; work itself never runs while holding that mutex.
/// One independently declared store and its retained resource checkpoint.
#[cfg(unix)]
#[derive(Clone, Debug)]
pub struct ProtectedStartupStore {
    pub store_dir: std::path::PathBuf,
    pub anchor_dir: std::path::PathBuf,
    pub expected: crate::durable::resource_anchor::ResourceAnchorVersion,
}

pub struct HostAdmission {
    config: AdmissionConfig,
    recovery_reserve: Resources,
    state: Mutex<State>,
}

struct LocalRecoverySlot<'a> {
    host: &'a HostAdmission,
}

impl Drop for LocalRecoverySlot<'_> {
    fn drop(&mut self) {
        // Synchronous callback has returned or unwound. A poisoned ledger
        // remains unavailable; never reopen it or clear an original claim.
        if let Ok(mut state) = self.host.state.lock() {
            state.recovery_original = None;
        }
    }
}

enum Reservation {
    New(AdmissionTicket),
    Duplicate(DuplicateNotice),
}

struct State {
    pressure: Option<PressureGate>,
    entries: Vec<Entry>,
    evidence: Option<Evidence>,
    telemetry_generation: Option<u64>,
    recovery_original: Option<RecoveryQuery>,
    #[cfg(unix)]
    pending_scopes: Option<BTreeSet<[u8; 32]>>,
    #[cfg(unix)]
    pending_checkpoints:
        Option<std::collections::BTreeMap<[u8; 32], crate::resource_intent::StartupCheckpoint>>,
    #[cfg(unix)]
    restored_stores: Option<std::collections::BTreeMap<[u8; 32], [u64; 4]>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct SessionKey {
    target: StableTarget,
    session_id: [u8; 32],
}

#[derive(Default)]
struct Usage {
    host: Resources,
    hub: Resources,
}

impl Usage {
    fn add(&mut self, demand: &WorkDemand) -> Option<()> {
        let host_cost = demand.local.checked_add(demand.hub)?;
        self.host = self.host.checked_add(host_cost)?;
        self.hub = self.hub.checked_add(demand.hub)?;
        Some(())
    }
}

impl HostAdmission {
    pub fn new(config: AdmissionConfig) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self {
            state: Mutex::new(State {
                pressure: None,
                entries: Vec::with_capacity(config.max_entries),
                evidence: None,
                telemetry_generation: None,
                recovery_original: None,
                #[cfg(unix)]
                pending_scopes: None,
                #[cfg(unix)]
                pending_checkpoints: None,
                #[cfg(unix)]
                restored_stores: None,
            }),
            config,
            recovery_reserve: Resources::default(),
        })
    }

    pub fn shared(config: AdmissionConfig) -> Result<Arc<Self>, ConfigError> {
        Ok(Arc::new(Self::new(config)?))
    }

    /// Opt-in local control reserve, charged against existing total and per-device
    /// capacity even when idle. No extra expensive permits, forwarding reserve,
    /// queue, or background activity. An owner must calibrate the full cost of
    /// one synchronous read-only query before enabling this constructor.
    pub fn shared_with_recovery_reserve(
        config: AdmissionConfig,
        reserve: Resources,
    ) -> Result<Arc<Self>, ConfigError> {
        if reserve.work_units == 0
            || reserve.buffered_bytes == 0
            || reserve.expensive_ops != 0
            || !reserve.fits(config.host_capacity)
            || !reserve.fits(config.per_target_capacity)
            || reserve.work_units >= config.host_capacity.work_units
            || reserve.work_units >= config.per_target_capacity.work_units
        {
            return Err(ConfigError::RecoveryReserve);
        }
        let mut host = Self::new(config)?;
        host.recovery_reserve = reserve;
        Ok(Arc::new(host))
    }

    /// Opt-in trusted startup mode. All execution and recovery admission is
    /// closed until the entire declared inventory has been restored. The
    /// owner must independently establish the complete expected store list
    /// and rollback protection; this constructor cannot prove either.
    #[cfg(unix)]
    pub fn shared_for_resource_restore(
        config: AdmissionConfig,
        reserve: Resources,
        scopes: Vec<[u8; 32]>,
    ) -> Result<Arc<Self>, ConfigError> {
        if scopes.is_empty() || scopes.len() > config.max_entries || scopes.contains(&[0; 32]) {
            return Err(ConfigError::ResourceInventory);
        }
        let n = scopes.len();
        let expected: BTreeSet<_> = scopes.into_iter().collect();
        if expected.len() != n {
            return Err(ConfigError::ResourceInventory);
        }
        let host = Self::shared_with_recovery_reserve(config, reserve)?;
        host.state
            .lock()
            .map_err(|_| ConfigError::ResourceInventory)?
            .pending_scopes = Some(expected);
        Ok(host)
    }

    /// Startup mode with independently supplied exact snapshot checkpoints.
    /// The owner must independently establish freshness/completeness and
    /// durable retention outside rollback of the stores. Never infer the
    /// expected checkpoint from a snapshot being recovered. This checks
    /// startup only; continuous external checkpoint publication is separate.
    #[cfg(unix)]
    pub fn shared_for_checkpointed_resource_restore(
        config: AdmissionConfig,
        reserve: Resources,
        checkpoints: Vec<crate::resource_intent::StartupCheckpoint>,
    ) -> Result<Arc<Self>, ConfigError> {
        if checkpoints.is_empty() || checkpoints.len() > config.max_entries {
            return Err(ConfigError::ResourceInventory);
        }
        let mut expected = std::collections::BTreeMap::new();
        for checkpoint in checkpoints {
            if !checkpoint.valid()
                || expected
                    .insert(checkpoint.store_scope, checkpoint)
                    .is_some()
            {
                return Err(ConfigError::ResourceInventory);
            }
        }
        let host =
            Self::shared_for_resource_restore(config, reserve, expected.keys().copied().collect())?;
        host.state
            .lock()
            .map_err(|_| ConfigError::ResourceInventory)?
            .pending_checkpoints = Some(expected);
        Ok(host)
    }

    /// Open a complete independently specified startup inventory. The
    /// caller must establish the completeness and freshness of the supplied
    /// versions and retain anchors outside the snapshot rollback domain.
    /// No store is created or adopted here. A failure returns neither a
    /// usable host nor any partial collection of opened stores.
    #[cfg(unix)]
    pub fn restore_protected_startup(
        config: AdmissionConfig,
        reserve: Resources,
        expected: &[ProtectedStartupStore],
        now: Instant,
    ) -> Result<(Arc<Self>, Vec<crate::durable::DurableCore>), AdmissionError> {
        use crate::durable::{resource_anchor::FileResourceAnchor, DurableCore};
        if expected.is_empty()
            || expected.len() > config.max_entries
            || expected.iter().any(|store| store.expected.generation == 0)
        {
            return Err(AdmissionError::BindingMismatch);
        }
        // The existing startup gate checks uniqueness, bounds and checkpoint
        // validity before any store is opened.
        let host = Self::shared_for_checkpointed_resource_restore(
            config,
            reserve,
            expected
                .iter()
                .map(|store| store.expected.checkpoint)
                .collect(),
        )
        .map_err(|_| AdmissionError::InvalidBinding)?;
        let mut stores = Vec::with_capacity(expected.len());
        for entry in expected {
            let mut store = DurableCore::open(&entry.store_dir, entry.expected.checkpoint.local)
                .map_err(|_| AdmissionError::StateUnavailable)?;
            if store
                .resource_startup_checkpoint()
                .map_err(|_| AdmissionError::StateUnavailable)?
                != entry.expected.checkpoint
            {
                return Err(AdmissionError::BindingMismatch);
            }
            let anchor = FileResourceAnchor::open(&store, &entry.anchor_dir)
                .map_err(|_| AdmissionError::StateUnavailable)?;
            store
                .attach_resource_anchor(anchor)
                .map_err(|_| AdmissionError::StateUnavailable)?;
            if store
                .attached_resource_anchor_version()
                .map_err(|_| AdmissionError::StateUnavailable)?
                != entry.expected
            {
                return Err(AdmissionError::BindingMismatch);
            }
            stores.push(store);
        }
        let refs: Vec<_> = stores.iter().collect();
        host.restore_startup_inventory(&refs, now)?;
        Ok((host, stores))
    }

    /// Restore all declared store inventories atomically into an empty host.
    /// No old ticket, Instant or effect authorization is restored. Entries
    /// retain uncertain occupancy until exact recovery; no grants are issued.
    /// Inputs are held by the trusted startup owner during this operation.
    #[cfg(unix)]
    pub fn restore_startup_inventory(
        &self,
        stores: &[&crate::durable::DurableCore],
        now: Instant,
    ) -> Result<(), AdmissionError> {
        let (expected, checkpoints) = {
            let state = self
                .state
                .lock()
                .map_err(|_| AdmissionError::StateUnavailable)?;
            if !state.entries.is_empty() || state.recovery_original.is_some() {
                return Err(AdmissionError::InvalidTransition);
            }
            (
                state
                    .pending_scopes
                    .clone()
                    .ok_or(AdmissionError::InvalidTransition)?,
                state.pending_checkpoints.clone(),
            )
        };
        if stores.len() != expected.len() {
            return Err(AdmissionError::BindingMismatch);
        }
        let mut identities = std::collections::BTreeMap::new();
        let mut originals = BTreeSet::new();
        let mut entries = Vec::with_capacity(self.config.max_entries);
        let mut usage = Usage::default();
        let mut targets = std::collections::BTreeMap::<[u8; 32], Resources>::new();
        let host_limit = self
            .config
            .host_capacity
            .checked_sub(self.recovery_reserve)
            .ok_or(AdmissionError::InvalidDemand)?;
        let target_limit = self
            .config
            .per_target_capacity
            .checked_sub(self.recovery_reserve)
            .ok_or(AdmissionError::InvalidDemand)?;
        for store in stores {
            let (scope, table) = store
                .resource_intent_inventory()
                .map_err(|_| AdmissionError::StateUnavailable)?
                .ok_or(AdmissionError::BindingMismatch)?;
            if let Some(checkpoints) = &checkpoints {
                let actual = store
                    .resource_startup_checkpoint()
                    .map_err(|_| AdmissionError::StateUnavailable)?;
                if checkpoints.get(&scope) != Some(&actual) {
                    return Err(AdmissionError::BindingMismatch);
                }
            }
            let identity = store
                .resource_restore_identity()
                .map_err(|_| AdmissionError::StateUnavailable)?;
            if !expected.contains(&scope)
                || identities.values().any(|v| *v == identity)
                || identities.insert(scope, identity).is_some()
            {
                return Err(AdmissionError::BindingMismatch);
            }
            for intent in table.records() {
                if entries.len() >= self.config.max_entries {
                    return Err(self.busy(BusyReason::EntryCapacity));
                }
                if intent.state != crate::resource_intent::IntentState::Prepared
                    || !originals.insert(intent.original_id)
                {
                    return Err(AdmissionError::Conflict);
                }
                self.validate_demand(&intent.demand)?;
                let target = AuthenticatedTarget::from_authenticated_parts(
                    intent.physical_device,
                    intent.target,
                    intent.session_id,
                    intent.route_id,
                    intent.route_generation,
                )?;
                let original = OriginalOperation::from_authenticated_parts(
                    intent.original_id,
                    intent.payload_digest,
                )?;
                let demand = intent.demand;
                usage
                    .add(&demand)
                    .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
                if !usage.host.fits(host_limit) {
                    return Err(self.busy(BusyReason::HostCapacity));
                }
                if !usage.hub.fits(self.config.hub_capacity) {
                    return Err(self.busy(BusyReason::HubCapacity));
                }
                let target_usage = targets.entry(intent.physical_device).or_default();
                *target_usage = target_usage
                    .checked_add(
                        demand
                            .local
                            .checked_add(demand.hub)
                            .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?,
                    )
                    .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;
                if !target_usage.fits(target_limit) {
                    return Err(self.busy(BusyReason::TargetCapacity));
                }
                let ticket = AdmissionTicket(
                    allocate_ticket(&NEXT_ADMISSION_TICKET)
                        .ok_or_else(|| self.busy(BusyReason::TicketSpaceExhausted))?,
                );
                entries.push(Entry {
                    ticket,
                    binding: WorkBinding::new(target, original, now),
                    demand,
                    lifecycle: Lifecycle::Uncertain,
                    replay_until: now,
                    durable_owner: Some(DurableOwner {
                        store: identity,
                        peer: intent.peer,
                        generation: intent.authority_generation,
                    }),
                    restored_scope: Some(scope),
                });
            }
        }
        if active_targets(&entries).len() > self.config.max_targets {
            return Err(self.busy(BusyReason::TargetLimit));
        }
        if active_sessions(&entries).len() > self.config.max_sessions {
            return Err(self.busy(BusyReason::SessionLimit));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        if state.pending_scopes.as_ref() != Some(&expected)
            || state.pending_checkpoints != checkpoints
            || !state.entries.is_empty()
            || state.recovery_original.is_some()
        {
            return Err(AdmissionError::InvalidTransition);
        }
        state.entries = entries;
        state.restored_stores = Some(identities);
        state.pending_scopes = None;
        state.pending_checkpoints = None;
        Ok(())
    }

    /// Restrict the startup-qualified host to its restored store inventory.
    /// Legacy hosts retain their existing fixture-only behavior.
    #[cfg(unix)]
    pub(crate) fn verify_restored_store(
        &self,
        scope: Option<[u8; 32]>,
        owner: DurableOwner,
    ) -> Result<(), AdmissionError> {
        let state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        if state.pending_scopes.is_some() {
            return Err(AdmissionError::StateUnavailable);
        }
        if let Some(stores) = &state.restored_stores {
            if scope.and_then(|s| stores.get(&s)).copied() != Some(owner.store) {
                return Err(AdmissionError::BindingMismatch);
            }
        }
        Ok(())
    }

    /// Run exactly one bounded synchronous local recovery query. The trusted
    /// caller must supply the authoritative original and current authenticated
    /// route, enforce the transport/query deadline and finish all owned work
    /// before returning. The callback must be read-only with respect to the
    /// original effect and must not spawn detached work or forward traffic.
    /// No query result authorizes replay or releases an uncertain original.
    pub fn run_recovery_query<T>(
        &self,
        query: &RecoveryQuery,
        read_only: impl FnOnce() -> T,
    ) -> Result<T, AdmissionError> {
        if self.recovery_reserve.is_zero() {
            return Err(AdmissionError::InvalidTransition);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        #[cfg(unix)]
        if state.pending_scopes.is_some() {
            return Err(AdmissionError::StateUnavailable);
        }
        let now = Instant::now();
        if now >= query.deadline {
            return Err(AdmissionError::DeadlineExceeded);
        }
        if query.deadline
            > now
                .checked_add(self.config.max_operation_lifetime)
                .ok_or(AdmissionError::ClockRange)?
        {
            return Err(AdmissionError::InvalidDeadline);
        }
        Self::expire_evidence(&mut state, now);
        let (host_capacity, hub_capacity) = self
            .total_capacity(&state, now)
            .ok_or(AdmissionError::TelemetryRequired)?;
        if state.recovery_original.is_some() {
            return Err(self.busy(BusyReason::RecoveryCapacity));
        }
        if let Some(entry) = state
            .entries
            .iter()
            .find(|e| e.binding.original.id == query.original_id)
        {
            if entry.binding.target.stable_key() != query.target.stable_key() {
                return Err(AdmissionError::BindingMismatch);
            }
            if matches!(
                entry.lifecycle,
                Lifecycle::Reserved | Lifecycle::EffectStarted
            ) {
                return Err(self.busy(BusyReason::RecoveryCapacity));
            }
        }
        let mut usage = Usage::default();
        let mut target_usage = Resources::default();
        for entry in state.entries.iter().filter(|e| e.lifecycle.is_active()) {
            usage
                .add(&entry.demand)
                .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
            if entry.binding.target.physical_device == query.target.physical_device {
                target_usage = target_usage
                    .checked_add(
                        entry
                            .demand
                            .local
                            .checked_add(entry.demand.hub)
                            .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?,
                    )
                    .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;
            }
        }
        let host_after = usage
            .host
            .checked_add(self.recovery_reserve)
            .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
        let target_after = target_usage
            .checked_add(self.recovery_reserve)
            .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;
        if !host_after.fits(host_capacity) {
            return Err(self.busy(BusyReason::HostCapacity));
        }
        if !usage.hub.fits(hub_capacity) {
            return Err(self.busy(BusyReason::HubCapacity));
        }
        if !target_after.fits(self.config.per_target_capacity) {
            return Err(self.busy(BusyReason::TargetCapacity));
        }
        state.recovery_original = Some(query.clone());
        let slot = LocalRecoverySlot { host: self };
        drop(state);
        let result = read_only();
        drop(slot);
        Ok(result)
    }

    /// Install the host's calibrated pressure limits once, before the first sample.
    /// The policy applies to every caller sharing this ledger. It can only reduce
    /// the supplied total host and forwarding capacities. Both measured CPU and
    /// normalized load must then be fresh, even on capability-qualified hosts.
    /// Without this policy the existing limits still apply. Fresh capacity below
    /// the recovery reserve reports a busy host even without pressure limits.
    pub fn install_pressure_limits(
        &self,
        limits: HostPressureLimits,
    ) -> Result<(), AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        if state.pressure.is_some() || state.telemetry_generation.is_some() {
            return Err(AdmissionError::InvalidTransition);
        }
        state.pressure = Some(PressureGate::new(limits));
        Ok(())
    }

    pub fn update_telemetry(
        &self,
        mut sample: TelemetrySample,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;

        if let Some(previous) = state.telemetry_generation {
            if sample.generation <= previous {
                return Err(AdmissionError::StaleTelemetry);
            }
        }
        state.telemetry_generation = Some(sample.generation);

        match sample.validity {
            TelemetryValidity::Unknown | TelemetryValidity::Stale => {
                // Unknown is absence of evidence, not measured zero capacity.
                state.evidence = None;
                Ok(())
            }
            TelemetryValidity::CapabilityQualified
                if self.config.telemetry_policy == TelemetryPolicy::Required =>
            {
                state.evidence = None;
                Err(AdmissionError::TelemetryRequired)
            }
            TelemetryValidity::Valid | TelemetryValidity::CapabilityQualified => {
                let expires_at = match sample.valid_until {
                    Some(expires_at) if expires_at > now => expires_at,
                    _ => {
                        state.evidence = None;
                        return Err(AdmissionError::StaleTelemetry);
                    }
                };
                // A gap ends continuity even if no consumer queried the expired
                // sample. A delayed or repeated generation was rejected above.
                Self::expire_evidence(&mut state, now);
                let gap = state.evidence.is_none();
                if let Some(gate) = state.pressure.as_mut() {
                    if gap {
                        gate.reset();
                    }
                    if !gate.apply(&mut sample) {
                        state.evidence = None;
                        return Err(AdmissionError::TelemetryRequired);
                    }
                }
                state.evidence = Some(Evidence {
                    qualification: sample.validity,
                    host: sample.calibrated_host,
                    hub: sample.calibrated_hub,
                    measured_cpu: sample.measured_cpu,
                    normalized_load: sample.normalized_load,
                    expires_at,
                });
                Ok(())
            }
        }
    }

    pub fn telemetry_status(&self, now: Instant) -> Result<TelemetryStatus, AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        Self::expire_evidence(&mut state, now);
        Ok(match state.evidence {
            Some(evidence) => TelemetryStatus {
                generation: state.telemetry_generation,
                usable: true,
                qualification: Some(evidence.qualification),
                measured_cpu: evidence.measured_cpu,
                normalized_load: evidence.normalized_load,
            },
            None => TelemetryStatus {
                generation: state.telemetry_generation,
                usable: false,
                qualification: None,
                measured_cpu: None,
                normalized_load: None,
            },
        })
    }

    pub fn snapshot(&self) -> Result<AdmissionSnapshot, AdmissionError> {
        let state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        Ok(AdmissionSnapshot {
            entries: state.entries.len(),
            active: state
                .entries
                .iter()
                .filter(|entry| entry.lifecycle.is_active())
                .count(),
            uncertain: state
                .entries
                .iter()
                .filter(|entry| entry.lifecycle == Lifecycle::Uncertain)
                .count(),
            active_sessions: active_sessions(&state.entries).len(),
            telemetry_generation: state.telemetry_generation,
        })
    }

    /// Atomically checks duplicate/conflict state, target exclusion, per-target
    /// capacity, aggregate local+hub host capacity, hub-flow capacity, and all
    /// bounded-state limits before reserving.
    pub fn try_admit(
        self: &Arc<Self>,
        binding: WorkBinding,
        demand: WorkDemand,
        now: Instant,
    ) -> Result<Admission, AdmissionError> {
        self.validate_demand(&demand)?;

        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        #[cfg(unix)]
        if state.pending_scopes.is_some() {
            return Err(AdmissionError::StateUnavailable);
        }
        Self::expire_evidence(&mut state, now);
        Self::purge_expired_settled(&mut state, now);

        match self.reserve_locked(&mut state, &binding, demand, now)? {
            Reservation::New(ticket) => Ok(Admission::Admitted(self.grant(ticket, binding))),
            Reservation::Duplicate(notice) => Ok(Admission::Duplicate(notice)),
        }
    }

    // Caller validates demand, expires evidence and purges old entries once before
    // starting a batch. This function may only append to the ledger on success.
    fn reserve_locked(
        &self,
        state: &mut State,
        binding: &WorkBinding,
        demand: WorkDemand,
        now: Instant,
    ) -> Result<Reservation, AdmissionError> {
        // Duplicate/conflict detection precedes capacity and telemetry checks:
        // coalescing creates no new load, while reconnect/alias cannot create a
        // second reservation for the same original.
        if let Some(existing) = state
            .entries
            .iter()
            .find(|entry| entry.binding.original.id == binding.original.id)
        {
            if existing.binding.target.stable_key() != binding.target.stable_key()
                || existing.binding.original != binding.original
                || existing.demand != demand
            {
                return Err(AdmissionError::Conflict);
            }
            return Ok(Reservation::Duplicate(DuplicateNotice {
                ticket: existing.ticket,
                state: existing.lifecycle.duplicate_state(),
            }));
        }

        if now >= binding.deadline {
            return Err(AdmissionError::DeadlineExceeded);
        }
        let latest_deadline = now
            .checked_add(self.config.max_operation_lifetime)
            .ok_or(AdmissionError::ClockRange)?;
        if binding.deadline > latest_deadline {
            return Err(AdmissionError::InvalidDeadline);
        }

        let (host_capacity, hub_capacity) = self.current_capacity(state, now)?;

        if state.entries.len() >= self.config.max_entries {
            return Err(self.busy(BusyReason::EntryCapacity));
        }

        if state
            .recovery_original
            .as_ref()
            .is_some_and(|q| q.original_id == binding.original.id)
        {
            return Err(self.busy(BusyReason::RecoveryCapacity));
        }
        let stable_target = binding.target.stable_key();
        let targets = active_targets(&state.entries);
        if !targets.contains(&stable_target) && targets.len() >= self.config.max_targets {
            return Err(self.busy(BusyReason::TargetLimit));
        }

        let session_key = SessionKey {
            target: stable_target,
            session_id: binding.target.session_id,
        };
        let sessions = active_sessions(&state.entries);
        if !sessions.contains(&session_key) && sessions.len() >= self.config.max_sessions {
            return Err(self.busy(BusyReason::SessionLimit));
        }

        for entry in state
            .entries
            .iter()
            .filter(|entry| entry.lifecycle.is_active())
        {
            if entry.binding.target.physical_device != stable_target.physical_device {
                continue;
            }

            if production::exclusive(entry.demand.class) || production::exclusive(demand.class) {
                return Err(self.busy(BusyReason::ResourceClassBusy));
            }
            let old_class = entry.demand.class;
            let new_class = demand.class;

            if new_class.mode == WorkMode::Expensive && old_class.mode == WorkMode::Expensive {
                return Err(self.busy(BusyReason::TargetExpensiveBusy));
            }

            if old_class.id == new_class.id
                && (old_class.mode != WorkMode::Ordinary || new_class.mode != WorkMode::Ordinary)
            {
                return Err(self.busy(BusyReason::ResourceClassBusy));
            }
        }

        let mut usage = Usage::default();
        let mut target_usage = Resources::default();

        for entry in state
            .entries
            .iter()
            .filter(|entry| entry.lifecycle.is_active())
        {
            usage
                .add(&entry.demand)
                .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;

            if entry.binding.target.physical_device == stable_target.physical_device {
                let cost = entry
                    .demand
                    .local
                    .checked_add(entry.demand.hub)
                    .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;
                target_usage = target_usage
                    .checked_add(cost)
                    .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;
            }
        }

        let new_host_cost = demand
            .local
            .checked_add(demand.hub)
            .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
        let projected_host = usage
            .host
            .checked_add(new_host_cost)
            .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
        let projected_hub = usage
            .hub
            .checked_add(demand.hub)
            .ok_or_else(|| self.busy(BusyReason::HubCapacity))?;
        let projected_target = target_usage
            .checked_add(new_host_cost)
            .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;

        if !projected_host.fits(host_capacity) {
            return Err(self.busy(BusyReason::HostCapacity));
        }
        if !projected_hub.fits(hub_capacity) {
            return Err(self.busy(BusyReason::HubCapacity));
        }
        let execute_target_capacity = self
            .config
            .per_target_capacity
            .checked_sub(self.recovery_reserve)
            .ok_or_else(|| self.busy(BusyReason::TargetCapacity))?;
        if !projected_target.fits(execute_target_capacity) {
            return Err(self.busy(BusyReason::TargetCapacity));
        }

        let replay_until = now
            .checked_add(self.config.replay_retention)
            .ok_or(AdmissionError::ClockRange)?;
        let ticket = AdmissionTicket(
            allocate_ticket(&NEXT_ADMISSION_TICKET)
                .ok_or_else(|| self.busy(BusyReason::TicketSpaceExhausted))?,
        );
        state.entries.push(Entry {
            ticket,
            binding: binding.clone(),
            demand,
            lifecycle: Lifecycle::Reserved,
            replay_until,
            #[cfg(unix)]
            durable_owner: None,
            #[cfg(unix)]
            restored_scope: None,
        });

        Ok(Reservation::New(ticket))
    }

    fn grant(self: &Arc<Self>, ticket: AdmissionTicket, binding: WorkBinding) -> AdmissionGrant {
        AdmissionGrant {
            host: Arc::clone(self),
            ticket,
            binding: Box::new(binding),
            phase: GrantPhase::Reserved,
            armed: true,
        }
    }

    /// Record the revalidated paired store owner at the actual execution
    /// boundary. An effect-started entry may acquire this binding only once.
    #[cfg(unix)]
    pub(crate) fn bind_durable_owner(
        &self,
        binding: &WorkBinding,
        owner: DurableOwner,
    ) -> Result<(), AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        let entry = state
            .entries
            .iter_mut()
            .find(|e| e.binding.original.id == binding.original.id)
            .ok_or(AdmissionError::TicketNotFound)?;
        if &entry.binding != binding {
            return Err(AdmissionError::BindingMismatch);
        }
        if entry.lifecycle != Lifecycle::EffectStarted || entry.durable_owner.is_some() {
            return Err(AdmissionError::InvalidTransition);
        }
        entry.durable_owner = Some(owner);
        Ok(())
    }

    /// Check that persisted metadata belongs to the exact live uncertain
    /// reservation before any durable recovery cleanup. No state is released.
    #[cfg(unix)]
    pub(crate) fn recovery_matches_intent(
        &self,
        query: &RecoveryQuery,
        evidence: &DurableRecoveryEvidence,
        intent: &crate::resource_intent::ResourceIntent,
        now: Instant,
    ) -> Result<bool, AdmissionError> {
        let state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        if state.recovery_original.as_ref() != Some(query)
            || now >= query.deadline
            || evidence.original_id != query.original_id
            || evidence.owner.peer != query.peer
            || evidence.target != query.target.target
        {
            return Err(AdmissionError::BindingMismatch);
        }
        Ok(state.entries.iter().any(|entry| {
            entry.binding.original.id == query.original_id
                && entry.lifecycle == Lifecycle::Uncertain
                && entry.binding.target.stable_key() == query.target.stable_key()
                && entry.binding.original.payload_digest == evidence.payload_digest
                && entry.durable_owner == Some(evidence.owner)
                && entry
                    .restored_scope
                    .is_none_or(|scope| scope == intent.store_scope)
                && entry
                    .binding
                    .durable_intent(evidence.owner, intent.store_scope, entry.demand)
                    == *intent
        }))
    }

    /// Accept evidence only during the exact synchronous recovery slot.
    /// A different store, payload, authority generation, or device never
    /// releases the original. A committed durable response is not replay.
    #[cfg(unix)]
    pub(crate) fn settle_durable_recovery(
        &self,
        query: &RecoveryQuery,
        evidence: &DurableRecoveryEvidence,
        now: Instant,
    ) -> Result<bool, AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        if state.recovery_original.as_ref() != Some(query)
            || now >= query.deadline
            || evidence.original_id != query.original_id
            || evidence.owner.peer != query.peer
            || evidence.target != query.target.target
        {
            return Err(AdmissionError::BindingMismatch);
        }
        let Some(entry) = state
            .entries
            .iter_mut()
            .find(|e| e.binding.original.id == query.original_id)
        else {
            return Ok(false);
        };
        if entry.lifecycle != Lifecycle::Uncertain
            || entry.binding.target.stable_key() != query.target.stable_key()
            || entry.binding.original.payload_digest != evidence.payload_digest
            || entry.durable_owner != Some(evidence.owner)
        {
            return Ok(false);
        }
        entry.lifecycle = Lifecycle::Settled(Settlement::Recovered);
        Self::extend_replay(entry, now, self.config.replay_retention);
        Ok(true)
    }

    pub fn resolve_uncertain(
        &self,
        ticket: AdmissionTicket,
        binding: &WorkBinding,
        resolution: UncertainResolution,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        let entry = state
            .entries
            .iter_mut()
            .find(|entry| entry.ticket == ticket)
            .ok_or(AdmissionError::TicketNotFound)?;

        if &entry.binding != binding {
            return Err(AdmissionError::BindingMismatch);
        }
        if entry.lifecycle != Lifecycle::Uncertain {
            return Err(AdmissionError::InvalidTransition);
        }

        #[cfg(unix)]
        if entry.restored_scope.is_some() {
            return Err(AdmissionError::InvalidTransition);
        }
        let settlement = match resolution {
            UncertainResolution::RecoveredAndSettled => Settlement::Recovered,
            UncertainResolution::ConfirmedNoEffect => Settlement::NoEffect,
        };
        entry.lifecycle = Lifecycle::Settled(settlement);
        Self::extend_replay(entry, now, self.config.replay_retention);
        Ok(())
    }

    /// Read-only recovery lookup for the exact operation and full target binding.
    /// A receipt does not authorize replay or constitute settlement evidence.
    pub fn uncertain_receipt(
        &self,
        target: &AuthenticatedTarget,
        original: &OriginalOperation,
    ) -> Result<UncertainReceipt, AdmissionError> {
        let state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        let entry = state
            .entries
            .iter()
            .find(|entry| entry.binding.original.id == original.id)
            .ok_or(AdmissionError::TicketNotFound)?;
        if &entry.binding.target != target || &entry.binding.original != original {
            return Err(AdmissionError::BindingMismatch);
        }
        if entry.lifecycle != Lifecycle::Uncertain {
            return Err(AdmissionError::InvalidTransition);
        }
        Ok(UncertainReceipt {
            ticket: entry.ticket,
            binding: entry.binding.clone(),
        })
    }

    pub fn resolve_receipt(
        &self,
        receipt: &UncertainReceipt,
        resolution: UncertainResolution,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        self.resolve_uncertain(receipt.ticket, &receipt.binding, resolution, now)
    }

    fn validate_demand(&self, demand: &WorkDemand) -> Result<(), AdmissionError> {
        if demand.local.is_zero() && demand.hub.is_zero() {
            return Err(AdmissionError::InvalidDemand);
        }

        let expensive = demand
            .local
            .expensive_ops
            .checked_add(demand.hub.expensive_ops)
            .ok_or(AdmissionError::InvalidDemand)?;

        let valid = match demand.class.mode {
            WorkMode::Ordinary | WorkMode::Exclusive => expensive == 0,
            WorkMode::Expensive => expensive == 1,
        };

        if valid {
            Ok(())
        } else {
            Err(AdmissionError::InvalidDemand)
        }
    }

    fn busy(&self, reason: BusyReason) -> AdmissionError {
        AdmissionError::Busy(Busy {
            reason,
            retry_after: self.config.busy_retry_after,
            max_retry_after: self.config.max_retry_after,
        })
    }

    fn current_capacity(
        &self,
        state: &State,
        now: Instant,
    ) -> Result<(Resources, Resources), AdmissionError> {
        let (host, hub) = self
            .total_capacity(state, now)
            .ok_or(AdmissionError::TelemetryRequired)?;
        // Fresh evidence may be too small for even the recovery reserve.
        // Require every dimension before offering any capacity to normal work.
        let available = host
            .checked_sub(self.recovery_reserve)
            .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
        Ok((available, hub))
    }

    fn total_capacity(&self, state: &State, now: Instant) -> Option<(Resources, Resources)> {
        let evidence = state.evidence?;
        if evidence.expires_at <= now {
            return None;
        }
        Some((
            evidence.host.min(self.config.host_capacity),
            evidence.hub.min(self.config.hub_capacity),
        ))
    }

    fn expire_evidence(state: &mut State, now: Instant) {
        if state
            .evidence
            .is_some_and(|evidence| evidence.expires_at <= now)
        {
            state.evidence = None;
        }
    }

    fn purge_expired_settled(state: &mut State, now: Instant) {
        state
            .entries
            .retain(|entry| entry.lifecycle.is_active() || entry.replay_until > now);
    }

    fn extend_replay(entry: &mut Entry, now: Instant, retention: Duration) {
        if let Some(replay_until) = now.checked_add(retention) {
            if replay_until > entry.replay_until {
                entry.replay_until = replay_until;
            }
        }
    }

    /// Trusted execution owner verifies the exact shared budget and classified
    /// demand, as well as the independently reconstructed authenticated binding.
    pub fn begin_bound_effect(
        &self,
        grant: &mut AdmissionGrant,
        expected: &WorkBinding,
        demand: WorkDemand,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        if !std::ptr::eq(self, grant.host.as_ref()) || grant.binding.as_ref() != expected {
            return Err(AdmissionError::BindingMismatch);
        }
        if grant.phase != GrantPhase::Reserved {
            return Err(AdmissionError::InvalidTransition);
        }
        self.begin_effect_grant(grant.ticket, expected, Some(demand), now)?;
        grant.phase = GrantPhase::EffectStarted;
        Ok(())
    }

    fn begin_effect_grant(
        &self,
        ticket: AdmissionTicket,
        binding: &WorkBinding,
        expected_demand: Option<WorkDemand>,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        if now >= binding.deadline {
            return Err(AdmissionError::DeadlineExceeded);
        }

        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        Self::expire_evidence(&mut state, now);

        let (host_capacity, hub_capacity) = self.current_capacity(&state, now)?;

        // Reservation remains owned, but current evidence must still cover all
        // admitted aggregate demand before this effect may start.
        let mut usage = Usage::default();
        for entry in state
            .entries
            .iter()
            .filter(|entry| entry.lifecycle.is_active())
        {
            usage
                .add(&entry.demand)
                .ok_or_else(|| self.busy(BusyReason::HostCapacity))?;
        }
        if !usage.host.fits(host_capacity) {
            return Err(self.busy(BusyReason::HostCapacity));
        }
        if !usage.hub.fits(hub_capacity) {
            return Err(self.busy(BusyReason::HubCapacity));
        }

        let entry = state
            .entries
            .iter_mut()
            .find(|entry| entry.ticket == ticket)
            .ok_or(AdmissionError::TicketNotFound)?;

        if &entry.binding != binding {
            return Err(AdmissionError::BindingMismatch);
        }
        if expected_demand.is_some_and(|demand| entry.demand != demand) {
            return Err(AdmissionError::BindingMismatch);
        }
        if entry.lifecycle != Lifecycle::Reserved {
            return Err(AdmissionError::InvalidTransition);
        }

        entry.lifecycle = Lifecycle::EffectStarted;
        Ok(())
    }

    fn settle_grant(
        &self,
        ticket: AdmissionTicket,
        binding: &WorkBinding,
        phase: GrantPhase,
        settlement: Settlement,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        let entry = state
            .entries
            .iter_mut()
            .find(|entry| entry.ticket == ticket)
            .ok_or(AdmissionError::TicketNotFound)?;

        if &entry.binding != binding {
            return Err(AdmissionError::BindingMismatch);
        }

        let settled = match (phase, entry.lifecycle, settlement) {
            (GrantPhase::Reserved, Lifecycle::Reserved, Settlement::NotStarted) => {
                Settlement::NotStarted
            }
            (GrantPhase::Reserved, Lifecycle::Reserved, Settlement::NoEffect) => {
                Settlement::NoEffect
            }
            (GrantPhase::EffectStarted, Lifecycle::EffectStarted, Settlement::Completed) => {
                Settlement::Completed
            }
            (GrantPhase::EffectStarted, Lifecycle::EffectStarted, Settlement::NoEffect) => {
                Settlement::NoEffect
            }
            _ => return Err(AdmissionError::InvalidTransition),
        };

        entry.lifecycle = Lifecycle::Settled(settled);
        Self::extend_replay(entry, now, self.config.replay_retention);
        Ok(())
    }

    fn retain_uncertain_grant(
        &self,
        ticket: AdmissionTicket,
        binding: &WorkBinding,
        phase: GrantPhase,
    ) -> Result<UncertainReceipt, AdmissionError> {
        if phase != GrantPhase::EffectStarted {
            return Err(AdmissionError::InvalidTransition);
        }

        let mut state = self
            .state
            .lock()
            .map_err(|_| AdmissionError::StateUnavailable)?;
        let entry = state
            .entries
            .iter_mut()
            .find(|entry| entry.ticket == ticket)
            .ok_or(AdmissionError::TicketNotFound)?;

        if &entry.binding != binding {
            return Err(AdmissionError::BindingMismatch);
        }
        if entry.lifecycle != Lifecycle::EffectStarted {
            return Err(AdmissionError::InvalidTransition);
        }

        entry.lifecycle = Lifecycle::Uncertain;
        Ok(UncertainReceipt {
            ticket,
            binding: binding.clone(),
        })
    }

    fn drop_grant(&self, ticket: AdmissionTicket, binding: &WorkBinding, _phase: GrantPhase) {
        // Conservative by construction: drop is not settlement. Even a grant
        // believed to be pre-effect may own queued/adapter work, so retain it.
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(entry) = state
            .entries
            .iter_mut()
            .find(|entry| entry.ticket == ticket)
        {
            if &entry.binding == binding
                && matches!(
                    entry.lifecycle,
                    Lifecycle::Reserved | Lifecycle::EffectStarted
                )
            {
                entry.lifecycle = Lifecycle::Uncertain;
            }
        }
    }
}

fn active_targets(entries: &[Entry]) -> BTreeSet<StableTarget> {
    entries
        .iter()
        .filter(|entry| entry.lifecycle.is_active())
        .map(|entry| entry.binding.target.stable_key())
        .collect()
}

fn active_sessions(entries: &[Entry]) -> BTreeSet<SessionKey> {
    entries
        .iter()
        .filter(|entry| entry.lifecycle.is_active())
        .map(|entry| SessionKey {
            target: entry.binding.target.stable_key(),
            session_id: entry.binding.target.session_id,
        })
        .collect()
}

#[must_use = "settle explicitly or retain as uncertain; dropping retains ownership"]
pub struct AdmissionGrant {
    host: Arc<HostAdmission>,
    ticket: AdmissionTicket,
    binding: Box<WorkBinding>,
    phase: GrantPhase,
    armed: bool,
}

impl AdmissionGrant {
    pub fn ticket(&self) -> AdmissionTicket {
        self.ticket
    }

    pub fn binding(&self) -> &WorkBinding {
        &self.binding
    }

    /// Binds the final effect to the entire expected authenticated operation.
    /// The expected binding must be independently constructed by the trusted
    /// execution owner, never copied from an untrusted grant.
    pub fn begin_bound_effect(
        &mut self,
        expected: &WorkBinding,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        if self.binding.as_ref() != expected {
            return Err(AdmissionError::BindingMismatch);
        }
        self.begin_effect(now)
    }

    /// Rechecks current aggregate headroom immediately before the effect.
    /// Authorization, replay, route validity, and deadline checks remain the
    /// caller's responsibility and must not be bypassed by this call.
    pub fn begin_effect(&mut self, now: Instant) -> Result<(), AdmissionError> {
        if self.phase != GrantPhase::Reserved {
            return Err(AdmissionError::InvalidTransition);
        }
        self.host
            .begin_effect_grant(self.ticket, &self.binding, None, now)?;
        self.phase = GrantPhase::EffectStarted;
        Ok(())
    }

    /// `Completed` is valid only after `begin_effect`. `NotStarted`/`NoEffect`
    /// are explicit settlements; guard drop is not a substitute.
    pub fn settle(mut self, settlement: Settlement, now: Instant) -> Result<(), AdmissionError> {
        let result =
            self.host
                .settle_grant(self.ticket, &self.binding, self.phase, settlement, now);
        if result.is_ok() {
            self.armed = false;
        }
        result
    }

    pub fn retain_uncertain(mut self) -> Result<UncertainReceipt, AdmissionError> {
        let receipt = self
            .host
            .retain_uncertain_grant(self.ticket, &self.binding, self.phase)?;
        self.armed = false;
        Ok(receipt)
    }
}

impl Drop for AdmissionGrant {
    fn drop(&mut self) {
        if self.armed {
            self.host.drop_grant(self.ticket, &self.binding, self.phase);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(work_units: u64, buffered_bytes: u64, expensive_ops: u64) -> Resources {
        Resources {
            work_units,
            buffered_bytes,
            expensive_ops,
        }
    }

    #[test]
    fn dropped_uncertain_grant_can_be_recovered_by_exact_operation_and_target() {
        let (h, now) = setup_with(test_config());
        let b = binding(1, 1, 3, 4);
        let mut g = admitted(h.try_admit(b.clone(), expensive(1), now));
        let ticket = g.ticket();
        assert!(matches!(
            h.uncertain_receipt(&b.target, &b.original),
            Err(AdmissionError::InvalidTransition)
        ));
        g.begin_effect(now).unwrap();
        drop(g);
        let mut wrong = b.clone();
        wrong.target.route_id[31] ^= 1;
        assert!(matches!(
            h.uncertain_receipt(&wrong.target, &b.original),
            Err(AdmissionError::BindingMismatch)
        ));
        wrong = b.clone();
        wrong.original.payload_digest[31] ^= 1;
        assert!(matches!(
            h.uncertain_receipt(&b.target, &wrong.original),
            Err(AdmissionError::BindingMismatch)
        ));
        let receipt = h.uncertain_receipt(&b.target, &b.original).unwrap();
        assert_eq!(receipt.ticket(), ticket);
        assert_eq!(receipt.binding(), &b);
        assert_eq!(h.snapshot().unwrap().uncertain, 1);
        h.resolve_receipt(&receipt, UncertainResolution::RecoveredAndSettled, now)
            .unwrap();
        assert!(matches!(
            h.uncertain_receipt(&b.target, &b.original),
            Err(AdmissionError::InvalidTransition)
        ));
        assert_eq!(h.snapshot().unwrap().active, 0);
    }

    fn test_config() -> AdmissionConfig {
        AdmissionConfig {
            max_entries: 8,
            max_targets: 4,
            max_sessions: 8,
            per_target_capacity: r(4, 4096, 2),
            host_capacity: r(4, 4096, 2),
            hub_capacity: r(2, 2048, 1),
            telemetry_policy: TelemetryPolicy::Required,
            replay_retention: Duration::from_secs(30),
            max_operation_lifetime: Duration::from_secs(60),
            busy_retry_after: Duration::from_millis(10),
            max_retry_after: Duration::from_millis(80),
        }
    }

    fn binding(device: u8, session: u64, original: u8, payload: u8) -> WorkBinding {
        let target = AuthenticatedTarget::from_authenticated_parts(
            [device; 32],
            [device.wrapping_add(1); 32],
            {
                let mut id = [0; 32];
                id[..8].copy_from_slice(&session.to_be_bytes());
                id
            },
            [7; 32],
            1,
        )
        .unwrap();
        let original =
            OriginalOperation::from_authenticated_parts([original; 16], [payload; 32]).unwrap();
        WorkBinding::new(target, original, Instant::now() + Duration::from_secs(30))
    }

    fn ordinary(work: u64) -> WorkDemand {
        WorkDemand {
            local: r(work, work * 64, 0),
            hub: Resources::default(),
            class: WorkClass {
                id: 1,
                mode: WorkMode::Ordinary,
            },
        }
    }

    fn expensive(work: u64) -> WorkDemand {
        WorkDemand {
            local: r(work, work * 64, 1),
            hub: Resources::default(),
            class: WorkClass {
                id: 2,
                mode: WorkMode::Expensive,
            },
        }
    }

    fn valid_sample(
        now: Instant,
        generation: u64,
        host: Resources,
        hub: Resources,
    ) -> TelemetrySample {
        TelemetrySample::calibrated(
            generation,
            now + Duration::from_secs(120),
            host,
            hub,
            MeasuredCpu::from_per_mille(125),
            Some(NormalizedLoadPerCore::from_milli_per_core(1_250)),
        )
    }

    fn setup_with(config: AdmissionConfig) -> (Arc<HostAdmission>, Instant) {
        let now = Instant::now();
        let host = HostAdmission::shared(config.clone()).unwrap();
        host.update_telemetry(
            valid_sample(now, 1, config.host_capacity, config.hub_capacity),
            now,
        )
        .unwrap();
        (host, now)
    }

    fn admitted(result: Result<Admission, AdmissionError>) -> AdmissionGrant {
        match result {
            Ok(Admission::Admitted(grant)) => grant,
            _ => panic!("expected admitted grant"),
        }
    }

    #[test]
    fn unknown_telemetry_fails_closed_and_is_not_measured_zero() {
        let host = HostAdmission::shared(test_config()).unwrap();
        let now = Instant::now();

        let status = host.telemetry_status(now).unwrap();
        assert!(!status.usable);
        assert_eq!(status.generation, None);
        assert!(matches!(
            host.try_admit(binding(1, 1, 1, 1), ordinary(1), now),
            Err(AdmissionError::TelemetryRequired)
        ));

        host.update_telemetry(TelemetrySample::unknown(1), now)
            .unwrap();
        let status = host.telemetry_status(now).unwrap();
        assert_eq!(status.generation, Some(1));
        assert!(!status.usable);
        assert_eq!(status.measured_cpu, None);
        assert_eq!(status.normalized_load, None);
        assert!(matches!(
            host.try_admit(binding(1, 1, 1, 1), ordinary(1), now),
            Err(AdmissionError::TelemetryRequired)
        ));
    }

    #[test]
    fn distinct_targets_are_concurrent_within_aggregate_capacity() {
        let mut config = test_config();
        config.host_capacity = r(2, 4096, 2);
        config.per_target_capacity = r(2, 4096, 2);
        config.hub_capacity = Resources::default();
        let (host, now) = setup_with(config);

        let first = admitted(host.try_admit(binding(1, 1, 1, 1), ordinary(1), now));
        let second = admitted(host.try_admit(binding(2, 1, 2, 2), ordinary(1), now));
        assert_eq!(host.snapshot().unwrap().active, 2);

        assert!(matches!(
            host.try_admit(binding(3, 1, 3, 3), ordinary(1), now),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            }))
        ));

        first.settle(Settlement::NotStarted, now).unwrap();
        let _third = admitted(host.try_admit(binding(3, 1, 3, 3), ordinary(1), now));
        assert_eq!(host.snapshot().unwrap().active, 2);
        drop(second);
    }

    #[test]
    fn reconnect_cannot_bypass_expensive_exclusion_or_duplicate_identity() {
        let mut config = test_config();
        config.host_capacity = r(4, 4096, 2);
        config.per_target_capacity = r(2, 4096, 1);
        config.hub_capacity = Resources::default();
        let (host, now) = setup_with(config);

        let _first = admitted(host.try_admit(binding(1, 1, 1, 1), expensive(1), now));

        assert!(matches!(
            host.try_admit(binding(1, 2, 2, 2), expensive(1), now),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::TargetExpensiveBusy,
                ..
            }))
        ));

        assert!(matches!(
            host.try_admit(binding(1, 2, 1, 1), expensive(1), now),
            Ok(Admission::Duplicate(DuplicateNotice {
                state: DuplicateState::Reserved,
                ..
            }))
        ));

        assert!(matches!(
            host.try_admit(binding(1, 1, 1, 99), expensive(1), now),
            Err(AdmissionError::Conflict)
        ));
        assert_eq!(host.snapshot().unwrap().entries, 1);
    }

    #[test]
    fn host_and_hub_budgets_include_local_and_forwarded_demand() {
        let mut config = test_config();
        config.host_capacity = r(4, 8192, 0);
        config.per_target_capacity = r(4, 8192, 0);
        config.hub_capacity = r(1, 4096, 0);
        let (host, now) = setup_with(config);

        let relayed = WorkDemand {
            local: r(1, 100, 0),
            hub: r(1, 100, 0),
            class: WorkClass {
                id: 9,
                mode: WorkMode::Ordinary,
            },
        };

        let _first = admitted(host.try_admit(binding(1, 1, 1, 1), relayed, now));

        assert!(matches!(
            host.try_admit(binding(2, 1, 2, 2), relayed, now),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HubCapacity,
                ..
            }))
        ));

        // Host usage is local+hub. A separate local-only flow still fits the
        // remaining host envelope without increasing hub-flow usage.
        let _local = admitted(host.try_admit(binding(3, 1, 3, 3), ordinary(1), now));
        assert_eq!(host.snapshot().unwrap().active, 2);
    }

    #[test]
    fn dropping_even_before_effect_retains_bounded_ownership() {
        let mut config = test_config();
        config.host_capacity = r(1, 1024, 1);
        config.per_target_capacity = r(1, 1024, 1);
        config.hub_capacity = Resources::default();
        let (host, now) = setup_with(config);

        let grant = admitted(host.try_admit(binding(1, 1, 1, 1), ordinary(1), now));
        let ticket = grant.ticket();
        let original_binding = grant.binding().clone();
        drop(grant);

        let snapshot = host.snapshot().unwrap();
        assert_eq!(snapshot.active, 1);
        assert_eq!(snapshot.uncertain, 1);
        assert!(matches!(
            host.try_admit(binding(2, 1, 2, 2), ordinary(1), now),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            }))
        ));

        host.resolve_uncertain(
            ticket,
            &original_binding,
            UncertainResolution::ConfirmedNoEffect,
            now + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(host.snapshot().unwrap().active, 0);
    }

    #[test]
    fn effect_drop_is_uncertain_and_never_auto_replayed() {
        let mut config = test_config();
        config.host_capacity = r(1, 1024, 1);
        config.per_target_capacity = r(1, 1024, 1);
        config.hub_capacity = Resources::default();
        let (host, now) = setup_with(config);

        let mut grant = admitted(host.try_admit(binding(1, 1, 1, 1), expensive(1), now));
        let ticket = grant.ticket();
        let original_binding = grant.binding().clone();
        grant.begin_effect(now).unwrap();
        drop(grant);

        assert_eq!(host.snapshot().unwrap().uncertain, 1);
        assert!(matches!(
            host.try_admit(binding(2, 1, 2, 2), ordinary(1), now),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            }))
        ));

        host.resolve_uncertain(
            ticket,
            &original_binding,
            UncertainResolution::RecoveredAndSettled,
            now + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(host.snapshot().unwrap().active, 0);

        let _next = admitted(host.try_admit(
            binding(2, 1, 2, 2),
            ordinary(1),
            now + Duration::from_secs(2),
        ));
    }

    #[test]
    fn explicit_completion_settles_once_and_preserves_duplicate_result() {
        let (host, now) = setup_with(test_config());
        let original = binding(1, 1, 1, 1);

        let mut grant = admitted(host.try_admit(original.clone(), ordinary(1), now));
        grant.begin_effect(now).unwrap();
        grant
            .settle(Settlement::Completed, now + Duration::from_secs(1))
            .unwrap();

        assert_eq!(host.snapshot().unwrap().active, 0);
        assert!(matches!(
            host.try_admit(original, ordinary(1), now + Duration::from_secs(2)),
            Ok(Admission::Duplicate(DuplicateNotice {
                state: DuplicateState::Settled(Settlement::Completed),
                ..
            }))
        ));

        let _other = admitted(host.try_admit(
            binding(2, 1, 2, 2),
            ordinary(1),
            now + Duration::from_secs(2),
        ));
    }

    #[test]
    fn effect_start_rechecks_current_headroom_and_telemetry_loss() {
        let mut config = test_config();
        config.host_capacity = r(2, 4096, 2);
        config.per_target_capacity = r(2, 4096, 2);
        config.hub_capacity = Resources::default();
        let (host, now) = setup_with(config);

        let mut grant = admitted(host.try_admit(binding(1, 1, 1, 1), ordinary(2), now));

        host.update_telemetry(
            valid_sample(now, 2, r(1, 4096, 2), Resources::default()),
            now + Duration::from_secs(1),
        )
        .unwrap();

        assert!(matches!(
            grant.begin_effect(now + Duration::from_secs(1)),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::HostCapacity,
                ..
            }))
        ));

        grant
            .settle(Settlement::NotStarted, now + Duration::from_secs(2))
            .unwrap();
        host.update_telemetry(TelemetrySample::unknown(3), now + Duration::from_secs(2))
            .unwrap();

        assert!(matches!(
            host.try_admit(
                binding(2, 1, 2, 2),
                ordinary(1),
                now + Duration::from_secs(3)
            ),
            Err(AdmissionError::TelemetryRequired)
        ));
    }

    #[test]
    fn entries_are_bounded_and_settled_replay_state_has_retention() {
        let mut config = test_config();
        config.max_entries = 1;
        config.max_targets = 1;
        config.max_sessions = 1;
        config.replay_retention = Duration::from_secs(10);
        let (host, now) = setup_with(config);

        let grant = admitted(host.try_admit(binding(1, 1, 1, 1), ordinary(1), now));
        grant.settle(Settlement::NotStarted, now).unwrap();

        assert!(matches!(
            host.try_admit(
                binding(2, 1, 2, 2),
                ordinary(1),
                now + Duration::from_secs(1)
            ),
            Err(AdmissionError::Busy(Busy {
                reason: BusyReason::EntryCapacity,
                ..
            }))
        ));

        let _next = admitted(host.try_admit(
            binding(2, 1, 2, 2),
            ordinary(1),
            now + Duration::from_secs(11),
        ));
        assert_eq!(host.snapshot().unwrap().entries, 1);
    }

    #[test]
    fn capability_qualified_limits_require_explicit_policy() {
        let config = test_config();
        let now = Instant::now();

        let required = HostAdmission::shared(config.clone()).unwrap();
        let sample = TelemetrySample::capability_qualified(
            1,
            now + Duration::from_secs(30),
            config.host_capacity,
            config.hub_capacity,
        );
        assert!(matches!(
            required.update_telemetry(sample, now),
            Err(AdmissionError::TelemetryRequired)
        ));

        let mut allowed_config = config;
        allowed_config.telemetry_policy = TelemetryPolicy::AllowCapabilityQualified;
        let allowed = HostAdmission::shared(allowed_config.clone()).unwrap();
        allowed
            .update_telemetry(
                TelemetrySample::capability_qualified(
                    1,
                    now + Duration::from_secs(30),
                    allowed_config.host_capacity,
                    allowed_config.hub_capacity,
                ),
                now,
            )
            .unwrap();

        let status = allowed.telemetry_status(now).unwrap();
        assert_eq!(
            status.qualification,
            Some(TelemetryValidity::CapabilityQualified)
        );
        assert_eq!(status.measured_cpu, None);
        let _grant = admitted(allowed.try_admit(binding(1, 1, 1, 1), ordinary(1), now));
    }

    #[test]
    fn retry_backoff_and_jitter_are_bounded() {
        let mut config = test_config();
        config.host_capacity = r(1, 1024, 1);
        config.per_target_capacity = r(1, 1024, 1);
        config.hub_capacity = Resources::default();
        let max = config.max_retry_after;
        let (host, now) = setup_with(config);

        let _grant = admitted(host.try_admit(binding(1, 1, 1, 1), ordinary(1), now));
        let busy = match host.try_admit(binding(2, 1, 2, 2), ordinary(1), now) {
            Err(AdmissionError::Busy(busy)) => busy,
            _ => panic!("expected bounded backpressure"),
        };

        for attempt in [0, 1, 2, 8, 255] {
            for seed in [0, 1, 7, u64::MAX] {
                let delay = busy.retry_delay(attempt, seed);
                assert!(delay >= Duration::from_millis(1));
                assert!(delay <= max);
            }
        }
    }
    fn recovery_fixture() -> (Arc<HostAdmission>, Instant) {
        let mut config = test_config();
        config.host_capacity = r(2, 4096, 2);
        config.per_target_capacity = r(2, 4096, 2);
        let now = Instant::now();
        let h = HostAdmission::shared_with_recovery_reserve(config.clone(), r(1, 64, 0)).unwrap();
        h.update_telemetry(
            valid_sample(now, 1, config.host_capacity, config.hub_capacity),
            now,
        )
        .unwrap();
        (h, now)
    }

    #[test]
    fn recovery_reserve_is_inside_total_and_available_after_uncertainty() {
        let (h, now) = recovery_fixture();
        let b = binding(1, 1, 1, 1);
        let mut g = admitted(h.try_admit(b.clone(), expensive(1), now));
        g.begin_effect(now).unwrap();
        drop(g);
        assert!(matches!(
            h.try_admit(binding(2, 1, 2, 2), ordinary(1), now),
            Err(AdmissionError::Busy(_))
        ));
        let q = RecoveryQuery::new(b.target.clone(), [9; 32], b.original.id, b.deadline).unwrap();
        assert_eq!(
            h.run_recovery_query(&q, || {
                assert_eq!(h.snapshot().unwrap().uncertain, 1);
                91
            })
            .unwrap(),
            91
        );
        assert_eq!(h.snapshot().unwrap().uncertain, 1);
        assert_eq!(h.run_recovery_query(&q, || 91).unwrap(), 91);
    }

    #[test]
    fn recovery_slot_is_exclusive_and_blocks_new_original_effect() {
        let (h, _) = recovery_fixture();
        let b = binding(1, 1, 1, 1);
        let q = RecoveryQuery::new(b.target.clone(), [9; 32], b.original.id, b.deadline).unwrap();
        let other = binding(2, 1, 2, 2);
        let other_q = RecoveryQuery::new(
            other.target.clone(),
            [8; 32],
            other.original.id,
            other.deadline,
        )
        .unwrap();
        h.run_recovery_query(&q, || {
            assert!(matches!(
                h.run_recovery_query(&other_q, || panic!("second query ran")),
                Err(AdmissionError::Busy(_))
            ));
            assert!(matches!(
                h.try_admit(b.clone(), ordinary(1), Instant::now()),
                Err(AdmissionError::Busy(_))
            ));
            let g = admitted(h.try_admit(other.clone(), ordinary(1), Instant::now()));
            g.settle(Settlement::NotStarted, Instant::now()).unwrap();
        })
        .unwrap();
        assert!(h.run_recovery_query(&q, || ()).is_ok());
    }

    #[test]
    fn recovery_rejects_active_effect_wrong_device_and_stale_headroom() {
        let (h, now) = recovery_fixture();
        let b = binding(1, 1, 1, 1);
        let g = admitted(h.try_admit(b.clone(), expensive(1), now));
        let q = RecoveryQuery::new(b.target.clone(), [9; 32], b.original.id, b.deadline).unwrap();
        assert!(matches!(
            h.run_recovery_query(&q, || panic!("live effect was queried")),
            Err(AdmissionError::Busy(_))
        ));
        drop(g);
        let other = binding(2, 1, 1, 1);
        let bad = RecoveryQuery::new(other.target, [9; 32], b.original.id, b.deadline).unwrap();
        assert!(matches!(
            h.run_recovery_query(&bad, || panic!("wrong device was queried")),
            Err(AdmissionError::BindingMismatch)
        ));
        h.update_telemetry(
            valid_sample(Instant::now(), 2, r(1, 4096, 2), r(2, 2048, 1)),
            Instant::now(),
        )
        .unwrap();
        assert!(matches!(
            h.run_recovery_query(&q, || panic!("total budget exceeded")),
            Err(AdmissionError::Busy(_))
        ));
        h.update_telemetry(TelemetrySample::unknown(3), Instant::now())
            .unwrap();
        assert!(matches!(
            h.run_recovery_query(&q, || panic!("unknown telemetry")),
            Err(AdmissionError::TelemetryRequired)
        ));
    }

    #[test]
    fn recovery_slot_releases_on_synchronous_unwind_and_rejects_expired_query() {
        let (h, _) = recovery_fixture();
        let b = binding(1, 1, 1, 1);
        let q = RecoveryQuery::new(b.target.clone(), [9; 32], b.original.id, b.deadline).unwrap();
        let p = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = h.run_recovery_query(&q, || panic!("fixture unwind"));
        }));
        assert!(p.is_err());
        assert!(h.run_recovery_query(&q, || ()).is_ok());
        let expired = RecoveryQuery::new(b.target, [9; 32], b.original.id, Instant::now()).unwrap();
        assert!(matches!(
            h.run_recovery_query(&expired, || panic!("expired query")),
            Err(AdmissionError::DeadlineExceeded)
        ));
    }

    #[test]
    fn recovery_reserve_requires_explicit_bounded_configuration() {
        let config = test_config();
        assert!(
            HostAdmission::shared_with_recovery_reserve(config.clone(), r(100, 64, 0)).is_err()
        );
        assert!(HostAdmission::shared_with_recovery_reserve(config.clone(), r(1, 64, 1)).is_err());
        let (h, _) = setup_with(config);
        let b = binding(1, 1, 1, 1);
        assert!(RecoveryQuery::new(b.target.clone(), [0; 32], b.original.id, b.deadline).is_err());
        let q = RecoveryQuery::new(b.target, [9; 32], b.original.id, b.deadline).unwrap();
        assert!(matches!(
            h.run_recovery_query(&q, || panic!("disabled reserve")),
            Err(AdmissionError::InvalidTransition)
        ));
    }
}

#[test]
fn portable_ticket_allocator_never_wraps_at_exhaustion() {
    let counter = AtomicU64::new(u64::MAX - 1);
    assert_eq!(allocate_ticket(&counter), Some(u64::MAX - 1));
    assert_eq!(allocate_ticket(&counter), None);
    assert_eq!(allocate_ticket(&counter), None);
    assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
}
#[test]
fn portable_ticket_allocator_is_unique_across_threads() {
    let counter = AtomicU64::new(1);
    let mut issued = std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for _ in 0..4 {
            tasks.push(scope.spawn(|| {
                (0..128)
                    .map(|_| allocate_ticket(&counter).unwrap())
                    .collect::<Vec<_>>()
            }));
        }
        tasks
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    issued.sort_unstable();
    assert_eq!(issued, (1..=512).collect::<Vec<_>>());
    assert_eq!(counter.load(Ordering::Relaxed), 513);
}

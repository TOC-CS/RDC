//! FC1 discovery route freshness and monotonic attempt instrumentation.
//!
//! Isolated `std`-only module for S1 integration. This module performs no network
//! I/O, starts no service, and contains no AWS runtime. `DnsSdMdnsProvider` is
//! only the boundary for an external DNS-SD/mDNS backend; no live mDNS backend is
//! implemented or claimed here. Discovery data and configured peers are hints,
//! never trust or authorization. S1 remains responsible for pairing, stable
//! identity, trust, and authorization.

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Clone, Debug)]
struct CacheIncarnation(Arc<()>);
impl PartialEq for CacheIncarnation {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for CacheIncarnation {}
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

pub const MAX_PROVIDER_ADVERTISEMENTS: usize = 64;
pub const MAX_DISCOVERY_CANDIDATES: usize = 32;
pub const MAX_CONFIGURED_PEERS: usize = 32;
pub const MAX_CANDIDATE_TTL_SECS: u32 = 300;
pub const MAX_ADDRESS_TEXT_BYTES: usize = 64;
pub const MAX_INTERFACE_NAME_BYTES: usize = 32;

pub const MAX_ATTEMPT_LEDGER_CAPACITY: usize = 4096;
pub const DEFAULT_ATTEMPT_LEDGER_CAPACITY: usize = 1024;
pub const MIN_BENCHMARK_SAMPLES_PER_COHORT: u64 = 100;

const MAX_STAGE_SLOTS: usize = 5;

/// This module never establishes authorization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthorizationState {
    NotEstablished,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CandidateSource {
    ConfiguredPeerHint,
    DnsSdMdnsHint,
}

impl CandidateSource {
    const fn rank(self) -> u8 {
        match self {
            CandidateSource::ConfiguredPeerHint => 0,
            CandidateSource::DnsSdMdnsHint => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderError {
    Busy,
    Unavailable,
    MalformedResponse,
    OutputLimitExceeded,
    BackendFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderPollStatus {
    NotPolled,
    Ok,
    Empty,
    Failed(ProviderError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ValidationError {
    AddressTooLong,
    InvalidAddress,
    InvalidPort,
    InvalidTtlZero,
    InvalidTtlTooLarge,
    InvalidInterface,
    InvalidInterfaceName,
    InvalidInterfaceIndex,
    MissingInterfaceScope,
    ObservedAtInFuture,
    StaleAdvertisement,
    ExpiryOverflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscoveryError {
    ProviderBusy,
    ClockRegression,
    GenerationExhausted,
    TooManyConfiguredPeers,
    InvalidConfiguredPeer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteError {
    ClockRegression,
    NoFreshRoute,
    StaleRouteGeneration,
    UnknownRoute,
    RouteHandleMismatch,
    ExpiredRoute,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawInterface {
    pub name: Option<String>,
    pub index: Option<u32>,
}

impl RawInterface {
    pub fn new(name: Option<String>, index: Option<u32>) -> Self {
        Self { name, index }
    }

    pub fn named(name: &str) -> Self {
        Self {
            name: Some(name.to_owned()),
            index: None,
        }
    }

    pub fn indexed(index: u32) -> Self {
        Self {
            name: None,
            index: Some(index),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawAdvertisement {
    pub address: String,
    pub port: u32,
    pub interface: Option<RawInterface>,
    pub ttl_secs: u32,
    pub observed_at: Instant,
}

#[derive(Clone, Copy, Debug)]
pub struct ProviderRequest {
    pub now: Instant,
    pub max_advertisements: usize,
    pub max_candidate_ttl_secs: u32,
}

/// Bounded output sink supplied to a discovery provider.
pub trait ProviderOutput {
    fn push(&mut self, advertisement: RawAdvertisement) -> Result<(), ProviderError>;
}

/// Integration boundary for a real DNS-SD/mDNS backend.
///
/// Implementations live outside this module. This module deliberately contains
/// no socket, daemon, service-discovery, or network-probing implementation.
/// Returned advertisements remain untrusted hints.
pub trait DnsSdMdnsProvider {
    /// Only inert fixtures that never touch native discovery may opt in.
    fn synthetic_safe(&self) -> bool {
        false
    }

    fn poll(
        &mut self,
        request: &ProviderRequest,
        output: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfiguredPeer {
    address: String,
    port: u32,
    interface: Option<RawInterface>,
    ttl_secs: u32,
}

impl ConfiguredPeer {
    pub fn new(
        address: impl Into<String>,
        port: u32,
        interface: Option<RawInterface>,
        ttl_secs: u32,
    ) -> Self {
        Self {
            address: address.into(),
            port,
            interface,
            ttl_secs,
        }
    }
}

/// Concrete, local configured-peer fallback. It performs no network operation.
#[derive(Clone, Debug)]
pub struct ConfiguredPeerFallback {
    peers: Vec<ConfiguredPeer>,
}

impl ConfiguredPeerFallback {
    pub fn new(peers: Vec<ConfiguredPeer>) -> Result<Self, DiscoveryError> {
        if peers.len() > MAX_CONFIGURED_PEERS {
            return Err(DiscoveryError::TooManyConfiguredPeers);
        }
        if peers
            .iter()
            .any(|peer| !bounded_hint_text(&peer.address, peer.interface.as_ref()))
        {
            return Err(DiscoveryError::InvalidConfiguredPeer);
        }
        Ok(Self { peers })
    }

    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn emit(&self, now: Instant, output: &mut dyn ProviderOutput) -> Result<(), ProviderError> {
        for peer in &self.peers {
            output.push(RawAdvertisement {
                address: peer.address.clone(),
                port: peer.port,
                interface: peer.interface.clone(),
                ttl_secs: peer.ttl_secs,
                observed_at: now,
            })?;
        }
        Ok(())
    }
}

fn bounded_hint_text(address: &str, interface: Option<&RawInterface>) -> bool {
    address.len() <= MAX_ADDRESS_TEXT_BYTES
        && interface
            .and_then(|value| value.name.as_ref())
            .is_none_or(|name| name.len() <= MAX_INTERFACE_NAME_BYTES)
}

struct BoundedProviderBuffer {
    advertisements: Vec<RawAdvertisement>,
    limit: usize,
}

impl BoundedProviderBuffer {
    fn new(limit: usize) -> Self {
        Self {
            advertisements: Vec::with_capacity(limit.min(MAX_PROVIDER_ADVERTISEMENTS)),
            limit,
        }
    }
}

impl ProviderOutput for BoundedProviderBuffer {
    fn push(&mut self, advertisement: RawAdvertisement) -> Result<(), ProviderError> {
        if self.advertisements.len() >= self.limit {
            return Err(ProviderError::OutputLimitExceeded);
        }
        if !bounded_hint_text(&advertisement.address, advertisement.interface.as_ref()) {
            return Err(ProviderError::MalformedResponse);
        }
        self.advertisements.push(advertisement);
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct InterfaceScope {
    name: Option<String>,
    index: Option<u32>,
}

impl InterfaceScope {
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn index(&self) -> Option<u32> {
        self.index
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CandidateKey {
    address: IpAddr,
    port: u16,
    interface: Option<InterfaceScope>,
}

impl CandidateKey {
    pub fn address(&self) -> IpAddr {
        self.address
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn interface(&self) -> Option<&InterfaceScope> {
        self.interface.as_ref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedCandidate {
    key: CandidateKey,
    source: CandidateSource,
    observed_at: Instant,
    expires_at: Instant,
    ttl_secs: u32,
}

impl ValidatedCandidate {
    pub fn key(&self) -> &CandidateKey {
        &self.key
    }

    pub fn address(&self) -> IpAddr {
        self.key.address
    }

    pub fn port(&self) -> u16 {
        self.key.port
    }

    pub fn interface(&self) -> Option<&InterfaceScope> {
        self.key.interface.as_ref()
    }

    pub fn source(&self) -> CandidateSource {
        self.source
    }

    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }

    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn ttl_secs(&self) -> u32 {
        self.ttl_secs
    }
}

fn is_ipv6_link_local(address: &Ipv6Addr) -> bool {
    (address.segments()[0] & 0xffc0) == 0xfe80
}

fn validate_interface(raw: &RawInterface) -> Result<InterfaceScope, ValidationError> {
    if raw.name.is_none() && raw.index.is_none() {
        return Err(ValidationError::InvalidInterface);
    }

    if let Some(index) = raw.index {
        if index == 0 {
            return Err(ValidationError::InvalidInterfaceIndex);
        }
    }

    if let Some(name) = &raw.name {
        if name.is_empty()
            || name.len() > MAX_INTERFACE_NAME_BYTES
            || !name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.'
            })
        {
            return Err(ValidationError::InvalidInterfaceName);
        }
    }

    Ok(InterfaceScope {
        name: raw.name.clone(),
        index: raw.index,
    })
}

/// Validates an untrusted advertisement against the caller's monotonic clock.
/// Success grants no trust and authorizes no connection.
pub fn validate_advertisement(
    raw: &RawAdvertisement,
    source: CandidateSource,
    now: Instant,
) -> Result<ValidatedCandidate, ValidationError> {
    if raw.address.len() > MAX_ADDRESS_TEXT_BYTES {
        return Err(ValidationError::AddressTooLong);
    }

    if raw.port == 0 || raw.port > u16::MAX as u32 {
        return Err(ValidationError::InvalidPort);
    }

    if raw.ttl_secs == 0 {
        return Err(ValidationError::InvalidTtlZero);
    }
    if raw.ttl_secs > MAX_CANDIDATE_TTL_SECS {
        return Err(ValidationError::InvalidTtlTooLarge);
    }

    let address = raw
        .address
        .parse::<IpAddr>()
        .map_err(|_| ValidationError::InvalidAddress)?;

    let address = match address {
        IpAddr::V6(ipv6) => ipv6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(ipv6)),
        ipv4 => ipv4,
    };
    match address {
        IpAddr::V4(ipv4) => {
            if ipv4.is_unspecified() || ipv4.is_multicast() || ipv4.is_broadcast() {
                return Err(ValidationError::InvalidAddress);
            }
        }
        IpAddr::V6(ipv6) => {
            if ipv6.is_unspecified() || ipv6.is_multicast() {
                return Err(ValidationError::InvalidAddress);
            }
        }
    }

    let interface = match &raw.interface {
        Some(raw_interface) => Some(validate_interface(raw_interface)?),
        None => None,
    };

    if let IpAddr::V6(ipv6) = address {
        if is_ipv6_link_local(&ipv6) && interface.is_none() {
            return Err(ValidationError::MissingInterfaceScope);
        }
    }

    if raw.observed_at > now {
        return Err(ValidationError::ObservedAtInFuture);
    }

    let ttl = Duration::from_secs(raw.ttl_secs as u64);
    let expires_at = raw
        .observed_at
        .checked_add(ttl)
        .ok_or(ValidationError::ExpiryOverflow)?;

    match expires_at.checked_duration_since(now) {
        Some(remaining) if !remaining.is_zero() => {}
        _ => return Err(ValidationError::StaleAdvertisement),
    }

    Ok(ValidatedCandidate {
        key: CandidateKey {
            address,
            port: raw.port as u16,
            interface,
        },
        source,
        observed_at: raw.observed_at,
        expires_at,
        ttl_secs: raw.ttl_secs,
    })
}

/// Returns true when an existing candidate was merged.
/// Expiry is never extended by duplicate advertisements.
fn merge_candidate(
    candidates: &mut Vec<ValidatedCandidate>,
    candidate: ValidatedCandidate,
) -> bool {
    if let Some(existing) = candidates
        .iter_mut()
        .find(|existing| existing.key() == candidate.key())
    {
        // Keep provenance as one observation; never mix source, observation and TTL.
        if candidate.source.rank() < existing.source.rank()
            || (candidate.source == existing.source
                && (candidate.expires_at, candidate.observed_at)
                    < (existing.expires_at, existing.observed_at))
        {
            *existing = candidate;
        }
        true
    } else {
        candidates.push(candidate);
        false
    }
}

fn address_sort_key(address: IpAddr) -> (u8, [u8; 16]) {
    match address {
        IpAddr::V4(ipv4) => {
            let mut bytes = [0u8; 16];
            bytes[..4].copy_from_slice(&ipv4.octets());
            (4, bytes)
        }
        IpAddr::V6(ipv6) => (6, ipv6.octets()),
    }
}

fn compare_candidates(a: &ValidatedCandidate, b: &ValidatedCandidate) -> Ordering {
    a.source
        .rank()
        .cmp(&b.source.rank())
        .then_with(|| b.expires_at.cmp(&a.expires_at))
        .then_with(|| address_sort_key(a.address()).cmp(&address_sort_key(b.address())))
        .then_with(|| a.port().cmp(&b.port()))
        .then_with(|| a.interface().cmp(&b.interface()))
        .then_with(|| a.ttl_secs.cmp(&b.ttl_secs))
}

fn rank_candidates(candidates: &mut Vec<ValidatedCandidate>) {
    candidates.sort_by(compare_candidates);
    candidates.truncate(MAX_DISCOVERY_CANDIDATES);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Route {
    incarnation: CacheIncarnation,
    generation: u64,
    candidate: ValidatedCandidate,
}

impl Route {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn candidate(&self) -> &ValidatedCandidate {
        &self.candidate
    }

    pub fn handle(&self) -> RouteHandle {
        RouteHandle {
            incarnation: self.incarnation.clone(),
            generation: self.generation,
            key: self.candidate.key.clone(),
            expires_at: self.candidate.expires_at,
            source: self.candidate.source,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteHandle {
    incarnation: CacheIncarnation,
    generation: u64,
    key: CandidateKey,
    expires_at: Instant,
    source: CandidateSource,
}

impl RouteHandle {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn address(&self) -> IpAddr {
        self.key.address
    }

    pub fn port(&self) -> u16 {
        self.key.port
    }

    pub fn interface(&self) -> Option<&InterfaceScope> {
        self.key.interface.as_ref()
    }

    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn source(&self) -> CandidateSource {
        self.source
    }
}

/// A short-lived permission to attempt a connection to a fresh route.
/// It contains no identity, pairing, trust, or authorization result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectPermit {
    mode: capture::RunMode,
    generation: u64,
    key: CandidateKey,
    valid_until: Instant,
    source: CandidateSource,
    authorization: AuthorizationState,
}

impl ConnectPermit {
    pub fn requires_loopback(&self) -> bool {
        self.mode == capture::RunMode::Synthetic
    }

    /// Transport restriction only. Authentication and authority remain separate.
    pub fn allows_native_endpoint(&self) -> bool {
        self.mode == capture::RunMode::Physical || self.address().is_loopback()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn address(&self) -> IpAddr {
        self.key.address
    }

    pub fn port(&self) -> u16 {
        self.key.port
    }

    pub fn interface(&self) -> Option<&InterfaceScope> {
        self.key.interface.as_ref()
    }

    pub fn valid_until(&self) -> Instant {
        self.valid_until
    }

    pub fn source(&self) -> CandidateSource {
        self.source
    }

    pub fn authorization(&self) -> AuthorizationState {
        self.authorization
    }
}

#[derive(Debug)]
pub struct RouteCache {
    mode: capture::RunMode,
    incarnation: CacheIncarnation,
    generation: u64,
    routes: Vec<Route>,
    clock_floor: Option<Instant>,
}

impl Default for RouteCache {
    fn default() -> Self {
        Self::new()
    }
}

impl RouteCache {
    pub fn new() -> Self {
        Self {
            mode: capture::RunMode::Synthetic,
            incarnation: CacheIncarnation(Arc::new(())),
            generation: 0,
            routes: Vec::new(),
            clock_floor: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    fn advance_clock(&mut self, now: Instant) -> Result<(), RouteError> {
        if let Some(previous) = self.clock_floor {
            if now < previous {
                return Err(RouteError::ClockRegression);
            }
        }
        self.clock_floor = Some(now);
        Ok(())
    }

    fn replace_routes(
        &mut self,
        mut candidates: Vec<ValidatedCandidate>,
        now: Instant,
    ) -> Result<u64, RouteError> {
        self.advance_clock(now)?;
        let next_generation = self
            .generation
            .checked_add(1)
            .ok_or(RouteError::UnknownRoute)?;

        rank_candidates(&mut candidates);
        self.generation = next_generation;
        self.routes = candidates
            .into_iter()
            .map(|candidate| Route {
                incarnation: self.incarnation.clone(),
                generation: next_generation,
                candidate,
            })
            .collect();
        Ok(next_generation)
    }

    pub fn best_route(&mut self, now: Instant) -> Result<RouteHandle, RouteError> {
        self.advance_clock(now)?;
        self.routes
            .iter()
            .find(|route| route.candidate.expires_at > now)
            .map(Route::handle)
            .ok_or(RouteError::NoFreshRoute)
    }

    /// Rejects old-generation, unknown, mismatched, and expired routes.
    /// No socket or connection is created.
    pub fn prepare_connect(
        &mut self,
        handle: &RouteHandle,
        now: Instant,
    ) -> Result<ConnectPermit, RouteError> {
        self.advance_clock(now)?;

        if handle.incarnation != self.incarnation || handle.generation != self.generation {
            return Err(RouteError::StaleRouteGeneration);
        }

        let route = self
            .routes
            .iter()
            .find(|route| {
                route.generation == handle.generation && route.candidate.key == handle.key
            })
            .ok_or(RouteError::UnknownRoute)?;

        if route.candidate.expires_at != handle.expires_at
            || route.candidate.source != handle.source
        {
            return Err(RouteError::RouteHandleMismatch);
        }

        if handle.expires_at <= now {
            return Err(RouteError::ExpiredRoute);
        }

        Ok(ConnectPermit {
            mode: self.mode,
            generation: handle.generation,
            key: handle.key.clone(),
            valid_until: handle.expires_at,
            source: handle.source,
            authorization: AuthorizationState::NotEstablished,
        })
    }

    pub fn prune_expired(&mut self, now: Instant) -> Result<usize, RouteError> {
        self.advance_clock(now)?;
        let before = self.routes.len();
        self.routes.retain(|route| route.candidate.expires_at > now);
        Ok(before - self.routes.len())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveryReport {
    pub generation: u64,
    pub primary_status: ProviderPollStatus,
    pub fallback_status: ProviderPollStatus,
    pub fallback_used: bool,
    pub primary_rejected: usize,
    pub fallback_rejected: usize,
    pub duplicates_merged: usize,
    pub accepted_candidates: usize,
}

pub struct DiscoveryService<P: DnsSdMdnsProvider> {
    primary: P,
    poll_primary: bool,
    fallback: ConfiguredPeerFallback,
    cache: RouteCache,
}

impl<P: DnsSdMdnsProvider> DiscoveryService<P> {
    /// Safe default: only classified inert providers may poll, and permits
    /// are loopback-only. Physical callers must explicitly select their mode.
    pub fn new(primary: P, fallback: ConfiguredPeerFallback) -> Self {
        Self::for_mode(primary, fallback, capture::RunMode::Synthetic)
    }

    /// Fix dispatch policy before either refresh API can run. A denied
    /// provider still permits normal hint validation and generation changes.
    pub fn for_mode(primary: P, fallback: ConfiguredPeerFallback, mode: capture::RunMode) -> Self {
        let poll_primary = mode == capture::RunMode::Physical || primary.synthetic_safe();
        Self {
            primary,
            poll_primary,
            fallback,
            cache: RouteCache {
                mode,
                ..RouteCache::new()
            },
        }
    }

    pub fn generation(&self) -> u64 {
        self.cache.generation()
    }

    pub fn routes(&self) -> &[Route] {
        self.cache.routes()
    }

    pub fn cache(&self) -> &RouteCache {
        &self.cache
    }

    /// Polls the bounded provider boundary, validates all hints, uses fallback
    /// when no usable primary candidate exists, and atomically replaces the
    /// route snapshot with a new monotonically increasing generation.
    /// Refresh an already observed snapshot at a fixed injected timestamp.
    /// A backend that waits for native events must use refresh_live/refresh_with_clock.
    pub fn refresh(&mut self, now: Instant) -> Result<DiscoveryReport, DiscoveryError> {
        self.refresh_with_clock(|| now)
    }

    /// Sample the same host's monotonic clock before and after bounded provider polling.
    pub fn refresh_live(&mut self) -> Result<DiscoveryReport, DiscoveryError> {
        self.refresh_with_clock(Instant::now)
    }

    pub fn refresh_with_clock(
        &mut self,
        mut clock: impl FnMut() -> Instant,
    ) -> Result<DiscoveryReport, DiscoveryError> {
        let started = clock();
        self.cache
            .advance_clock(started)
            .map_err(|_| DiscoveryError::ClockRegression)?;
        let request = ProviderRequest {
            now: started,
            max_advertisements: MAX_PROVIDER_ADVERTISEMENTS,
            max_candidate_ttl_secs: MAX_CANDIDATE_TTL_SECS,
        };
        let mut primary_buffer = BoundedProviderBuffer::new(MAX_PROVIDER_ADVERTISEMENTS);
        let primary_result = if self.poll_primary {
            self.primary.poll(&request, &mut primary_buffer)
        } else {
            Err(ProviderError::Unavailable)
        };
        let now = clock();
        self.cache
            .advance_clock(now)
            .map_err(|_| DiscoveryError::ClockRegression)?;
        // Contention says nothing about endpoint freshness. Preserve the
        // existing generation and its original expiry, without retry or replay.
        if primary_result == Err(ProviderError::Busy) {
            return Err(DiscoveryError::ProviderBusy);
        }
        let mut primary_rejected = 0usize;
        let mut fallback_rejected = 0usize;
        let mut duplicates_merged = 0usize;
        let (primary_status, mut candidates) = match primary_result {
            Ok(()) => {
                let status = if primary_buffer.advertisements.is_empty() {
                    ProviderPollStatus::Empty
                } else {
                    ProviderPollStatus::Ok
                };
                let candidates = validate_batch(
                    &primary_buffer.advertisements,
                    CandidateSource::DnsSdMdnsHint,
                    now,
                    &mut primary_rejected,
                    &mut duplicates_merged,
                );
                (status, candidates)
            }
            Err(error) => {
                primary_rejected = primary_buffer.advertisements.len();
                (ProviderPollStatus::Failed(error), Vec::new())
            }
        };
        // An unrelated advertisement must never hide an explicitly configured peer.
        let mut fallback_buffer = BoundedProviderBuffer::new(MAX_CONFIGURED_PEERS);
        let fallback_result = self.fallback.emit(now, &mut fallback_buffer);
        let fallback_status = match fallback_result {
            Ok(()) if fallback_buffer.advertisements.is_empty() => ProviderPollStatus::Empty,
            Ok(()) => ProviderPollStatus::Ok,
            Err(error) => ProviderPollStatus::Failed(error),
        };
        let fallback_candidates = if fallback_result.is_ok() {
            validate_batch(
                &fallback_buffer.advertisements,
                CandidateSource::ConfiguredPeerHint,
                now,
                &mut fallback_rejected,
                &mut duplicates_merged,
            )
        } else {
            fallback_rejected = fallback_buffer.advertisements.len();
            Vec::new()
        };
        let fallback_used = !fallback_candidates.is_empty();
        for candidate in fallback_candidates {
            if merge_candidate(&mut candidates, candidate) {
                duplicates_merged += 1;
            }
        }
        let generation =
            self.cache
                .replace_routes(candidates, now)
                .map_err(|error| match error {
                    RouteError::ClockRegression => DiscoveryError::ClockRegression,
                    _ => DiscoveryError::GenerationExhausted,
                })?;
        Ok(DiscoveryReport {
            generation,
            primary_status,
            fallback_status,
            fallback_used,
            primary_rejected,
            fallback_rejected,
            duplicates_merged,
            accepted_candidates: self.cache.routes.len(),
        })
    }

    pub fn best_route(&mut self, now: Instant) -> Result<RouteHandle, RouteError> {
        self.cache.best_route(now)
    }

    pub fn prepare_connect(
        &mut self,
        handle: &RouteHandle,
        now: Instant,
    ) -> Result<ConnectPermit, RouteError> {
        self.cache.prepare_connect(handle, now)
    }

    pub fn prune_expired(&mut self, now: Instant) -> Result<usize, RouteError> {
        self.cache.prune_expired(now)
    }
}

fn validate_batch(
    advertisements: &[RawAdvertisement],
    source: CandidateSource,
    now: Instant,
    rejected: &mut usize,
    duplicates_merged: &mut usize,
) -> Vec<ValidatedCandidate> {
    let mut candidates = Vec::new();

    for advertisement in advertisements {
        match validate_advertisement(advertisement, source, now) {
            Ok(candidate) => {
                if merge_candidate(&mut candidates, candidate) {
                    *duplicates_merged = duplicates_merged.saturating_add(1);
                }
            }
            Err(_) => {
                *rejected = rejected.saturating_add(1);
            }
        }
    }

    candidates
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptCohort {
    Cold,
    Warm,
}

impl AttemptCohort {
    const fn index(self) -> usize {
        match self {
            AttemptCohort::Cold => 0,
            AttemptCohort::Warm => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptStage {
    Discovery,
    RouteValidation,
    Connect,
    Transport,
    Application,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptState {
    InProgress,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    RouteUnavailable,
    ProviderFailed,
    ConnectFailed,
    ProtocolFailed,
    Internal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuccessKind {
    TransportEstablished,
    ApplicationReady,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttemptSuccessEvidence {
    pub route_generation: u64,
    pub kind: SuccessKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttemptId(u64);

impl AttemptId {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptError {
    InvalidCapacity,
    LedgerFull,
    IdExhausted,
    AttemptNotFound,
    AlreadyCompleted,
    ClockRegression,
    DuplicateStage,
    StageLimitExceeded,
    StageNotStarted,
    StageAlreadyEnded,
    RouteGenerationMismatch,
}

#[derive(Clone, Copy, Debug)]
struct StageTiming {
    stage: AttemptStage,
    started_at: Instant,
    ended_at: Option<Instant>,
}

#[derive(Clone, Debug)]
pub struct AttemptRecord {
    id: AttemptId,
    cohort: AttemptCohort,
    route_generation: u64,
    started_at: Instant,
    last_timestamp: Instant,
    stages: Vec<StageTiming>,
    state: AttemptState,
    terminal_at: Option<Instant>,
    failure_kind: Option<FailureKind>,
    success_kind: Option<SuccessKind>,
}

impl AttemptRecord {
    pub fn id(&self) -> AttemptId {
        self.id
    }

    pub fn cohort(&self) -> AttemptCohort {
        self.cohort
    }

    pub fn route_generation(&self) -> u64 {
        self.route_generation
    }

    pub fn started_at(&self) -> Instant {
        self.started_at
    }

    pub fn state(&self) -> AttemptState {
        self.state
    }

    pub fn terminal_at(&self) -> Option<Instant> {
        self.terminal_at
    }

    pub fn failure_kind(&self) -> Option<FailureKind> {
        self.failure_kind
    }

    pub fn success_kind(&self) -> Option<SuccessKind> {
        self.success_kind
    }

    /// Returns `None` for missing or still-open stages; never fabricates zero.
    pub fn stage_duration(&self, stage: AttemptStage) -> Option<Duration> {
        let timing = self.stages.iter().find(|timing| timing.stage == stage)?;
        let ended_at = timing.ended_at?;
        ended_at.checked_duration_since(timing.started_at)
    }

    /// Returns `None` until an explicit terminal outcome is recorded.
    pub fn terminal_duration(&self) -> Option<Duration> {
        let terminal_at = self.terminal_at?;
        terminal_at.checked_duration_since(self.started_at)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CohortSummary {
    pub started: u64,
    pub in_progress: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub timed_out: u64,
    pub cancelled: u64,
    pub terminal: u64,
    pub evicted: u64,
    pub clock_regressions: u64,
    pub completed_stage_intervals: u64,
}

impl CohortSummary {
    /// Denominator includes every explicit success, failure, timeout, and cancel.
    pub fn terminal_denominator(&self) -> u64 {
        self.terminal
    }

    pub fn success_ratio(&self) -> Option<AttemptRatio> {
        if self.started == 0 {
            None
        } else {
            Some(AttemptRatio {
                numerator: self.succeeded,
                denominator: self.started,
            })
        }
    }

    pub fn has_minimum_benchmark_samples(&self) -> bool {
        self.terminal >= MIN_BENCHMARK_SAMPLES_PER_COHORT
            && self.in_progress == 0
            && self.evicted == 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttemptRatio {
    pub numerator: u64,
    pub denominator: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BenchmarkSampleStatus {
    pub cold: CohortSummary,
    pub warm: CohortSummary,
    pub required_per_cohort: u64,
}

impl BenchmarkSampleStatus {
    /// Sample-count gate only. This is not benchmark acceptance and no physical
    /// benchmark is run by this module.
    pub fn minimum_samples_met(&self) -> bool {
        self.cold.has_minimum_benchmark_samples() && self.warm.has_minimum_benchmark_samples()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompletionReceipt {
    pub attempt_id: AttemptId,
    pub cohort: AttemptCohort,
    pub outcome: AttemptState,
    pub terminal_at: Instant,
    pub authorization: AuthorizationState,
}

/// Bounded diagnostic storage. Reject admission rather than discard raw original evidence.
#[derive(Clone, Debug)]
pub struct AttemptLedger {
    capacity: usize,
    attempts: Vec<AttemptRecord>,
    next_attempt_id: u64,
    summaries: [CohortSummary; 2],
}

impl AttemptLedger {
    pub fn new(capacity: usize) -> Result<Self, AttemptError> {
        if capacity == 0 || capacity > MAX_ATTEMPT_LEDGER_CAPACITY {
            return Err(AttemptError::InvalidCapacity);
        }
        Ok(Self {
            capacity,
            attempts: Vec::with_capacity(capacity.min(256)),
            next_attempt_id: 1,
            summaries: [CohortSummary::default(), CohortSummary::default()],
        })
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.attempts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.attempts.is_empty()
    }

    pub fn records(&self) -> &[AttemptRecord] {
        &self.attempts
    }

    pub fn record(&self, id: AttemptId) -> Option<&AttemptRecord> {
        self.attempts.iter().find(|attempt| attempt.id == id)
    }

    pub fn summary(&self, cohort: AttemptCohort) -> CohortSummary {
        self.summaries[cohort.index()].clone()
    }

    pub fn benchmark_sample_status(&self) -> BenchmarkSampleStatus {
        BenchmarkSampleStatus {
            cold: self.summary(AttemptCohort::Cold),
            warm: self.summary(AttemptCohort::Warm),
            required_per_cohort: MIN_BENCHMARK_SAMPLES_PER_COHORT,
        }
    }

    pub fn begin_attempt(
        &mut self,
        cohort: AttemptCohort,
        route_generation: u64,
        started_at: Instant,
    ) -> Result<AttemptId, AttemptError> {
        let id = AttemptId(self.next_attempt_id);
        let next_id = self
            .next_attempt_id
            .checked_add(1)
            .ok_or(AttemptError::IdExhausted)?;

        if self.attempts.len() == self.capacity {
            return Err(AttemptError::LedgerFull);
        }

        self.next_attempt_id = next_id;
        self.attempts.push(AttemptRecord {
            id,
            cohort,
            route_generation,
            started_at,
            last_timestamp: started_at,
            stages: Vec::with_capacity(MAX_STAGE_SLOTS),
            state: AttemptState::InProgress,
            terminal_at: None,
            failure_kind: None,
            success_kind: None,
        });

        let summary = &mut self.summaries[cohort.index()];
        summary.started = summary.started.saturating_add(1);
        summary.in_progress = summary.in_progress.saturating_add(1);
        Ok(id)
    }

    pub fn begin_route_attempt(
        &mut self,
        cohort: AttemptCohort,
        permit: &ConnectPermit,
        started_at: Instant,
    ) -> Result<AttemptId, AttemptError> {
        self.begin_attempt(cohort, permit.generation(), started_at)
    }

    pub fn begin_stage(
        &mut self,
        id: AttemptId,
        stage: AttemptStage,
        at: Instant,
    ) -> Result<(), AttemptError> {
        let index = self.index_of(id)?;
        let cohort = self.attempts[index].cohort;

        if self.attempts[index].state != AttemptState::InProgress {
            return Err(AttemptError::AlreadyCompleted);
        }
        if at < self.attempts[index].last_timestamp {
            self.note_clock_regression(cohort);
            return Err(AttemptError::ClockRegression);
        }
        if self.attempts[index]
            .stages
            .iter()
            .any(|timing| timing.stage == stage)
        {
            return Err(AttemptError::DuplicateStage);
        }
        if self.attempts[index].stages.len() >= MAX_STAGE_SLOTS {
            return Err(AttemptError::StageLimitExceeded);
        }

        let attempt = &mut self.attempts[index];
        attempt.stages.push(StageTiming {
            stage,
            started_at: at,
            ended_at: None,
        });
        attempt.last_timestamp = at;
        Ok(())
    }

    pub fn end_stage(
        &mut self,
        id: AttemptId,
        stage: AttemptStage,
        at: Instant,
    ) -> Result<(), AttemptError> {
        let index = self.index_of(id)?;
        let cohort = self.attempts[index].cohort;

        if self.attempts[index].state != AttemptState::InProgress {
            return Err(AttemptError::AlreadyCompleted);
        }
        if at < self.attempts[index].last_timestamp {
            self.note_clock_regression(cohort);
            return Err(AttemptError::ClockRegression);
        }

        {
            let attempt = &self.attempts[index];
            let timing = attempt
                .stages
                .iter()
                .find(|timing| timing.stage == stage)
                .ok_or(AttemptError::StageNotStarted)?;

            if timing.ended_at.is_some() {
                return Err(AttemptError::StageAlreadyEnded);
            }
            if at < timing.started_at {
                self.note_clock_regression(cohort);
                return Err(AttemptError::ClockRegression);
            }
        }

        let attempt = &mut self.attempts[index];
        if let Some(timing) = attempt
            .stages
            .iter_mut()
            .find(|timing| timing.stage == stage)
        {
            timing.ended_at = Some(at);
        }
        attempt.last_timestamp = at;

        let summary = &mut self.summaries[cohort.index()];
        summary.completed_stage_intervals = summary.completed_stage_intervals.saturating_add(1);
        Ok(())
    }

    pub fn finish_success(
        &mut self,
        id: AttemptId,
        at: Instant,
        evidence: AttemptSuccessEvidence,
    ) -> Result<CompletionReceipt, AttemptError> {
        let index = self.index_of(id)?;
        if self.attempts[index].state != AttemptState::InProgress {
            return Err(AttemptError::AlreadyCompleted);
        }
        if self.attempts[index].route_generation != evidence.route_generation {
            return Err(AttemptError::RouteGenerationMismatch);
        }

        self.finish(id, at, AttemptState::Succeeded, None, Some(evidence.kind))
    }

    pub fn finish_failure(
        &mut self,
        id: AttemptId,
        at: Instant,
        failure_kind: FailureKind,
    ) -> Result<CompletionReceipt, AttemptError> {
        self.finish(id, at, AttemptState::Failed, Some(failure_kind), None)
    }

    pub fn finish_timeout(
        &mut self,
        id: AttemptId,
        at: Instant,
    ) -> Result<CompletionReceipt, AttemptError> {
        self.finish(id, at, AttemptState::TimedOut, None, None)
    }

    pub fn finish_cancelled(
        &mut self,
        id: AttemptId,
        at: Instant,
    ) -> Result<CompletionReceipt, AttemptError> {
        self.finish(id, at, AttemptState::Cancelled, None, None)
    }

    fn finish(
        &mut self,
        id: AttemptId,
        at: Instant,
        outcome: AttemptState,
        failure_kind: Option<FailureKind>,
        success_kind: Option<SuccessKind>,
    ) -> Result<CompletionReceipt, AttemptError> {
        let index = self.index_of(id)?;
        let cohort = self.attempts[index].cohort;

        if self.attempts[index].state != AttemptState::InProgress {
            return Err(AttemptError::AlreadyCompleted);
        }
        if at < self.attempts[index].last_timestamp || at < self.attempts[index].started_at {
            self.note_clock_regression(cohort);
            return Err(AttemptError::ClockRegression);
        }

        {
            let attempt = &mut self.attempts[index];
            attempt.last_timestamp = at;
            attempt.terminal_at = Some(at);
            attempt.state = outcome;
            attempt.failure_kind = failure_kind;
            attempt.success_kind = success_kind;
        }

        let summary = &mut self.summaries[cohort.index()];
        summary.in_progress = summary.in_progress.saturating_sub(1);
        summary.terminal = summary.terminal.saturating_add(1);

        match outcome {
            AttemptState::Succeeded => {
                summary.succeeded = summary.succeeded.saturating_add(1);
            }
            AttemptState::Failed => {
                summary.failed = summary.failed.saturating_add(1);
            }
            AttemptState::TimedOut => {
                summary.timed_out = summary.timed_out.saturating_add(1);
            }
            AttemptState::Cancelled => {
                summary.cancelled = summary.cancelled.saturating_add(1);
            }
            AttemptState::InProgress => {}
        }

        Ok(CompletionReceipt {
            attempt_id: id,
            cohort,
            outcome,
            terminal_at: at,
            authorization: AuthorizationState::NotEstablished,
        })
    }

    fn index_of(&self, id: AttemptId) -> Result<usize, AttemptError> {
        self.attempts
            .iter()
            .position(|attempt| attempt.id == id)
            .ok_or(AttemptError::AttemptNotFound)
    }

    fn note_clock_regression(&mut self, cohort: AttemptCohort) {
        let summary = &mut self.summaries[cohort.index()];
        summary.clock_regressions = summary.clock_regressions.saturating_add(1);
    }
}

impl Default for AttemptLedger {
    fn default() -> Self {
        Self::new(DEFAULT_ATTEMPT_LEDGER_CAPACITY).unwrap_or_else(|_| Self {
            capacity: DEFAULT_ATTEMPT_LEDGER_CAPACITY,
            attempts: Vec::new(),
            next_attempt_id: 1,
            summaries: [CohortSummary::default(), CohortSummary::default()],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    enum FakeStep {
        Advertise(Vec<RawAdvertisement>),
        Fail(ProviderError),
    }

    struct FakeMdns {
        steps: VecDeque<FakeStep>,
    }

    impl FakeMdns {
        fn new(steps: Vec<FakeStep>) -> Self {
            Self {
                steps: steps.into(),
            }
        }
    }

    impl DnsSdMdnsProvider for FakeMdns {
        fn synthetic_safe(&self) -> bool {
            true
        }

        fn poll(
            &mut self,
            _request: &ProviderRequest,
            output: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            match self.steps.pop_front() {
                Some(FakeStep::Fail(error)) => Err(error),
                Some(FakeStep::Advertise(advertisements)) => {
                    for advertisement in advertisements {
                        output.push(advertisement)?;
                    }
                    Ok(())
                }
                None => Ok(()),
            }
        }
    }

    fn raw(
        address: &str,
        port: u32,
        interface: Option<RawInterface>,
        ttl_secs: u32,
        observed_at: Instant,
    ) -> RawAdvertisement {
        RawAdvertisement {
            address: address.to_owned(),
            port,
            interface,
            ttl_secs,
            observed_at,
        }
    }

    fn service_with(
        steps: Vec<FakeStep>,
        peers: Vec<ConfiguredPeer>,
    ) -> DiscoveryService<FakeMdns> {
        let fallback = ConfiguredPeerFallback::new(peers).unwrap();
        DiscoveryService::new(FakeMdns::new(steps), fallback)
    }

    fn tick(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    #[test]
    fn malformed_candidates_are_rejected_and_fallback_is_used() {
        let base = Instant::now();
        let now = base + Duration::from_secs(10);

        let bad = vec![
            raw("not-an-ip", 443, None, 30, now),
            raw("127.0.0.1", 0, None, 30, now),
            raw("127.0.0.1", 65_536, None, 30, now),
            raw("127.0.0.1", 443, None, 0, now),
            raw("127.0.0.1", 443, None, MAX_CANDIDATE_TTL_SECS + 1, now),
            raw("fe80::1", 443, None, 30, now),
            raw(
                "127.0.0.1",
                443,
                Some(RawInterface::new(Some(String::new()), None)),
                30,
                now,
            ),
            raw("127.0.0.1", 443, None, 30, now + Duration::from_secs(1)),
            raw("127.0.0.1", 443, None, 1, now - Duration::from_secs(2)),
        ];
        let bad_count = bad.len();

        let mut service = service_with(
            vec![FakeStep::Advertise(bad)],
            vec![ConfiguredPeer::new("127.0.0.1", 9443, None, 30)],
        );

        let report = service.refresh(now).unwrap();
        assert_eq!(report.primary_status, ProviderPollStatus::Ok);
        assert_eq!(report.primary_rejected, bad_count);
        assert!(report.fallback_used);
        assert_eq!(report.fallback_status, ProviderPollStatus::Ok);
        assert_eq!(report.accepted_candidates, 1);

        let route = &service.routes()[0];
        assert_eq!(
            route.candidate().source(),
            CandidateSource::ConfiguredPeerHint
        );
        assert_eq!(route.candidate().port(), 9443);
    }

    #[test]
    fn ipv6_link_local_requires_valid_scope() {
        let now = Instant::now();

        let missing = raw("fe80::1234", 443, None, 30, now);
        assert_eq!(
            validate_advertisement(&missing, CandidateSource::DnsSdMdnsHint, now).unwrap_err(),
            ValidationError::MissingInterfaceScope
        );

        let zero_index = raw("fe80::1234", 443, Some(RawInterface::indexed(0)), 30, now);
        assert_eq!(
            validate_advertisement(&zero_index, CandidateSource::DnsSdMdnsHint, now).unwrap_err(),
            ValidationError::InvalidInterfaceIndex
        );

        let scoped = raw(
            "fe80::1234",
            443,
            Some(RawInterface::new(Some("eth0".to_owned()), Some(7))),
            30,
            now,
        );
        let candidate =
            validate_advertisement(&scoped, CandidateSource::DnsSdMdnsHint, now).unwrap();
        assert_eq!(candidate.interface().unwrap().name(), Some("eth0"));
        assert_eq!(candidate.interface().unwrap().index(), Some(7));

        let multicast = raw("ff02::1", 443, Some(RawInterface::indexed(7)), 30, now);
        assert_eq!(
            validate_advertisement(&multicast, CandidateSource::DnsSdMdnsHint, now).unwrap_err(),
            ValidationError::InvalidAddress
        );

        let global = raw("2001:db8::1", 443, None, 30, now);
        assert!(validate_advertisement(&global, CandidateSource::DnsSdMdnsHint, now).is_ok());
    }

    #[test]
    fn configured_fallback_handles_provider_failure() {
        let now = Instant::now();
        let mut service = service_with(
            vec![FakeStep::Fail(ProviderError::Unavailable)],
            vec![
                ConfiguredPeer::new("127.0.0.1", 9001, None, 30),
                ConfiguredPeer::new("127.0.0.1", 9000, None, 30),
            ],
        );

        let report = service.refresh(now).unwrap();
        assert_eq!(
            report.primary_status,
            ProviderPollStatus::Failed(ProviderError::Unavailable)
        );
        assert!(report.fallback_used);
        assert_eq!(report.accepted_candidates, 2);
        assert!(service
            .routes()
            .iter()
            .all(|route| route.candidate().source() == CandidateSource::ConfiguredPeerHint));
    }

    #[test]
    fn duplicate_candidates_merge_without_extending_expiry() {
        let now = Instant::now();
        let mut service = service_with(
            vec![FakeStep::Advertise(vec![
                raw("127.0.0.1", 9000, None, 30, now),
                raw("127.0.0.1", 9000, None, 10, now),
                raw("127.0.0.1", 9000, None, 20, now),
            ])],
            Vec::new(),
        );

        let report = service.refresh(now).unwrap();
        assert_eq!(report.accepted_candidates, 1);
        assert_eq!(report.duplicates_merged, 2);
        assert_eq!(
            service.routes()[0].candidate().expires_at(),
            now + Duration::from_secs(10)
        );
    }

    #[test]
    fn ranking_is_deterministic_regardless_of_provider_order() {
        let now = Instant::now();
        let a = raw("127.0.0.1", 9001, None, 30, now);
        let b = raw("127.0.0.1", 9000, None, 30, now);

        let mut first = service_with(
            vec![FakeStep::Advertise(vec![a.clone(), b.clone()])],
            Vec::new(),
        );
        let mut second = service_with(vec![FakeStep::Advertise(vec![b, a])], Vec::new());

        first.refresh(now).unwrap();
        second.refresh(now).unwrap();

        let first_ports: Vec<u16> = first
            .routes()
            .iter()
            .map(|route| route.candidate().port())
            .collect();
        let second_ports: Vec<u16> = second
            .routes()
            .iter()
            .map(|route| route.candidate().port())
            .collect();

        assert_eq!(first_ports, vec![9000, 9001]);
        assert_eq!(first_ports, second_ports);
    }

    #[test]
    fn stale_and_old_generation_routes_are_rejected_on_connect() {
        let base = Instant::now();
        let now = base + Duration::from_secs(10);

        let first = raw("127.0.0.1", 9000, None, 2, now);
        let second = raw("127.0.0.1", 9001, None, 2, now + Duration::from_secs(1));

        let mut service = service_with(
            vec![
                FakeStep::Advertise(vec![first]),
                FakeStep::Advertise(vec![second]),
            ],
            Vec::new(),
        );

        assert_eq!(service.refresh(now).unwrap().generation, 1);
        let old_handle = service.best_route(now).unwrap();

        let permit = service.prepare_connect(&old_handle, now).unwrap();
        assert_eq!(permit.authorization(), AuthorizationState::NotEstablished);

        assert_eq!(
            service
                .refresh(now + Duration::from_secs(1))
                .unwrap()
                .generation,
            2
        );
        assert_eq!(
            service
                .prepare_connect(&old_handle, now + Duration::from_secs(1))
                .unwrap_err(),
            RouteError::StaleRouteGeneration
        );

        let current = service.best_route(now + Duration::from_secs(1)).unwrap();
        assert!(service
            .prepare_connect(&current, now + Duration::from_secs(2))
            .is_ok());
        assert_eq!(
            service
                .prepare_connect(&current, now + Duration::from_secs(3))
                .unwrap_err(),
            RouteError::ExpiredRoute
        );
    }

    #[test]
    fn clock_regression_is_rejected_without_fabricating_progress() {
        let base = Instant::now();
        let now = base + Duration::from_secs(10);

        let mut service = service_with(
            vec![
                FakeStep::Advertise(Vec::new()),
                FakeStep::Advertise(Vec::new()),
            ],
            Vec::new(),
        );
        service.refresh(now).unwrap();
        assert_eq!(
            service.refresh(now - Duration::from_secs(1)).unwrap_err(),
            DiscoveryError::ClockRegression
        );

        let mut ledger = AttemptLedger::new(8).unwrap();
        let id = ledger.begin_attempt(AttemptCohort::Cold, 1, now).unwrap();
        ledger
            .begin_stage(id, AttemptStage::Connect, now + Duration::from_secs(1))
            .unwrap();

        assert_eq!(
            ledger
                .begin_stage(id, AttemptStage::Transport, now)
                .unwrap_err(),
            AttemptError::ClockRegression
        );
        assert_eq!(ledger.summary(AttemptCohort::Cold).clock_regressions, 1);
        assert_eq!(ledger.record(id).unwrap().state(), AttemptState::InProgress);

        ledger
            .finish_timeout(id, now + Duration::from_secs(2))
            .unwrap();
        assert_eq!(ledger.summary(AttemptCohort::Cold).terminal, 1);
    }

    #[test]
    fn attempt_denominator_counts_every_terminal_outcome() {
        let base = Instant::now();
        let now = base + Duration::from_secs(10);
        let mut ledger = AttemptLedger::new(6).unwrap();

        let cold_success = ledger.begin_attempt(AttemptCohort::Cold, 7, now).unwrap();
        assert_eq!(
            ledger
                .record(cold_success)
                .unwrap()
                .stage_duration(AttemptStage::Connect),
            None
        );

        ledger
            .begin_stage(cold_success, AttemptStage::Connect, now)
            .unwrap();
        assert_eq!(
            ledger
                .record(cold_success)
                .unwrap()
                .stage_duration(AttemptStage::Connect),
            None
        );

        ledger
            .end_stage(
                cold_success,
                AttemptStage::Connect,
                now + Duration::from_secs(1),
            )
            .unwrap();
        assert_eq!(
            ledger
                .record(cold_success)
                .unwrap()
                .stage_duration(AttemptStage::Connect),
            Some(Duration::from_secs(1))
        );

        let receipt = ledger
            .finish_success(
                cold_success,
                now + Duration::from_secs(2),
                AttemptSuccessEvidence {
                    route_generation: 7,
                    kind: SuccessKind::TransportEstablished,
                },
            )
            .unwrap();
        assert_eq!(receipt.outcome, AttemptState::Succeeded);
        assert_eq!(receipt.authorization, AuthorizationState::NotEstablished);
        assert_eq!(
            ledger.record(cold_success).unwrap().terminal_duration(),
            Some(Duration::from_secs(2))
        );

        let cold_failure = ledger.begin_attempt(AttemptCohort::Cold, 7, now).unwrap();
        ledger
            .finish_failure(
                cold_failure,
                now + Duration::from_secs(1),
                FailureKind::ConnectFailed,
            )
            .unwrap();

        let cold_timeout = ledger.begin_attempt(AttemptCohort::Cold, 7, now).unwrap();
        ledger
            .finish_timeout(cold_timeout, now + Duration::from_secs(1))
            .unwrap();

        let cold_cancel = ledger.begin_attempt(AttemptCohort::Cold, 7, now).unwrap();
        ledger
            .finish_cancelled(cold_cancel, now + Duration::from_secs(1))
            .unwrap();

        let warm_success = ledger.begin_attempt(AttemptCohort::Warm, 7, now).unwrap();
        ledger
            .finish_success(
                warm_success,
                now + Duration::from_secs(1),
                AttemptSuccessEvidence {
                    route_generation: 7,
                    kind: SuccessKind::ApplicationReady,
                },
            )
            .unwrap();

        let warm_failure = ledger.begin_attempt(AttemptCohort::Warm, 7, now).unwrap();
        ledger
            .finish_failure(
                warm_failure,
                now + Duration::from_secs(1),
                FailureKind::ProtocolFailed,
            )
            .unwrap();

        assert_eq!(
            ledger
                .finish_failure(
                    warm_failure,
                    now + Duration::from_secs(2),
                    FailureKind::Internal,
                )
                .unwrap_err(),
            AttemptError::AlreadyCompleted
        );

        let cold = ledger.summary(AttemptCohort::Cold);
        assert_eq!(cold.started, 4);
        assert_eq!(cold.succeeded, 1);
        assert_eq!(cold.failed, 1);
        assert_eq!(cold.timed_out, 1);
        assert_eq!(cold.cancelled, 1);
        assert_eq!(cold.in_progress, 0);
        assert_eq!(cold.terminal_denominator(), 4);
        assert_eq!(
            cold.success_ratio(),
            Some(AttemptRatio {
                numerator: 1,
                denominator: 4,
            })
        );
        assert_eq!(cold.completed_stage_intervals, 1);

        let warm = ledger.summary(AttemptCohort::Warm);
        assert_eq!(warm.started, 2);
        assert_eq!(warm.terminal_denominator(), 2);
        assert_eq!(
            warm.success_ratio(),
            Some(AttemptRatio {
                numerator: 1,
                denominator: 2,
            })
        );

        assert!(ledger.len() <= ledger.capacity());
        assert_eq!(cold.evicted, 0);
        assert!(ledger.record(cold_success).is_some());
    }

    #[test]
    fn later_benchmark_sample_gate_requires_100_per_cohort() {
        let base = Instant::now();
        let mut ledger = AttemptLedger::new(256).unwrap();

        for index in 0..MIN_BENCHMARK_SAMPLES_PER_COHORT {
            let id = ledger
                .begin_attempt(AttemptCohort::Cold, 1, tick(base, index.saturating_mul(3)))
                .unwrap();
            ledger
                .finish_success(
                    id,
                    tick(base, index.saturating_mul(3).saturating_add(1)),
                    AttemptSuccessEvidence {
                        route_generation: 1,
                        kind: SuccessKind::TransportEstablished,
                    },
                )
                .unwrap();
        }

        for index in 0..(MIN_BENCHMARK_SAMPLES_PER_COHORT - 1) {
            let id = ledger
                .begin_attempt(AttemptCohort::Warm, 1, tick(base, index.saturating_mul(3)))
                .unwrap();
            ledger
                .finish_success(
                    id,
                    tick(base, index.saturating_mul(3).saturating_add(1)),
                    AttemptSuccessEvidence {
                        route_generation: 1,
                        kind: SuccessKind::TransportEstablished,
                    },
                )
                .unwrap();
        }

        let status = ledger.benchmark_sample_status();
        assert_eq!(status.required_per_cohort, 100);
        assert_eq!(status.cold.terminal, 100);
        assert_eq!(status.warm.terminal, 99);
        assert!(!status.minimum_samples_met());

        let id = ledger
            .begin_attempt(AttemptCohort::Warm, 1, tick(base, 1_000))
            .unwrap();
        ledger
            .finish_success(
                id,
                tick(base, 1_001),
                AttemptSuccessEvidence {
                    route_generation: 1,
                    kind: SuccessKind::TransportEstablished,
                },
            )
            .unwrap();

        let status = ledger.benchmark_sample_status();
        assert_eq!(status.warm.terminal, 100);
        assert!(status.minimum_samples_met());
    }

    struct FloodMdns;

    impl DnsSdMdnsProvider for FloodMdns {
        fn synthetic_safe(&self) -> bool {
            true
        }

        fn poll(
            &mut self,
            request: &ProviderRequest,
            output: &mut dyn ProviderOutput,
        ) -> Result<(), ProviderError> {
            for index in 0..=MAX_PROVIDER_ADVERTISEMENTS {
                output.push(raw(
                    "127.0.0.1",
                    10_000 + index as u32,
                    None,
                    30,
                    request.now,
                ))?;
            }
            Ok(())
        }
    }

    #[test]
    fn provider_output_is_bounded_and_falls_back() {
        let now = Instant::now();
        let fallback =
            ConfiguredPeerFallback::new(vec![ConfiguredPeer::new("127.0.0.1", 9443, None, 30)])
                .unwrap();
        let mut service = DiscoveryService::new(FloodMdns, fallback);

        let report = service.refresh(now).unwrap();
        assert_eq!(
            report.primary_status,
            ProviderPollStatus::Failed(ProviderError::OutputLimitExceeded)
        );
        assert!(report.fallback_used);
        assert_eq!(report.accepted_candidates, 1);
    }
}
pub mod capture;

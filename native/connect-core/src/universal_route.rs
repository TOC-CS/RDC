//! Transport-neutral selection of bounded route hints. No authentication,
//! enrollment, permission, socket creation, or retry is performed here.
//! Native IP retains the discovery cache's opaque handle; the existing
//! capture/connector must independently prepare and authenticate it.
use crate::device_profile::{ConnectionMode, DeviceProfile};
use crate::PeerId;
use rdc_fc1_discovery::RouteHandle;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_ROUTES: usize = 64;
pub const MAX_ROUTE_AGE: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Transport {
    Ip,
    Bluetooth,
    Usb,
    ExistingGateway,
}

/// A route is bound to an exact target, transport peer and connection mode.
/// A bridge cannot impersonate the downstream target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteBinding {
    peer: PeerId,
    target: PeerId,
    mode: ConnectionMode,
    adapter: Option<String>,
}

impl RouteBinding {
    /// Profile metadata remains a claim, not authenticated evidence.
    pub fn from_profile(profile: &DeviceProfile) -> Result<Self, RouteError> {
        profile
            .validate(profile.transport_peer)
            .map_err(|_| RouteError::InvalidBinding)?;
        Ok(Self {
            peer: profile.transport_peer,
            target: profile.target,
            mode: profile.mode,
            adapter: profile.adapter_id.clone(),
        })
    }
    pub fn peer(&self) -> PeerId {
        self.peer
    }
    pub fn target(&self) -> PeerId {
        self.target
    }
    pub fn mode(&self) -> ConnectionMode {
        self.mode
    }
    pub fn adapter(&self) -> Option<&str> {
        self.adapter.as_deref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoutePath {
    /// Existing native discovery handle, never an invented endpoint/permit.
    NativeIp(RouteHandle),
    /// Non-secret, adapter-local correlation identifier. No connector,
    /// capability claim or permission is implied by this descriptor.
    AdapterHint {
        transport: Transport,
        locator: [u8; 32],
    },
}

impl RoutePath {
    pub fn transport(&self) -> Transport {
        match self {
            Self::NativeIp(_) => Transport::Ip,
            Self::AdapterHint { transport, .. } => *transport,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteObservation {
    pub id: [u8; 32],
    pub binding: RouteBinding,
    pub path: RoutePath,
    pub observed_at: Instant,
    pub expires_at: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteError {
    InvalidBinding,
    InvalidObservation,
    Capacity,
    Duplicate,
    InvalidPolicy,
    ClockRegression,
    StaleSnapshot,
    Deadline,
    NoRoute,
    Exhausted,
}

#[derive(Debug)]
pub enum NativeRouteError {
    Directory(RouteError),
    Capture(crate::route_capture::Error),
}
impl From<RouteError> for NativeRouteError {
    fn from(error: RouteError) -> Self {
        Self::Directory(error)
    }
}

/// The caller specifies allowed transports in exact preference order.
/// No implicit alternative transport or gateway is ever inserted.
#[derive(Clone, Debug)]
pub struct RoutePolicy(Vec<Transport>);

impl RoutePolicy {
    pub fn new(preference: Vec<Transport>) -> Result<Self, RouteError> {
        if preference.is_empty()
            || preference.len() > 4
            || preference.iter().collect::<BTreeSet<_>>().len() != preference.len()
        {
            return Err(RouteError::InvalidPolicy);
        }
        Ok(Self(preference))
    }
}

#[derive(Debug)]
struct Incarnation;
/// An opaque hint from one particular directory and snapshot. Does not grant
/// permission to connect, and cannot be converted into a wire permit.
#[derive(Clone, Debug)]
pub struct SelectedRoute {
    incarnation: Arc<Incarnation>,
    epoch: u64,
    observation: RouteObservation,
    deadline: Instant,
}

impl SelectedRoute {
    pub fn observation(&self) -> &RouteObservation {
        &self.observation
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Process-local directory generation, not a remote identity or grant.
    pub(crate) fn snapshot_generation(&self) -> u64 {
        self.epoch
    }

    /// Compare the entire selected path, including locator/handle, snapshot
    /// incarnation and effective deadline. A matching target alone is insufficient.
    pub(crate) fn same_selection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.incarnation, &other.incarnation)
            && self.epoch == other.epoch
            && self.observation == other.observation
            && self.deadline == other.deadline
    }
}

/// A bounded host-owned snapshot; replacing it invalidates all earlier hints.
/// Callers must publish observations only from their approved discovery scope.
pub struct RouteDirectory {
    incarnation: Arc<Incarnation>,
    epoch: u64,
    clock: Option<Instant>,
    stopped: bool,
    observations: Vec<RouteObservation>,
}

impl Default for RouteDirectory {
    fn default() -> Self {
        Self::new()
    }
}

impl RouteDirectory {
    pub fn new() -> Self {
        Self {
            incarnation: Arc::new(Incarnation),
            epoch: 0,
            clock: None,
            stopped: false,
            observations: Vec::new(),
        }
    }

    fn observe_clock(&mut self, now: Instant) -> Result<(), RouteError> {
        if self.stopped {
            return Err(RouteError::Exhausted);
        }
        if self.clock.is_some_and(|floor| now < floor) {
            self.stopped = true;
            self.observations.clear();
            return Err(RouteError::ClockRegression);
        }
        self.clock = Some(now);
        Ok(())
    }

    /// All-or-nothing refresh. Expired, future-dated, ambiguous, or malformed
    /// observations refuse the entire batch. An empty refresh clears routes.
    /// Failed validation leaves the prior snapshot unchanged.
    pub fn replace(
        &mut self,
        observations: Vec<RouteObservation>,
        now: Instant,
    ) -> Result<u64, RouteError> {
        self.observe_clock(now)?;
        if observations.len() > MAX_ROUTES {
            return Err(RouteError::Capacity);
        }
        let mut ids = BTreeSet::new();
        for r in &observations {
            if r.id == [0; 32]
                || r.observed_at > now
                || r.expires_at <= now
                || r.expires_at
                    .checked_duration_since(r.observed_at)
                    .is_none_or(|age| age > MAX_ROUTE_AGE)
            {
                return Err(RouteError::InvalidObservation);
            }
            if !ids.insert(r.id) {
                return Err(RouteError::Duplicate);
            }
            match &r.path {
                RoutePath::NativeIp(h)
                    if r.binding.mode == ConnectionMode::NativePeer
                        && h.generation() != 0
                        && r.expires_at <= h.expires_at() => {}
                RoutePath::AdapterHint { transport, locator }
                    if *locator != [0; 32]
                        && (r.binding.mode != ConnectionMode::NativePeer
                            || *transport != Transport::Ip) => {}
                _ => return Err(RouteError::InvalidObservation),
            }
        }
        let Some(epoch) = self.epoch.checked_add(1) else {
            self.stopped = true;
            self.observations.clear();
            return Err(RouteError::Exhausted);
        };
        self.observations = observations;
        self.epoch = epoch;
        Ok(epoch)
    }

    /// Build a snapshot from the existing native capture cache and explicitly
    /// supplied non-IP-native adapter hints. Native route IDs preserve the
    /// discovery ranking and are scoped to this snapshot, not device IDs.
    /// Discovery target association remains a host hint; TLS/pairing still
    /// establish the actual peer. No provider poll or connector is invoked.
    pub fn replace_native_discovery<P: rdc_fc1_discovery::DnsSdMdnsProvider>(
        &mut self,
        capture: &mut crate::route_capture::ConnectionCapture<P>,
        binding: &RouteBinding,
        mut other: Vec<RouteObservation>,
        now: Instant,
    ) -> Result<u64, NativeRouteError> {
        if binding.mode != ConnectionMode::NativePeer || binding.peer != binding.target {
            return Err(RouteError::InvalidBinding.into());
        }
        if other
            .iter()
            .any(|r| matches!(&r.path, RoutePath::NativeIp(_)))
        {
            return Err(RouteError::InvalidObservation.into());
        }
        let hints = capture
            .native_hints(now)
            .map_err(NativeRouteError::Capture)?;
        if other.len().saturating_add(hints.len()) > MAX_ROUTES {
            return Err(RouteError::Capacity.into());
        }
        for (index, (handle, observed_at)) in hints.into_iter().enumerate() {
            let mut id = [0u8; 32];
            id[..8].copy_from_slice(&((index + 1) as u64).to_be_bytes());
            let expires_at = handle.expires_at().min(observed_at + MAX_ROUTE_AGE);
            if expires_at <= now {
                continue;
            }
            other.push(RouteObservation {
                id,
                binding: binding.clone(),
                path: RoutePath::NativeIp(handle),
                observed_at,
                expires_at,
            });
        }
        self.replace(other, now).map_err(Into::into)
    }

    /// Revalidate exact selected binding and originating native cache before
    /// returning its opaque handle and capped deadline. The caller must pass
    /// these into the existing capture/attempt pipeline, which rechecks the
    /// cache and retains all pairing, timing and single-use dispatch gates.
    /// This method never issues a permit or falls back to an adapter hint.
    pub fn resolve_native<P: rdc_fc1_discovery::DnsSdMdnsProvider>(
        &mut self,
        selected: &SelectedRoute,
        binding: &RouteBinding,
        capture: &mut crate::route_capture::ConnectionCapture<P>,
        context: crate::route_capture::AttemptContext,
        now: Instant,
    ) -> Result<(RouteHandle, Instant), NativeRouteError> {
        self.revalidate(selected, binding, now)?;
        if binding.mode != ConnectionMode::NativePeer
            || binding.peer != context.target_id
            || binding.target != context.target_id
            || context.peer_id == [0; 32]
            || context.peer_id == context.target_id
            || context.authority_generation == 0
        {
            return Err(RouteError::InvalidBinding.into());
        }
        let RoutePath::NativeIp(handle) = &selected.observation.path else {
            return Err(RouteError::InvalidObservation.into());
        };
        capture
            .validate_native_hint(handle, now)
            .map_err(NativeRouteError::Capture)?;
        Ok((handle.clone(), selected.deadline))
    }

    /// Exact target/mode/adapter match, caller's transport order, then stable
    /// route ID ordering. Selection performs no I/O and never implies Ready.
    pub fn select(
        &mut self,
        binding: &RouteBinding,
        policy: &RoutePolicy,
        now: Instant,
        deadline: Instant,
    ) -> Result<SelectedRoute, RouteError> {
        self.observe_clock(now)?;
        if now >= deadline {
            return Err(RouteError::Deadline);
        }
        for transport in &policy.0 {
            if let Some(r) = self
                .observations
                .iter()
                .filter(|r| {
                    &r.binding == binding && r.path.transport() == *transport && now < r.expires_at
                })
                .min_by_key(|r| r.id)
            {
                return Ok(SelectedRoute {
                    incarnation: Arc::clone(&self.incarnation),
                    epoch: self.epoch,
                    observation: r.clone(),
                    deadline: deadline.min(r.expires_at),
                });
            }
        }
        Err(RouteError::NoRoute)
    }

    /// Immediately before handing the hint to the existing trusted adapter,
    /// verify the exact directory, epoch, binding, and effective deadline.
    /// Existing native capture must separately revalidate its RouteHandle.
    pub fn revalidate(
        &mut self,
        selected: &SelectedRoute,
        binding: &RouteBinding,
        now: Instant,
    ) -> Result<(), RouteError> {
        self.observe_clock(now)?;
        if !Arc::ptr_eq(&self.incarnation, &selected.incarnation) || self.epoch != selected.epoch {
            return Err(RouteError::StaleSnapshot);
        }
        if &selected.observation.binding != binding {
            return Err(RouteError::InvalidBinding);
        }
        if now >= selected.deadline {
            return Err(RouteError::Deadline);
        }
        if !self.observations.contains(&selected.observation) {
            return Err(RouteError::StaleSnapshot);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_profile::PROFILE_SCHEMA;

    fn binding(peer: u8, target: u8, mode: ConnectionMode) -> RouteBinding {
        RouteBinding::from_profile(&DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: [peer; 32],
            target: [target; 32],
            mode,
            os_family: "macos".into(),
            os_version: "26".into(),
            architecture: "arm64".into(),
            device_family: "fixture".into(),
            adapter_id: (mode != ConnectionMode::NativePeer).then(|| "test-adapter".into()),
            capabilities: vec![],
        })
        .unwrap()
    }
    fn hint(id: u8, binding: RouteBinding, transport: Transport, now: Instant) -> RouteObservation {
        RouteObservation {
            id: [id; 32],
            binding,
            path: RoutePath::AdapterHint {
                transport,
                locator: [9; 32],
            },
            observed_at: now,
            expires_at: now + Duration::from_secs(10),
        }
    }
    #[test]
    fn exact_target_and_mode_prevent_bridge_or_peer_substitution() {
        let now = Instant::now();
        let mut d = RouteDirectory::new();
        let direct = binding(1, 2, ConnectionMode::DirectAdapter);
        let bridge = binding(1, 2, ConnectionMode::CompanionBridge);
        let other = binding(1, 3, ConnectionMode::DirectAdapter);
        d.replace(
            vec![
                hint(1, bridge.clone(), Transport::Bluetooth, now),
                hint(2, other, Transport::Bluetooth, now),
                hint(3, direct.clone(), Transport::Usb, now),
            ],
            now,
        )
        .unwrap();
        let p = RoutePolicy::new(vec![Transport::Bluetooth]).unwrap();
        assert!(matches!(
            d.select(&direct, &p, now, now + MAX_ROUTE_AGE),
            Err(RouteError::NoRoute)
        ));
        let s = d.select(&bridge, &p, now, now + MAX_ROUTE_AGE).unwrap();
        assert_eq!(s.observation().id, [1; 32]);
        assert_eq!(
            d.revalidate(&s, &direct, now),
            Err(RouteError::InvalidBinding)
        );
    }
    #[test]
    fn explicit_preferences_never_insert_gateway_and_choose_stable_id() {
        let now = Instant::now();
        let mut d = RouteDirectory::new();
        let b = binding(1, 2, ConnectionMode::DirectAdapter);
        d.replace(
            vec![
                hint(4, b.clone(), Transport::Usb, now),
                hint(1, b.clone(), Transport::ExistingGateway, now),
                hint(3, b.clone(), Transport::Bluetooth, now),
                hint(2, b.clone(), Transport::Bluetooth, now),
            ],
            now,
        )
        .unwrap();
        let p = RoutePolicy::new(vec![Transport::Usb, Transport::Bluetooth]).unwrap();
        assert_eq!(
            d.select(&b, &p, now, now + MAX_ROUTE_AGE)
                .unwrap()
                .observation()
                .id,
            [4; 32]
        );
        let p = RoutePolicy::new(vec![Transport::Bluetooth]).unwrap();
        assert_eq!(
            d.select(&b, &p, now, now + MAX_ROUTE_AGE)
                .unwrap()
                .observation()
                .id,
            [2; 32]
        );
        let p = RoutePolicy::new(vec![Transport::Ip]).unwrap();
        assert!(matches!(
            d.select(&b, &p, now, now + MAX_ROUTE_AGE),
            Err(RouteError::NoRoute)
        ));
    }
    #[test]
    fn replace_is_atomic_and_rejects_foreign_or_stale_handles() {
        let now = Instant::now();
        let mut d = RouteDirectory::new();
        let mut foreign = RouteDirectory::new();
        let b = binding(1, 2, ConnectionMode::DirectAdapter);
        let r = hint(1, b.clone(), Transport::Usb, now);
        d.replace(vec![r.clone()], now).unwrap();
        foreign.replace(vec![r.clone()], now).unwrap();
        let p = RoutePolicy::new(vec![Transport::Usb]).unwrap();
        let s = d.select(&b, &p, now, now + MAX_ROUTE_AGE).unwrap();
        assert_eq!(
            foreign.revalidate(&s, &b, now),
            Err(RouteError::StaleSnapshot)
        );
        assert_eq!(
            d.replace(vec![r.clone(), r.clone()], now),
            Err(RouteError::Duplicate)
        );
        assert_eq!(d.revalidate(&s, &b, now), Ok(()));
        d.replace(vec![r], now).unwrap();
        assert_eq!(d.revalidate(&s, &b, now), Err(RouteError::StaleSnapshot));
    }
    #[test]
    fn deadline_and_regressing_clock_fail_closed() {
        let now = Instant::now();
        let mut d = RouteDirectory::new();
        let b = binding(1, 2, ConnectionMode::DirectAdapter);
        d.replace(vec![hint(1, b.clone(), Transport::Usb, now)], now)
            .unwrap();
        let p = RoutePolicy::new(vec![Transport::Usb]).unwrap();
        let s = d.select(&b, &p, now, now + Duration::from_secs(2)).unwrap();
        assert_eq!(s.deadline(), now + Duration::from_secs(2));
        assert_eq!(
            d.revalidate(&s, &b, s.deadline()),
            Err(RouteError::Deadline)
        );
        assert_eq!(d.revalidate(&s, &b, now), Err(RouteError::ClockRegression));
        assert!(matches!(
            d.select(
                &b,
                &p,
                now + MAX_ROUTE_AGE,
                now + MAX_ROUTE_AGE + Duration::from_secs(1)
            ),
            Err(RouteError::Exhausted)
        ));
    }
    #[test]
    fn malformed_and_unbounded_observations_refuse() {
        let now = Instant::now();
        let mut d = RouteDirectory::new();
        let b = binding(1, 2, ConnectionMode::DirectAdapter);
        let r = hint(1, b, Transport::Usb, now);
        assert_eq!(
            d.replace(vec![r.clone(); MAX_ROUTES + 1], now),
            Err(RouteError::Capacity)
        );
        let mut future = r.clone();
        future.observed_at = now + Duration::from_secs(1);
        assert_eq!(
            d.replace(vec![future], now),
            Err(RouteError::InvalidObservation)
        );
        let mut long = r;
        long.expires_at = now + MAX_ROUTE_AGE + Duration::from_secs(1);
        assert_eq!(
            d.replace(vec![long], now),
            Err(RouteError::InvalidObservation)
        );
        let native = binding(1, 1, ConnectionMode::NativePeer);
        assert_eq!(
            d.replace(vec![hint(1, native, Transport::Ip, now)], now),
            Err(RouteError::InvalidObservation)
        );
        assert!(RoutePolicy::new(vec![Transport::Usb, Transport::Usb]).is_err());
        assert!(RoutePolicy::new(vec![]).is_err());
    }
}

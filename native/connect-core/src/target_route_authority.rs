//! FC4 synthetic target-route authorization boundary. No transport, persistence,
//! grant creation, or vendor availability claim. The trusted host must supply
//! current durable authority and authenticated route observations at each use.
//! A profile advertised by discovery or a remote peer cannot establish either.
#![forbid(unsafe_code)]

use crate::device_profile::{ConnectionMode, DeviceProfile, ProfileError};
use crate::pairing::{AuthorityRecord, AuthorityRecordDigest, Capability, Generation, LeafPin};
use crate::universal_route::{RouteBinding, RouteDirectory, RouteError, SelectedRoute};
use crate::PeerId;
use std::time::Instant;

/// Exact route identity. An adapter change or route epoch change invalidates
/// the prior approval even when the physical target stays the same.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteIdentity {
    pub transport_peer: PeerId,
    pub target: PeerId,
    pub mode: ConnectionMode,
    pub adapter_id: Option<String>,
    pub route_generation: u64,
}

impl RouteIdentity {
    pub fn from_profile(
        profile: &DeviceProfile,
        authenticated_peer: PeerId,
        route_generation: u64,
    ) -> Result<Self, RouteAuthorityError> {
        profile
            .validate(authenticated_peer)
            .map_err(RouteAuthorityError::Profile)?;
        if route_generation == 0 {
            return Err(RouteAuthorityError::InvalidEvidence);
        }
        Ok(Self {
            transport_peer: profile.transport_peer,
            target: profile.target,
            mode: profile.mode,
            adapter_id: profile.adapter_id.clone(),
            route_generation,
        })
    }
}

/// Exact evidence furnished by the trusted route adapter only after
/// authenticating the transport and verifying the target-specific route.
/// A nonzero binding is correlation data, not a cryptographic check here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedRoute {
    pub route: RouteIdentity,
    pub requester: PeerId,
    pub transport_pin: LeafPin,
    pub requester_pin: LeafPin,
    pub session_binding: [u8; 32],
    pub expires_at: Instant,
}

/// Host attestation of explicit owner approval of exact route and authority.
/// The host must not construct it from discovery metadata or remote claims.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovedRoute {
    pub route: RouteIdentity,
    pub authority: AuthorityRecordDigest,
    pub generation: Generation,
}

#[derive(Debug, Eq, PartialEq)]
pub enum RouteAuthorityError {
    Profile(ProfileError),
    Directory(RouteError),
    InvalidEvidence,
    Expired,
    RouteChanged,
    AuthorityMissing,
    AuthorityChanged,
    CapabilityDenied,
}

/// Exact request identity, supplied independently of the advertised route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouteRequest {
    pub target: PeerId,
    pub requester: PeerId,
}

/// A process-local owner approval for one exact directory selection.
/// This does not establish owner consent, authenticate a transport, or grant
/// any capability. Only the trusted host may construct it after explicit
/// consent to the actual selected path and current authority.
#[derive(Clone, Debug)]
pub struct SelectedRouteApproval {
    selection: SelectedRoute,
    approved: ApprovedRoute,
}

fn selected_identity(selection: &SelectedRoute) -> RouteIdentity {
    let b = &selection.observation().binding;
    RouteIdentity {
        transport_peer: b.peer(),
        target: b.target(),
        mode: b.mode(),
        adapter_id: b.adapter().map(str::to_owned),
        route_generation: selection.snapshot_generation(),
    }
}

impl SelectedRouteApproval {
    /// Bind genuine owner approval to a currently valid exact selection.
    pub fn from_trusted_adapter(
        directory: &mut RouteDirectory,
        selection: &SelectedRoute,
        approved: ApprovedRoute,
        now: Instant,
    ) -> Result<Self, RouteAuthorityError> {
        directory
            .revalidate(selection, &selection.observation().binding, now)
            .map_err(RouteAuthorityError::Directory)?;
        if approved.route != selected_identity(selection)
            || approved.generation.0 == 0
            || approved.authority.0 == [0; 32]
        {
            return Err(RouteAuthorityError::RouteChanged);
        }
        Ok(Self {
            selection: selection.clone(),
            approved,
        })
    }
}

/// Owned, opaque correlation of authenticated evidence to an exact selection.
/// Only the trusted adapter may bind evidence after authenticating that path,
/// peer, target and channel. This constructor does not authenticate anything.
pub struct VerifiedSelection {
    selection: SelectedRoute,
    route: VerifiedRoute,
}

impl VerifiedSelection {
    /// Read-only bound deadline. The exact route and live authority must still
    /// be revalidated before use; this exposes no mutable evidence.
    pub(crate) fn expires_at(&self) -> Instant {
        self.route.expires_at.min(self.selection.deadline())
    }

    pub fn from_trusted_adapter(
        directory: &mut RouteDirectory,
        selection: &SelectedRoute,
        route: VerifiedRoute,
        now: Instant,
    ) -> Result<Self, RouteAuthorityError> {
        directory
            .revalidate(selection, &selection.observation().binding, now)
            .map_err(RouteAuthorityError::Directory)?;
        if route.route != selected_identity(selection) {
            return Err(RouteAuthorityError::RouteChanged);
        }
        if now >= route.expires_at {
            return Err(RouteAuthorityError::Expired);
        }
        if route.session_binding == [0; 32] {
            return Err(RouteAuthorityError::InvalidEvidence);
        }
        Ok(Self {
            selection: selection.clone(),
            route,
        })
    }
}

/// Independently obtained live channel binding and current authority are
/// required at every operation. No permission is cached in the result.
pub struct SelectedRouteUse<'a> {
    pub profile: &'a DeviceProfile,
    pub request: RouteRequest,
    pub current: Option<&'a AuthorityRecord>,
    pub capability: Capability,
    pub live_session_binding: [u8; 32],
    pub now: Instant,
}

/// Compose directory provenance and exact target authority. A stale snapshot,
/// different path/transport, different channel, or revoked grant must never
/// inherit approval. The caller must still enforce dispatch/receipt semantics.
/// This synthetic validation does not authorize real vendor device operations.
pub fn validate_selected_target(
    directory: &mut RouteDirectory,
    selected: &SelectedRoute,
    approval: &SelectedRouteApproval,
    verified: &VerifiedSelection,
    usage: SelectedRouteUse<'_>,
) -> Result<(), RouteAuthorityError> {
    let binding =
        RouteBinding::from_profile(usage.profile).map_err(RouteAuthorityError::Directory)?;
    directory
        .revalidate(selected, &binding, usage.now)
        .map_err(RouteAuthorityError::Directory)?;
    directory
        .revalidate(&approval.selection, &binding, usage.now)
        .map_err(RouteAuthorityError::Directory)?;
    directory
        .revalidate(&verified.selection, &binding, usage.now)
        .map_err(RouteAuthorityError::Directory)?;
    if !selected.same_selection(&approval.selection)
        || !selected.same_selection(&verified.selection)
    {
        return Err(RouteAuthorityError::RouteChanged);
    }
    if usage.live_session_binding != verified.route.session_binding {
        return Err(RouteAuthorityError::InvalidEvidence);
    }
    validate_target_route(
        usage.profile,
        usage.request,
        &approval.approved,
        &verified.route,
        usage.current,
        usage.capability,
        usage.now,
    )
}

/// Low-level authority validation. This alone does not bind a directory
/// selection to a specific transport path; use validate_selected_target
/// when consuming a selected directory route.
/// Revalidate at each use, including after fallback. The caller must supply
/// the CURRENT record, or None on revocation/recovery/unavailable authority.
/// This returns validation only, not a reusable dispatch token.
pub fn validate_target_route(
    profile: &DeviceProfile,
    request: RouteRequest,
    approved: &ApprovedRoute,
    verified: &VerifiedRoute,
    current: Option<&AuthorityRecord>,
    capability: Capability,
    now: Instant,
) -> Result<(), RouteAuthorityError> {
    let RouteRequest {
        target: expected_target,
        requester: expected_requester,
    } = request;
    if expected_target == [0; 32]
        || expected_requester == [0; 32]
        || expected_requester == verified.route.transport_peer
        || verified.session_binding == [0; 32]
        || verified.transport_pin.0 == [0; 32]
        || verified.requester_pin.0 == [0; 32]
        || verified.transport_pin == verified.requester_pin
    {
        return Err(RouteAuthorityError::InvalidEvidence);
    }
    if now >= verified.expires_at {
        return Err(RouteAuthorityError::Expired);
    }
    let route = RouteIdentity::from_profile(
        profile,
        verified.route.transport_peer,
        verified.route.route_generation,
    )?;
    if route != approved.route
        || route != verified.route
        || route.target != expected_target
        || verified.requester != expected_requester
        || route.target == expected_requester
    {
        return Err(RouteAuthorityError::RouteChanged);
    }
    let record = current.ok_or(RouteAuthorityError::AuthorityMissing)?;
    // Authority is on the provider side: local provider, remote requester,
    // exact ultimate target, exact current pins and generation.
    if record.local_peer.0 != route.transport_peer
        || record.remote_peer.0 != expected_requester
        || record.target.0 != expected_target
        || record.local_leaf_pin != verified.transport_pin
        || record.remote_leaf_pin != verified.requester_pin
        || record.generation.0 == 0
        || record.generation != approved.generation
        || record.transcript_digest.0 == [0; 32]
        || record.digest() != approved.authority
    {
        return Err(RouteAuthorityError::AuthorityChanged);
    }
    // This isolated FC4 contract cannot enable real device operations.
    if !matches!(
        capability,
        Capability::ReadFixture | Capability::WriteFixture
    ) || !record.capabilities.contains(capability)
    {
        return Err(RouteAuthorityError::CapabilityDenied);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_profile::PROFILE_SCHEMA;
    use crate::pairing::{CapabilitySet, PeerId as StablePeer, TargetId, TranscriptDigest};
    use std::time::Duration;

    fn fixture(
        mode: ConnectionMode,
    ) -> (
        DeviceProfile,
        AuthorityRecord,
        ApprovedRoute,
        VerifiedRoute,
        Instant,
    ) {
        let now = Instant::now();
        let provider = [1; 32];
        let requester = [2; 32];
        let target = if mode == ConnectionMode::NativePeer {
            provider
        } else {
            [3; 32]
        };
        let profile = DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: provider,
            target,
            mode,
            os_family: "fixture".into(),
            os_version: "1".into(),
            architecture: "synthetic".into(),
            device_family: "fixture".into(),
            adapter_id: (mode != ConnectionMode::NativePeer).then(|| "fixture.adapter".into()),
            capabilities: Vec::new(),
        };
        let record = AuthorityRecord {
            generation: Generation(7),
            local_peer: StablePeer(provider),
            remote_peer: StablePeer(requester),
            local_leaf_pin: LeafPin([4; 32]),
            remote_leaf_pin: LeafPin([5; 32]),
            target: TargetId(target),
            capabilities: CapabilitySet::from(Capability::ReadFixture),
            transcript_digest: TranscriptDigest([6; 32]),
        };
        let route = RouteIdentity::from_profile(&profile, provider, 1).unwrap();
        let approval = ApprovedRoute {
            route: route.clone(),
            authority: record.digest(),
            generation: record.generation,
        };
        let verified = VerifiedRoute {
            route,
            requester,
            transport_pin: record.local_leaf_pin,
            requester_pin: record.remote_leaf_pin,
            session_binding: [7; 32],
            expires_at: now + Duration::from_secs(1),
        };
        (profile, record, approval, verified, now)
    }

    #[test]
    fn exact_native_direct_and_bridge_authority_only() {
        for mode in [
            ConnectionMode::NativePeer,
            ConnectionMode::DirectAdapter,
            ConnectionMode::CompanionBridge,
        ] {
            let (p, r, a, v, now) = fixture(mode);
            assert_eq!(
                validate_target_route(
                    &p,
                    RouteRequest {
                        target: p.target,
                        requester: v.requester
                    },
                    &a,
                    &v,
                    Some(&r),
                    Capability::ReadFixture,
                    now
                ),
                Ok(())
            );
            for cap in [Capability::WriteFixture, Capability::SessionControl] {
                assert_eq!(
                    validate_target_route(
                        &p,
                        RouteRequest {
                            target: p.target,
                            requester: v.requester
                        },
                        &a,
                        &v,
                        Some(&r),
                        cap,
                        now
                    ),
                    Err(RouteAuthorityError::CapabilityDenied)
                );
            }
        }
    }

    #[test]
    fn no_target_substitution_or_unapproved_fallback() {
        let (p, r, a, mut v, now) = fixture(ConnectionMode::CompanionBridge);
        assert_eq!(
            validate_target_route(
                &p,
                RouteRequest {
                    target: [9; 32],
                    requester: v.requester
                },
                &a,
                &v,
                Some(&r),
                Capability::ReadFixture,
                now
            ),
            Err(RouteAuthorityError::RouteChanged)
        );
        v.route.route_generation += 1;
        assert_eq!(
            validate_target_route(
                &p,
                RouteRequest {
                    target: p.target,
                    requester: v.requester
                },
                &a,
                &v,
                Some(&r),
                Capability::ReadFixture,
                now
            ),
            Err(RouteAuthorityError::RouteChanged)
        );
        let mut alternative = p.clone();
        alternative.mode = ConnectionMode::DirectAdapter;
        v.route = RouteIdentity::from_profile(&alternative, p.transport_peer, 1).unwrap();
        assert_eq!(
            validate_target_route(
                &alternative,
                RouteRequest {
                    target: p.target,
                    requester: v.requester
                },
                &a,
                &v,
                Some(&r),
                Capability::ReadFixture,
                now
            ),
            Err(RouteAuthorityError::RouteChanged)
        );
    }

    #[test]
    fn revocation_rotation_and_expiry_fail_closed() {
        let (p, mut r, a, v, now) = fixture(ConnectionMode::DirectAdapter);
        assert_eq!(
            validate_target_route(
                &p,
                RouteRequest {
                    target: p.target,
                    requester: v.requester
                },
                &a,
                &v,
                None,
                Capability::ReadFixture,
                now
            ),
            Err(RouteAuthorityError::AuthorityMissing)
        );
        r.generation = Generation(8);
        assert_eq!(
            validate_target_route(
                &p,
                RouteRequest {
                    target: p.target,
                    requester: v.requester
                },
                &a,
                &v,
                Some(&r),
                Capability::ReadFixture,
                now
            ),
            Err(RouteAuthorityError::AuthorityChanged)
        );
        assert_eq!(
            validate_target_route(
                &p,
                RouteRequest {
                    target: p.target,
                    requester: v.requester
                },
                &a,
                &v,
                Some(&r),
                Capability::ReadFixture,
                v.expires_at
            ),
            Err(RouteAuthorityError::Expired)
        );
    }
    struct SelectedFixture {
        profile: DeviceProfile,
        record: AuthorityRecord,
        approval: ApprovedRoute,
        verified: VerifiedRoute,
        directory: RouteDirectory,
        now: Instant,
        routes: Vec<crate::universal_route::RouteObservation>,
    }

    impl SelectedFixture {
        fn new(mode: ConnectionMode) -> Self {
            use crate::universal_route::{RouteObservation, RoutePath, Transport};
            let (profile, record, approval, mut verified, now) = fixture(mode);
            let b = RouteBinding::from_profile(&profile).unwrap();
            verified.expires_at = now + Duration::from_secs(5);
            let routes = vec![
                RouteObservation {
                    id: [10; 32],
                    binding: b.clone(),
                    path: RoutePath::AdapterHint {
                        transport: Transport::Bluetooth,
                        locator: [10; 32],
                    },
                    observed_at: now,
                    expires_at: now + Duration::from_secs(10),
                },
                RouteObservation {
                    id: [11; 32],
                    binding: b,
                    path: RoutePath::AdapterHint {
                        transport: Transport::Usb,
                        locator: [11; 32],
                    },
                    observed_at: now,
                    expires_at: now + Duration::from_secs(10),
                },
            ];
            let mut directory = RouteDirectory::new();
            directory.replace(routes.clone(), now).unwrap();
            Self {
                profile,
                record,
                approval,
                verified,
                directory,
                now,
                routes,
            }
        }
        fn select(
            &mut self,
            transport: crate::universal_route::Transport,
            seconds: u64,
        ) -> SelectedRoute {
            use crate::universal_route::RoutePolicy;
            self.directory
                .select(
                    &RouteBinding::from_profile(&self.profile).unwrap(),
                    &RoutePolicy::new(vec![transport]).unwrap(),
                    self.now,
                    self.now + Duration::from_secs(seconds),
                )
                .unwrap()
        }
        fn approve(&mut self, selected: &SelectedRoute) -> SelectedRouteApproval {
            SelectedRouteApproval::from_trusted_adapter(
                &mut self.directory,
                selected,
                self.approval.clone(),
                self.now,
            )
            .unwrap()
        }
        fn evidence(&mut self, selected: &SelectedRoute) -> VerifiedSelection {
            VerifiedSelection::from_trusted_adapter(
                &mut self.directory,
                selected,
                self.verified.clone(),
                self.now,
            )
            .unwrap()
        }
        fn check(
            &mut self,
            selected: &SelectedRoute,
            approved: &SelectedRouteApproval,
            verified: &VerifiedSelection,
            usage: TestUse,
        ) -> Result<(), RouteAuthorityError> {
            validate_selected_target(
                &mut self.directory,
                selected,
                approved,
                verified,
                SelectedRouteUse {
                    profile: &self.profile,
                    request: RouteRequest {
                        target: self.profile.target,
                        requester: self.verified.requester,
                    },
                    current: (!usage.revoked).then_some(&self.record),
                    capability: usage.capability,
                    live_session_binding: usage.binding,
                    now: usage.now,
                },
            )
        }
        fn valid(&self) -> TestUse {
            TestUse {
                revoked: false,
                capability: Capability::ReadFixture,
                binding: self.verified.session_binding,
                now: self.now,
            }
        }
    }
    #[derive(Clone, Copy)]
    struct TestUse {
        revoked: bool,
        capability: Capability,
        binding: [u8; 32],
        now: Instant,
    }

    #[test]
    fn selected_path_fallback_requires_fresh_approval_and_live_channel() {
        use crate::universal_route::Transport;
        let mut f = SelectedFixture::new(ConnectionMode::CompanionBridge);
        let bt = f.select(Transport::Bluetooth, 2);
        let usb = f.select(Transport::Usb, 4);
        let ab = f.approve(&bt);
        let eb = f.evidence(&bt);
        let au = f.approve(&usb);
        let eu = f.evidence(&usb);
        let u = f.valid();
        assert_eq!(f.check(&bt, &ab, &eb, u), Ok(()));
        for (a, e) in [(&ab, &eb), (&ab, &eu), (&au, &eb)] {
            assert_eq!(
                f.check(&usb, a, e, u),
                Err(RouteAuthorityError::RouteChanged)
            );
        }
        assert_eq!(f.check(&usb, &au, &eu, u), Ok(()));
        assert_eq!(
            f.check(
                &usb,
                &au,
                &eu,
                TestUse {
                    binding: [9; 32],
                    ..u
                }
            ),
            Err(RouteAuthorityError::InvalidEvidence)
        );
        assert_eq!(
            f.check(&usb, &au, &eu, TestUse { revoked: true, ..u }),
            Err(RouteAuthorityError::AuthorityMissing)
        );
        let mut foreign = SelectedFixture::new(ConnectionMode::CompanionBridge);
        let later = foreign.valid();
        assert_eq!(
            foreign.check(&usb, &au, &eu, later),
            Err(RouteAuthorityError::Directory(RouteError::StaleSnapshot))
        );
        f.directory.replace(f.routes.clone(), f.now).unwrap();
        assert_eq!(
            f.check(&usb, &au, &eu, u),
            Err(RouteAuthorityError::Directory(RouteError::StaleSnapshot))
        );
    }

    #[test]
    fn all_modes_require_current_grant_and_exact_bound_deadline() {
        use crate::universal_route::Transport;
        for mode in [
            ConnectionMode::NativePeer,
            ConnectionMode::DirectAdapter,
            ConnectionMode::CompanionBridge,
        ] {
            let mut f = SelectedFixture::new(mode);
            let short = f.select(Transport::Usb, 2);
            let long = f.select(Transport::Usb, 8);
            let a = f.approve(&short);
            let e = f.evidence(&short);
            let u = f.valid();
            assert_eq!(f.check(&short, &a, &e, u), Ok(()));
            assert_eq!(
                f.check(
                    &short,
                    &a,
                    &e,
                    TestUse {
                        capability: Capability::WriteFixture,
                        ..u
                    }
                ),
                Err(RouteAuthorityError::CapabilityDenied)
            );
            f.record.generation = Generation(8);
            assert_eq!(
                f.check(&short, &a, &e, u),
                Err(RouteAuthorityError::AuthorityChanged)
            );
            f.record.generation = Generation(7);
            assert_eq!(
                f.check(&long, &a, &e, u),
                Err(RouteAuthorityError::RouteChanged)
            );
            assert_eq!(
                f.check(
                    &long,
                    &a,
                    &e,
                    TestUse {
                        now: short.deadline(),
                        ..u
                    }
                ),
                Err(RouteAuthorityError::Directory(RouteError::Deadline))
            );
        }
    }

    #[test]
    fn evidence_constructor_rejects_wrong_identity_expiry_and_stale_selection() {
        use crate::universal_route::Transport;
        let mut f = SelectedFixture::new(ConnectionMode::DirectAdapter);
        let usb = f.select(Transport::Usb, 4);
        let mut invalid = f.verified.clone();
        invalid.route.route_generation += 1;
        assert!(matches!(
            VerifiedSelection::from_trusted_adapter(&mut f.directory, &usb, invalid, f.now),
            Err(RouteAuthorityError::RouteChanged)
        ));
        let mut expired = f.verified.clone();
        expired.expires_at = f.now;
        assert!(matches!(
            VerifiedSelection::from_trusted_adapter(&mut f.directory, &usb, expired, f.now),
            Err(RouteAuthorityError::Expired)
        ));
        f.directory.replace(f.routes.clone(), f.now).unwrap();
        assert!(matches!(
            VerifiedSelection::from_trusted_adapter(
                &mut f.directory,
                &usb,
                f.verified.clone(),
                f.now
            ),
            Err(RouteAuthorityError::Directory(RouteError::StaleSnapshot))
        ));
        assert!(matches!(
            SelectedRouteApproval::from_trusted_adapter(
                &mut f.directory,
                &usb,
                f.approval.clone(),
                f.now
            ),
            Err(RouteAuthorityError::Directory(RouteError::StaleSnapshot))
        ));
    }
}

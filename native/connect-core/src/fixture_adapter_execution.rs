//! FC4 isolated, process-local fixture adapter execution. No production
//! connector, real device operation, durable reservation or credential store.
//! A trusted host supplies authentic route evidence and live authority. The
//! actual fixture backend must honor the deadline; this owner cannot interrupt
//! a blocking callback. A production adapter requires durable original
//! consumption and recovery independent of this in-memory prototype.
#![forbid(unsafe_code)]

use crate::device_profile::DeviceProfile;
use crate::pairing::{AuthorityRecord, Capability};
use crate::target_route_authority::{
    validate_selected_target, RouteAuthorityError, RouteRequest, SelectedRouteApproval,
    SelectedRouteUse, VerifiedSelection,
};
use crate::universal_route::{RouteDirectory, RouteObservation, RoutePath, SelectedRoute};
use crate::Action;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

pub const MAX_FIXTURE_ORIGINALS: usize = 4096;

#[derive(Clone, Debug)]
pub struct LiveFixtureAuthority {
    pub current: Option<AuthorityRecord>,
    pub channel: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FixtureFailure {
    Unavailable,
    Uncertain,
}

/// Implement only against disposable, bounded fixtures. The host, not this
/// trait, establishes that the backend and channel are trusted.
pub trait FixtureAdapter {
    fn observe(&mut self) -> Result<LiveFixtureAuthority, FixtureFailure>;
    fn execute(
        &mut self,
        original: u128,
        route: &RouteObservation,
        action: Action,
        deadline: Instant,
    ) -> Result<u64, FixtureFailure>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FixtureReceipt {
    /// Consumed before any effect; never reused after a panic.
    Pending,
    Confirmed(u64),
    /// An effect may have happened. An observed value is evidence only.
    Uncertain {
        observed: Option<u64>,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub enum FixtureExecutionError {
    InvalidCapacity,
    InvalidOriginal,
    DuplicateOriginal,
    Capacity,
    Stopped,
    NativePath,
    Authority(RouteAuthorityError),
    ObservationUnavailable,
}

pub struct FixtureInvocation<'a> {
    pub original: u128,
    pub action: Action,
    pub profile: &'a DeviceProfile,
    pub request: RouteRequest,
    pub approval: &'a SelectedRouteApproval,
    pub selected: &'a SelectedRoute,
    pub verified: &'a VerifiedSelection,
}

/// One bounded history across route and target changes. This object never
/// evicts IDs or automatically tries another transport. It is deliberately
/// not a replacement for the persistent native connection manager.
pub struct FixtureExecutionOwner {
    capacity: usize,
    receipts: BTreeMap<u128, FixtureReceipt>,
    stopped: bool,
}

impl FixtureExecutionOwner {
    pub fn new(capacity: usize) -> Result<Self, FixtureExecutionError> {
        if !(1..=MAX_FIXTURE_ORIGINALS).contains(&capacity) {
            return Err(FixtureExecutionError::InvalidCapacity);
        }
        Ok(Self {
            capacity,
            receipts: BTreeMap::new(),
            stopped: false,
        })
    }
    pub fn receipt(&self, original: u128) -> Option<FixtureReceipt> {
        self.receipts.get(&original).copied()
    }
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    fn validate(
        directory: &mut RouteDirectory,
        input: &FixtureInvocation<'_>,
        adapter: &mut impl FixtureAdapter,
    ) -> Result<LiveFixtureAuthority, FixtureExecutionError> {
        let live = adapter
            .observe()
            .map_err(|_| FixtureExecutionError::ObservationUnavailable)?;
        let capability = match input.action {
            Action::Read => Capability::ReadFixture,
            Action::Write(_) => Capability::WriteFixture,
        };
        validate_selected_target(
            directory,
            input.selected,
            input.approval,
            input.verified,
            SelectedRouteUse {
                profile: input.profile,
                request: input.request,
                current: live.current.as_ref(),
                capability,
                live_session_binding: live.channel,
                now: Instant::now(),
            },
        )
        .map_err(FixtureExecutionError::Authority)?;
        Ok(live)
    }

    pub fn execute(
        &mut self,
        directory: &mut RouteDirectory,
        input: FixtureInvocation<'_>,
        adapter: &mut impl FixtureAdapter,
    ) -> Result<FixtureReceipt, FixtureExecutionError> {
        if self.stopped {
            return Err(FixtureExecutionError::Stopped);
        }
        if input.original == 0 {
            return Err(FixtureExecutionError::InvalidOriginal);
        }
        if self.receipts.contains_key(&input.original) {
            return Err(FixtureExecutionError::DuplicateOriginal);
        }
        if self.receipts.len() >= self.capacity {
            return Err(FixtureExecutionError::Capacity);
        }
        let route = input.selected.observation();
        if !matches!(route.path, RoutePath::AdapterHint { .. }) {
            return Err(FixtureExecutionError::NativePath);
        }
        match catch_unwind(AssertUnwindSafe(|| {
            Self::validate(directory, &input, adapter)
        })) {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                self.stopped = true;
                return Err(FixtureExecutionError::ObservationUnavailable);
            }
        }
        let deadline = input.selected.deadline().min(input.verified.expires_at());
        if Instant::now() >= deadline {
            return Err(FixtureExecutionError::Authority(
                RouteAuthorityError::Expired,
            ));
        }
        // All attempts consume exactly one original before calling the backend.
        self.receipts
            .insert(input.original, FixtureReceipt::Pending);
        let result = catch_unwind(AssertUnwindSafe(|| {
            adapter.execute(input.original, route, input.action, deadline)
        }));
        let observed = match result {
            Ok(Ok(value)) => Some(value),
            _ => None,
        };
        let confirmed = observed.filter(|_| {
            Instant::now() < deadline
                && matches!(
                    catch_unwind(AssertUnwindSafe(|| Self::validate(
                        directory, &input, adapter
                    ))),
                    Ok(Ok(_))
                )
        });
        let receipt = match confirmed {
            Some(value) => FixtureReceipt::Confirmed(value),
            None => {
                self.stopped = true;
                FixtureReceipt::Uncertain { observed }
            }
        };
        self.receipts.insert(input.original, receipt);
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_profile::{ConnectionMode, PROFILE_SCHEMA};
    use crate::pairing::{CapabilitySet, Generation, LeafPin, PeerId, TargetId, TranscriptDigest};
    use crate::target_route_authority::{ApprovedRoute, RouteIdentity, VerifiedRoute};
    use crate::universal_route::{RouteBinding, RoutePolicy, Transport};
    use std::time::Duration;

    struct Backend {
        authority: LiveFixtureAuthority,
        value: u64,
        calls: usize,
        fail: bool,
        revoke: bool,
        panic: bool,
    }
    impl FixtureAdapter for Backend {
        fn observe(&mut self) -> Result<LiveFixtureAuthority, FixtureFailure> {
            Ok(self.authority.clone())
        }
        fn execute(
            &mut self,
            _: u128,
            _: &RouteObservation,
            action: Action,
            deadline: Instant,
        ) -> Result<u64, FixtureFailure> {
            assert!(Instant::now() < deadline);
            self.calls += 1;
            if let Action::Write(value) = action {
                self.value = value;
            }
            if self.revoke {
                self.authority.current = None;
            }
            assert!(!self.panic, "fixture panic after effect");
            if self.fail {
                return Err(FixtureFailure::Uncertain);
            }
            Ok(self.value)
        }
    }

    struct Fixture {
        directory: RouteDirectory,
        profile: DeviceProfile,
        selected: SelectedRoute,
        approval: SelectedRouteApproval,
        verified: VerifiedSelection,
        backend: Backend,
    }
    impl Fixture {
        fn new(mode: ConnectionMode) -> Self {
            Self::with_capability(mode, Capability::ReadFixture)
        }
        fn with_capability(mode: ConnectionMode, grant: Capability) -> Self {
            let now = Instant::now();
            let provider = [1; 32];
            let requester = [2; 32];
            let target = [3; 32];
            let profile = DeviceProfile {
                schema_version: PROFILE_SCHEMA,
                transport_peer: provider,
                target,
                mode,
                os_family: "fixture".into(),
                os_version: "1".into(),
                architecture: "synthetic".into(),
                device_family: "fixture".into(),
                adapter_id: Some("fixture.adapter".into()),
                capabilities: vec![],
            };
            let record = AuthorityRecord {
                generation: Generation(7),
                local_peer: PeerId(provider),
                remote_peer: PeerId(requester),
                local_leaf_pin: LeafPin([4; 32]),
                remote_leaf_pin: LeafPin([5; 32]),
                target: TargetId(target),
                capabilities: CapabilitySet::from(grant),
                transcript_digest: TranscriptDigest([6; 32]),
            };
            let binding = RouteBinding::from_profile(&profile).unwrap();
            let mut directory = RouteDirectory::new();
            directory
                .replace(
                    vec![RouteObservation {
                        id: [1; 32],
                        binding: binding.clone(),
                        path: RoutePath::AdapterHint {
                            transport: Transport::Usb,
                            locator: [8; 32],
                        },
                        observed_at: now,
                        expires_at: now + Duration::from_secs(30),
                    }],
                    now,
                )
                .unwrap();
            let selected = directory
                .select(
                    &binding,
                    &RoutePolicy::new(vec![Transport::Usb]).unwrap(),
                    now,
                    now + Duration::from_secs(20),
                )
                .unwrap();
            let identity =
                RouteIdentity::from_profile(&profile, provider, selected.snapshot_generation())
                    .unwrap();
            let approval = SelectedRouteApproval::from_trusted_adapter(
                &mut directory,
                &selected,
                ApprovedRoute {
                    route: identity.clone(),
                    authority: record.digest(),
                    generation: record.generation,
                },
                now,
            )
            .unwrap();
            let verified = VerifiedSelection::from_trusted_adapter(
                &mut directory,
                &selected,
                VerifiedRoute {
                    route: identity,
                    requester,
                    transport_pin: record.local_leaf_pin,
                    requester_pin: record.remote_leaf_pin,
                    session_binding: [9; 32],
                    expires_at: now + Duration::from_secs(10),
                },
                now,
            )
            .unwrap();
            let backend = Backend {
                authority: LiveFixtureAuthority {
                    current: Some(record),
                    channel: [9; 32],
                },
                value: 42,
                calls: 0,
                fail: false,
                revoke: false,
                panic: false,
            };
            Self {
                directory,
                profile,
                selected,
                approval,
                verified,
                backend,
            }
        }
        fn run(
            &mut self,
            owner: &mut FixtureExecutionOwner,
            id: u128,
            action: Action,
        ) -> Result<FixtureReceipt, FixtureExecutionError> {
            owner.execute(
                &mut self.directory,
                FixtureInvocation {
                    original: id,
                    action,
                    profile: &self.profile,
                    request: RouteRequest {
                        target: self.profile.target,
                        requester: [2; 32],
                    },
                    approval: &self.approval,
                    selected: &self.selected,
                    verified: &self.verified,
                },
                &mut self.backend,
            )
        }
    }
    struct JournalTemp(std::path::PathBuf);
    impl JournalTemp {
        fn new() -> Self {
            use std::os::unix::fs::DirBuilderExt;
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "rdc-fc4-adapter-owner-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for JournalTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn persistent_run(
        f: &mut Fixture,
        owner: &mut persistent::PersistentFixtureOwner,
        original: u128,
        action: Action,
    ) -> Result<FixtureReceipt, persistent::PersistentError> {
        owner.execute(
            &mut f.directory,
            FixtureInvocation {
                original,
                action,
                profile: &f.profile,
                request: RouteRequest {
                    target: f.profile.target,
                    requester: [2; 32],
                },
                approval: &f.approval,
                selected: &f.selected,
                verified: &f.verified,
            },
            &mut f.backend,
        )
    }

    #[test]
    fn mirrored_owner_confirmed_reopen_and_single_history_rollback_denial() {
        use crate::durable::fixture_receipts::mirrored::{MirrorError, MirroredJournal};
        use crate::durable::fixture_receipts::{Error, Journal, Receipt};
        use persistent::{PersistentError, PersistentFixtureOwner};
        let primary = JournalTemp::new();
        let witness = JournalTemp::new();
        let a = Journal::provision(&primary.0, [1; 32], 4).unwrap();
        let b = Journal::provision(&witness.0, [1; 32], 4).unwrap();
        let old = std::fs::read(witness.0.join("fixture-receipts")).unwrap();
        let mut owner = PersistentFixtureOwner::new_mirrored(MirroredJournal::new(a, b).unwrap());
        let mut f = Fixture::new(ConnectionMode::DirectAdapter);
        assert_eq!(
            persistent_run(&mut f, &mut owner, 401, Action::Read),
            Ok(FixtureReceipt::Confirmed(42))
        );
        assert_eq!(
            owner.receipt(401).unwrap().unwrap().receipt,
            Receipt::Confirmed(42)
        );
        drop(owner);
        let a = Journal::open(&primary.0, [1; 32]).unwrap();
        let b = Journal::open(&witness.0, [1; 32]).unwrap();
        let mut owner = PersistentFixtureOwner::new_mirrored(MirroredJournal::new(a, b).unwrap());
        assert_eq!(
            persistent_run(&mut f, &mut owner, 401, Action::Read),
            Err(PersistentError::Mirror(MirrorError::Journal(
                Error::Duplicate
            )))
        );
        assert_eq!(f.backend.calls, 1);
        drop(owner);
        std::fs::write(witness.0.join("fixture-receipts"), old).unwrap();
        let a = Journal::open(&primary.0, [1; 32]).unwrap();
        let b = Journal::open(&witness.0, [1; 32]).unwrap();
        assert!(matches!(
            MirroredJournal::new(a, b),
            Err(MirrorError::Diverged)
        ));
        assert_eq!(f.backend.calls, 1);
    }

    #[test]
    fn mirrored_owner_uncertain_effect_prevents_fresh_dispatch_after_reopen() {
        use crate::durable::fixture_receipts::mirrored::{MirrorError, MirroredJournal};
        use crate::durable::fixture_receipts::{Error, Journal, Receipt};
        use persistent::{PersistentError, PersistentFixtureOwner};
        let primary = JournalTemp::new();
        let witness = JournalTemp::new();
        let a = Journal::provision(&primary.0, [1; 32], 4).unwrap();
        let b = Journal::provision(&witness.0, [1; 32], 4).unwrap();
        let mut owner = PersistentFixtureOwner::new_mirrored(MirroredJournal::new(a, b).unwrap());
        let mut f =
            Fixture::with_capability(ConnectionMode::CompanionBridge, Capability::WriteFixture);
        f.backend.revoke = true;
        assert_eq!(
            persistent_run(&mut f, &mut owner, 501, Action::Write(99)),
            Ok(FixtureReceipt::Uncertain { observed: Some(99) })
        );
        assert_eq!(
            owner.receipt(501).unwrap().unwrap().receipt,
            Receipt::Uncertain(Some(99))
        );
        drop(owner);
        let a = Journal::open(&primary.0, [1; 32]).unwrap();
        let b = Journal::open(&witness.0, [1; 32]).unwrap();
        let mut owner = PersistentFixtureOwner::new_mirrored(MirroredJournal::new(a, b).unwrap());
        let mut fresh =
            Fixture::with_capability(ConnectionMode::CompanionBridge, Capability::WriteFixture);
        assert_eq!(
            persistent_run(&mut fresh, &mut owner, 502, Action::Write(88)),
            Err(PersistentError::Mirror(MirrorError::Journal(
                Error::Unresolved
            )))
        );
        assert_eq!(fresh.backend.calls, 0);
    }

    #[test]
    fn persistent_fixture_confirmed_receipt_survives_reopen_and_prevents_replay() {
        use crate::durable::fixture_receipts::{Error, Journal, Receipt};
        use persistent::{PersistentError, PersistentFixtureOwner};
        for mode in [
            ConnectionMode::DirectAdapter,
            ConnectionMode::CompanionBridge,
        ] {
            let t = JournalTemp::new();
            let mut f = Fixture::new(mode);
            let mut owner =
                PersistentFixtureOwner::new(Journal::provision(&t.0, [1; 32], 4).unwrap());
            assert_eq!(
                persistent_run(&mut f, &mut owner, 101, Action::Read),
                Ok(FixtureReceipt::Confirmed(42))
            );
            let entry = owner.receipt(101).unwrap().unwrap();
            assert_eq!(entry.receipt, Receipt::Confirmed(42));
            assert_ne!(entry.binding, [0; 32]);
            drop(owner);
            let mut owner = PersistentFixtureOwner::new(Journal::open(&t.0, [1; 32]).unwrap());
            assert_eq!(owner.receipt(101).unwrap(), Some(entry));
            assert_eq!(
                persistent_run(&mut f, &mut owner, 101, Action::Read),
                Err(PersistentError::Journal(Error::Duplicate))
            );
            assert_eq!(f.backend.calls, 1);
            assert_eq!(
                persistent_run(&mut f, &mut owner, 102, Action::Read),
                Ok(FixtureReceipt::Confirmed(42))
            );
            assert_eq!(f.backend.calls, 2);
        }
    }

    #[test]
    fn persistent_fixture_uncertain_write_blocks_new_originals_after_restart() {
        use crate::durable::fixture_receipts::{Error, Journal, Receipt};
        use persistent::{PersistentError, PersistentFixtureOwner};
        let t = JournalTemp::new();
        let mut f =
            Fixture::with_capability(ConnectionMode::CompanionBridge, Capability::WriteFixture);
        let mut owner = PersistentFixtureOwner::new(Journal::provision(&t.0, [1; 32], 4).unwrap());
        f.backend.revoke = true;
        assert_eq!(
            persistent_run(&mut f, &mut owner, 201, Action::Write(77)),
            Ok(FixtureReceipt::Uncertain { observed: Some(77) })
        );
        assert_eq!(f.backend.value, 77);
        assert_eq!(
            owner.receipt(201).unwrap().unwrap().receipt,
            Receipt::Uncertain(Some(77))
        );
        drop(owner);
        let mut owner = PersistentFixtureOwner::new(Journal::open(&t.0, [1; 32]).unwrap());
        // New fresh fixture authority, same owner journal: unresolved ID still blocks.
        let mut fresh =
            Fixture::with_capability(ConnectionMode::CompanionBridge, Capability::WriteFixture);
        assert_eq!(
            persistent_run(&mut fresh, &mut owner, 202, Action::Write(88)),
            Err(PersistentError::Journal(Error::Unresolved))
        );
        assert_eq!(fresh.backend.calls, 0);
    }

    #[test]
    fn persistent_fixture_refuses_wrong_owner_and_pending_recovery() {
        use crate::durable::fixture_receipts::{Error, Journal, Receipt};
        use persistent::{PersistentError, PersistentFixtureOwner};
        let t = JournalTemp::new();
        let mut f = Fixture::new(ConnectionMode::DirectAdapter);
        let mut owner = PersistentFixtureOwner::new(Journal::provision(&t.0, [9; 32], 4).unwrap());
        assert_eq!(
            persistent_run(&mut f, &mut owner, 301, Action::Read),
            Err(PersistentError::OwnerMismatch)
        );
        assert_eq!(f.backend.calls, 0);
        let t = JournalTemp::new();
        let mut journal = Journal::provision(&t.0, [1; 32], 4).unwrap();
        journal.reserve(302, [7; 32]).unwrap();
        drop(journal);
        let mut owner = PersistentFixtureOwner::new(Journal::open(&t.0, [1; 32]).unwrap());
        assert_eq!(
            owner.receipt(302).unwrap().unwrap().receipt,
            Receipt::Pending
        );
        assert_eq!(
            persistent_run(&mut f, &mut owner, 303, Action::Read),
            Err(PersistentError::Journal(Error::Unresolved))
        );
        assert_eq!(f.backend.calls, 0);
    }

    fn approved_fixture_root(
        path: &std::path::Path,
    ) -> crate::durable::fixture_receipts::mirrored::ApprovedRoot {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).unwrap();
        crate::durable::fixture_receipts::mirrored::ApprovedRoot::from_trusted_host(
            path.to_path_buf(),
            m.dev(),
            m.ino(),
        )
        .unwrap()
    }

    #[test]
    fn protected_fixture_host_open_refuses_missing_history_without_provisioning() {
        use crate::durable::fixture_receipts::Journal;
        use persistent::PersistentFixtureOwner;
        let primary = JournalTemp::new();
        let witness = JournalTemp::new();
        drop(Journal::provision(&primary.0, [1; 32], 4).unwrap());
        let original = std::fs::read(primary.0.join("fixture-receipts")).unwrap();
        assert!(PersistentFixtureOwner::open_protected(
            [1; 32],
            &approved_fixture_root(&primary.0),
            &approved_fixture_root(&witness.0)
        )
        .is_err());
        assert_eq!(std::fs::read_dir(&witness.0).unwrap().count(), 0);
        assert_eq!(
            std::fs::read(primary.0.join("fixture-receipts")).unwrap(),
            original
        );
        assert!(Journal::open(&primary.0, [1; 32]).is_ok());
    }

    #[test]
    fn protected_fixture_host_open_refuses_same_filesystem_without_fallback() {
        use crate::durable::fixture_receipts::{mirrored::MirrorError, Journal};
        use persistent::{PersistentError, PersistentFixtureOwner};
        let primary = JournalTemp::new();
        let witness = JournalTemp::new();
        drop(Journal::provision(&primary.0, [1; 32], 4).unwrap());
        drop(Journal::provision(&witness.0, [1; 32], 4).unwrap());
        let a = std::fs::read(primary.0.join("fixture-receipts")).unwrap();
        let b = std::fs::read(witness.0.join("fixture-receipts")).unwrap();
        assert!(matches!(
            PersistentFixtureOwner::open_protected(
                [1; 32],
                &approved_fixture_root(&primary.0),
                &approved_fixture_root(&witness.0)
            ),
            Err(PersistentError::Mirror(MirrorError::SameFilesystem))
        ));
        assert_eq!(
            std::fs::read(primary.0.join("fixture-receipts")).unwrap(),
            a
        );
        assert_eq!(
            std::fs::read(witness.0.join("fixture-receipts")).unwrap(),
            b
        );
        assert!(Journal::open(&primary.0, [1; 32]).is_ok());
        assert!(Journal::open(&witness.0, [1; 32]).is_ok());
    }

    #[test]
    fn protected_fixture_host_open_refuses_wrong_owner_and_releases_locks() {
        use crate::durable::fixture_receipts::Journal;
        use persistent::PersistentFixtureOwner;
        let primary = JournalTemp::new();
        let witness = JournalTemp::new();
        drop(Journal::provision(&primary.0, [1; 32], 4).unwrap());
        drop(Journal::provision(&witness.0, [9; 32], 4).unwrap());
        assert!(PersistentFixtureOwner::open_protected(
            [1; 32],
            &approved_fixture_root(&primary.0),
            &approved_fixture_root(&witness.0)
        )
        .is_err());
        assert!(Journal::open(&primary.0, [1; 32]).is_ok());
        assert!(Journal::open(&witness.0, [9; 32]).is_ok());
    }

    fn mirrored_owner(root: &std::path::Path) -> persistent::PersistentFixtureOwner {
        use crate::durable::fixture_receipts::{mirrored::MirroredJournal, Journal};
        use std::os::unix::fs::DirBuilderExt;
        for name in ["primary", "witness"] {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(root.join(name))
                .unwrap();
        }
        let pair = MirroredJournal::new(
            Journal::provision(&root.join("primary"), [1; 32], 8).unwrap(),
            Journal::provision(&root.join("witness"), [1; 32], 8).unwrap(),
        )
        .unwrap();
        persistent::PersistentFixtureOwner::new_mirrored(pair)
    }

    struct WitnessFault<'a> {
        backend: &'a mut Backend,
        path: std::path::PathBuf,
        observe_count: usize,
        during_effect: bool,
    }
    impl WitnessFault<'_> {
        fn fault(&self) {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&self.path)
                .unwrap();
            f.write_all(&[0]).unwrap();
            f.sync_all().unwrap();
        }
    }
    impl FixtureAdapter for WitnessFault<'_> {
        fn observe(&mut self) -> Result<LiveFixtureAuthority, FixtureFailure> {
            self.observe_count += 1;
            if !self.during_effect && self.observe_count == 2 {
                self.fault();
            }
            self.backend.observe()
        }
        fn execute(
            &mut self,
            id: u128,
            route: &RouteObservation,
            action: Action,
            deadline: Instant,
        ) -> Result<u64, FixtureFailure> {
            let result = self.backend.execute(id, route, action, deadline);
            if self.during_effect {
                self.fault();
            }
            result
        }
    }

    #[test]
    fn mirrored_fixture_owner_rechecks_pending_after_authority_observation() {
        use persistent::PersistentError;
        for during_effect in [false, true] {
            let t = JournalTemp::new();
            let mut f = Fixture::new(ConnectionMode::DirectAdapter);
            let mut owner = mirrored_owner(&t.0);
            let mut adapter = WitnessFault {
                backend: &mut f.backend,
                path: t.0.join("witness/fixture-receipts"),
                observe_count: 0,
                during_effect,
            };
            let result = owner.execute(
                &mut f.directory,
                FixtureInvocation {
                    original: 601,
                    action: Action::Read,
                    profile: &f.profile,
                    request: RouteRequest {
                        target: f.profile.target,
                        requester: [2; 32],
                    },
                    approval: &f.approval,
                    selected: &f.selected,
                    verified: &f.verified,
                },
                &mut adapter,
            );
            if during_effect {
                assert!(matches!(
                    result,
                    Err(PersistentError::MirrorFinalization {
                        observed: Some(42),
                        ..
                    })
                ));
            } else {
                assert!(matches!(result, Err(PersistentError::Mirror(_))));
            }
            assert_eq!(f.backend.calls, usize::from(during_effect));
            assert_eq!(
                persistent_run(&mut f, &mut owner, 602, Action::Read),
                Err(PersistentError::Execution(FixtureExecutionError::Stopped))
            );
            drop(owner);
            let mut primary =
                crate::durable::fixture_receipts::Journal::open(&t.0.join("primary"), [1; 32])
                    .unwrap();
            assert_eq!(
                primary.receipt(601).unwrap().unwrap().receipt,
                crate::durable::fixture_receipts::Receipt::Pending
            );
        }
    }

    #[test]
    fn direct_and_bridge_fixture_reads_are_consumed_once() {
        for mode in [
            ConnectionMode::DirectAdapter,
            ConnectionMode::CompanionBridge,
        ] {
            let mut f = Fixture::new(mode);
            let mut owner = FixtureExecutionOwner::new(1).unwrap();
            assert_eq!(
                f.run(&mut owner, 1, Action::Read),
                Ok(FixtureReceipt::Confirmed(42))
            );
            assert_eq!(owner.receipt(1), Some(FixtureReceipt::Confirmed(42)));
            assert_eq!(
                f.run(&mut owner, 1, Action::Read),
                Err(FixtureExecutionError::DuplicateOriginal)
            );
            assert_eq!(
                f.run(&mut owner, 2, Action::Read),
                Err(FixtureExecutionError::Capacity)
            );
            assert_eq!(f.backend.calls, 1);
        }
    }
    #[test]
    fn authority_denial_or_channel_change_never_calls_backend() {
        let mut f = Fixture::new(ConnectionMode::DirectAdapter);
        let mut owner = FixtureExecutionOwner::new(4).unwrap();
        assert_eq!(
            f.run(&mut owner, 1, Action::Write(7)),
            Err(FixtureExecutionError::Authority(
                RouteAuthorityError::CapabilityDenied
            ))
        );
        f.backend.authority.channel = [10; 32];
        assert_eq!(
            f.run(&mut owner, 2, Action::Read),
            Err(FixtureExecutionError::Authority(
                RouteAuthorityError::InvalidEvidence
            ))
        );
        f.backend.authority.channel = [9; 32];
        f.backend.authority.current = None;
        assert_eq!(
            f.run(&mut owner, 3, Action::Read),
            Err(FixtureExecutionError::Authority(
                RouteAuthorityError::AuthorityMissing
            ))
        );
        assert_eq!(f.backend.calls, 0);
        assert!(owner.receipts.is_empty());
    }
    #[test]
    fn uncertain_outcome_and_panic_consume_original_and_retire() {
        for panic in [false, true] {
            let mut f = Fixture::new(ConnectionMode::CompanionBridge);
            let mut owner = FixtureExecutionOwner::new(4).unwrap();
            f.backend.fail = true;
            f.backend.panic = panic;
            assert_eq!(
                f.run(&mut owner, 1, Action::Read),
                Ok(FixtureReceipt::Uncertain { observed: None })
            );
            assert!(owner.is_stopped());
            assert_eq!(
                owner.receipt(1),
                Some(FixtureReceipt::Uncertain { observed: None })
            );
            assert_eq!(
                f.run(&mut owner, 1, Action::Read),
                Err(FixtureExecutionError::Stopped)
            );
            assert_eq!(
                f.run(&mut owner, 2, Action::Read),
                Err(FixtureExecutionError::Stopped)
            );
            assert_eq!(f.backend.calls, 1);
        }
    }
    #[test]
    fn post_effect_revocation_preserves_observation_without_confirming() {
        let mut f = Fixture::new(ConnectionMode::DirectAdapter);
        let mut owner = FixtureExecutionOwner::new(4).unwrap();
        f.backend.revoke = true;
        assert_eq!(
            f.run(&mut owner, 1, Action::Read),
            Ok(FixtureReceipt::Uncertain { observed: Some(42) })
        );
        assert!(owner.is_stopped());
        assert_eq!(
            owner.receipt(1),
            Some(FixtureReceipt::Uncertain { observed: Some(42) })
        );
        assert_eq!(f.backend.calls, 1);
    }
    #[test]
    fn approved_write_consumes_original_even_after_revocation() {
        let mut f =
            Fixture::with_capability(ConnectionMode::DirectAdapter, Capability::WriteFixture);
        let mut owner = FixtureExecutionOwner::new(4).unwrap();
        assert_eq!(
            f.run(&mut owner, 1, Action::Write(71)),
            Ok(FixtureReceipt::Confirmed(71))
        );
        assert_eq!(
            f.run(&mut owner, 1, Action::Write(99)),
            Err(FixtureExecutionError::DuplicateOriginal)
        );
        assert_eq!(f.backend.value, 71);
        f.backend.revoke = true;
        assert_eq!(
            f.run(&mut owner, 2, Action::Write(81)),
            Ok(FixtureReceipt::Uncertain { observed: Some(81) })
        );
        assert_eq!(f.backend.value, 81);
        assert_eq!(f.backend.calls, 2);
        assert_eq!(
            owner.receipt(2),
            Some(FixtureReceipt::Uncertain { observed: Some(81) })
        );
    }

    #[test]
    fn route_snapshot_replacement_denies_effect_before_dispatch() {
        let mut f = Fixture::new(ConnectionMode::CompanionBridge);
        let observation = f.selected.observation().clone();
        f.directory
            .replace(vec![observation], Instant::now())
            .unwrap();
        let mut owner = FixtureExecutionOwner::new(4).unwrap();
        assert_eq!(
            f.run(&mut owner, 1, Action::Read),
            Err(FixtureExecutionError::Authority(
                RouteAuthorityError::Directory(crate::universal_route::RouteError::StaleSnapshot)
            ))
        );
        assert_eq!(f.backend.calls, 0);
        assert!(owner.receipts.is_empty());
    }
}

pub mod persistent;

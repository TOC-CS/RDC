//! Durable owner for disposable fixture adapters. Trusted callbacks are still
//! required to authenticate the actual path, channel, and current authority,
//! and enforce the deadline. This module never dispatches a native IP route,
//! performs vendor operations, or grants authority. Independent rollback
//! protection and genuine external-effect reconciliation remain host duties.
use super::*;
use crate::device_profile::ConnectionMode;
use crate::durable::fixture_receipts::mirrored::{ApprovedRoot, MirrorError, MirroredJournal};
use crate::durable::fixture_receipts::{Entry, Error as JournalError, Journal, Receipt};
use crate::universal_route::Transport;
use sha2::{Digest, Sha256};

#[derive(Debug, Eq, PartialEq)]
pub enum PersistentError {
    OwnerMismatch,
    Execution(FixtureExecutionError),
    Journal(JournalError),
    Mirror(MirrorError),
    ReservationMismatch,
    /// The effect may have occurred but terminal persistence is uncertain.
    Finalization {
        error: JournalError,
        observed: Option<u64>,
    },
    MirrorFinalization {
        error: MirrorError,
        observed: Option<u64>,
    },
}
impl From<FixtureExecutionError> for PersistentError {
    fn from(e: FixtureExecutionError) -> Self {
        Self::Execution(e)
    }
}
impl From<JournalError> for PersistentError {
    fn from(e: JournalError) -> Self {
        Self::Journal(e)
    }
}

/// Canonical nonsecret operation correlation. The validated authority digest
/// binds generation and pins; route metadata binds the exact adapter path.
/// No hash substitutes for the host's authenticated live authority.
fn binding(
    input: &FixtureInvocation<'_>,
    live: &LiveFixtureAuthority,
) -> Result<[u8; 32], PersistentError> {
    let route = input.selected.observation();
    let RoutePath::AdapterHint { transport, locator } = &route.path else {
        return Err(FixtureExecutionError::NativePath.into());
    };
    let current = live
        .current
        .as_ref()
        .ok_or(FixtureExecutionError::Authority(
            RouteAuthorityError::AuthorityMissing,
        ))?;
    let mut h = Sha256::new();
    h.update(b"RDC-fixture-adapter-operation-v1");
    h.update(input.original.to_be_bytes());
    h.update(input.request.requester);
    h.update(input.request.target);
    h.update(route.binding.peer());
    h.update([match route.binding.mode() {
        ConnectionMode::NativePeer => 0,
        ConnectionMode::DirectAdapter => 1,
        ConnectionMode::CompanionBridge => 2,
    }]);
    let adapter = route.binding.adapter().unwrap_or("").as_bytes();
    h.update((adapter.len() as u32).to_be_bytes());
    h.update(adapter);
    h.update(input.selected.snapshot_generation().to_be_bytes());
    h.update(route.id);
    h.update([match transport {
        Transport::Ip => 0,
        Transport::Bluetooth => 1,
        Transport::Usb => 2,
        Transport::ExistingGateway => 3,
    }]);
    h.update(locator);
    h.update(current.digest().0);
    h.update(live.channel);
    match input.action {
        Action::Read => h.update([0]),
        Action::Write(value) => {
            h.update([1]);
            h.update(value.to_be_bytes());
        }
    }
    Ok(h.finalize().into())
}

/// One exclusive journal owner. Recovery is a read-only receipt lookup; an
/// unresolved original blocks new effects across process restart.
enum ReceiptOwner {
    Single(Journal),
    Mirrored(Box<MirroredJournal>),
}

pub struct PersistentFixtureOwner {
    journal: ReceiptOwner,
    stopped: bool,
}
impl PersistentFixtureOwner {
    pub fn new(journal: Journal) -> Self {
        Self {
            journal: ReceiptOwner::Single(journal),
            stopped: false,
        }
    }
    /// Both receipt histories must acknowledge reservations and terminal results.
    /// The caller must establish independent rollback domains for production use.
    pub fn new_mirrored(journal: MirroredJournal) -> Self {
        Self {
            journal: ReceiptOwner::Mirrored(Box::new(journal)),
            stopped: false,
        }
    }
    /// Protected host admission: open the exact existing approved roots.
    /// No single-journal fallback or implicit provisioning. The host must
    /// independently authenticate the owner and verify physical backing.
    pub fn open_protected(
        owner: crate::PeerId,
        primary: &ApprovedRoot,
        witness: &ApprovedRoot,
    ) -> Result<Self, PersistentError> {
        let journal = MirroredJournal::open_protected(owner, primary, witness)
            .map_err(PersistentError::Mirror)?;
        Ok(Self::new_mirrored(journal))
    }

    pub fn receipt(&mut self, original: u128) -> Result<Option<Entry>, PersistentError> {
        match &mut self.journal {
            ReceiptOwner::Single(j) => j.receipt(original).map_err(Into::into),
            ReceiptOwner::Mirrored(j) => j.receipt(original).map_err(PersistentError::Mirror),
        }
    }
    pub fn execute(
        &mut self,
        directory: &mut RouteDirectory,
        input: FixtureInvocation<'_>,
        adapter: &mut impl FixtureAdapter,
    ) -> Result<FixtureReceipt, PersistentError> {
        if self.stopped {
            return Err(FixtureExecutionError::Stopped.into());
        }
        if input.original == 0 {
            return Err(FixtureExecutionError::InvalidOriginal.into());
        }
        let owner = match &self.journal {
            ReceiptOwner::Single(j) => j.owner_id(),
            ReceiptOwner::Mirrored(j) => j.owner_id(),
        };
        if owner != input.profile.transport_peer {
            return Err(PersistentError::OwnerMismatch);
        }
        if !matches!(
            input.selected.observation().path,
            RoutePath::AdapterHint { .. }
        ) {
            return Err(FixtureExecutionError::NativePath.into());
        }
        let live = match catch_unwind(AssertUnwindSafe(|| {
            FixtureExecutionOwner::validate(directory, &input, adapter)
        })) {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => {
                self.stopped = true;
                return Err(FixtureExecutionError::ObservationUnavailable.into());
            }
        };
        let digest = binding(&input, &live)?;
        let deadline = input.selected.deadline().min(input.verified.expires_at());
        if Instant::now() >= deadline {
            return Err(FixtureExecutionError::Authority(RouteAuthorityError::Expired).into());
        }
        // Journal writes, syncs, and reads back before effect. A failed or
        // ambiguous reservation never reaches the execute callback.
        let reservation = match &mut self.journal {
            ReceiptOwner::Single(j) => j
                .reserve(input.original, digest)
                .map_err(PersistentError::Journal),
            ReceiptOwner::Mirrored(j) => j
                .reserve(input.original, digest)
                .map_err(PersistentError::Mirror),
        };
        if let Err(error) = reservation {
            if !matches!(
                &error,
                PersistentError::Journal(
                    JournalError::Duplicate | JournalError::Full | JournalError::Unresolved
                ) | PersistentError::Mirror(MirrorError::Journal(
                    JournalError::Duplicate | JournalError::Full | JournalError::Unresolved
                ))
            ) {
                self.stopped = true;
            }
            return Err(error);
        }
        // Reservation I/O can outlive a grant or deadline. Revalidate before
        // dispatch, including the exact authority and live channel binding.
        let ready = matches!(
            catch_unwind(AssertUnwindSafe(|| {
                FixtureExecutionOwner::validate(directory, &input, adapter)
                    .map(|v| binding(&input, &v).is_ok_and(|d| d == digest))
            })),
            Ok(Ok(true))
        ) && Instant::now() < deadline;
        // The live authority callback is external. Verify both retained
        // histories again after it, before any fixture backend effect.
        if ready {
            match self.receipt(input.original) {
                Ok(Some(entry))
                    if entry
                        == (Entry {
                            binding: digest,
                            receipt: Receipt::Pending,
                        }) => {}
                Ok(_) => {
                    self.stopped = true;
                    return Err(PersistentError::ReservationMismatch);
                }
                Err(error) => {
                    self.stopped = true;
                    return Err(error);
                }
            }
        }
        let observed = if ready && Instant::now() < deadline {
            match catch_unwind(AssertUnwindSafe(|| {
                adapter.execute(
                    input.original,
                    input.selected.observation(),
                    input.action,
                    deadline,
                )
            })) {
                Ok(Ok(value)) => Some(value),
                _ => None,
            }
        } else {
            None
        };
        let confirmed = observed.filter(|_| {
            Instant::now() < deadline
                && matches!(
                    catch_unwind(AssertUnwindSafe(|| {
                        FixtureExecutionOwner::validate(directory, &input, adapter)
                            .map(|v| binding(&input, &v).is_ok_and(|d| d == digest))
                    })),
                    Ok(Ok(true))
                )
        });
        let (receipt, result) = match confirmed {
            Some(value) => (Receipt::Confirmed(value), FixtureReceipt::Confirmed(value)),
            None => {
                self.stopped = true;
                (
                    Receipt::Uncertain(observed),
                    FixtureReceipt::Uncertain { observed },
                )
            }
        };
        let finalization = match &mut self.journal {
            ReceiptOwner::Single(j) => j
                .finish(input.original, digest, receipt)
                .map_err(|error| PersistentError::Finalization { error, observed }),
            ReceiptOwner::Mirrored(j) => j
                .finish(input.original, digest, receipt)
                .map_err(|error| PersistentError::MirrorFinalization { error, observed }),
        };
        if let Err(error) = finalization {
            self.stopped = true;
            return Err(error);
        }
        Ok(result)
    }
}

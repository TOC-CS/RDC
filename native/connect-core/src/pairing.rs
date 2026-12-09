#![forbid(unsafe_code)]

//! FC1 secure-pairing state contract for RDC Connect Core.
//!
//! # Trust boundaries
//!
//! This module is a pure, bounded state machine. It performs no networking,
//! discovery, cryptographic verification, key storage, OS trust operations, or
//! persistence.
//!
//! The trusted adapter is responsible for:
//!
//! * Authenticating peer identities and leaf pins. Discovery data is never
//!   authentication and has no representation in this module.
//! * Supplying a fresh nonce and monotonic millisecond timestamps from the
//!   configured clock epoch. The zero epoch constructor is a fixture default.
//! * Constructing [`AdapterVerifiedTranscript`] only after verifying the secure
//!   handshake and its transcript. The state machine only checks that the
//!   supplied digest matches the canonical typed claims.
//! * Constructing [`LocalOwnerApproval`] only after an explicit local-owner
//!   action, and [`AdapterVerifiedRemoteApproval`] only after verifying the
//!   remote participant's consent. Consent alone proves no durable enrollment.
//! * Constructing [`AdapterVerifiedRemoteCommit`] only after authenticating
//!   remote durable enrollment for the exact operation ticket and canonical
//!   authority-record digest. A local persistence receipt alone never enables
//!   authority.
//! * Constructing [`AdapterVerifiedContinuity`] only after verifying the
//!   rotation continuity proof. Its opaque proof digest is correlation data,
//!   not something this module can verify.
//! * Atomically applying [`AuthorityAction`] requests to the existing durable
//!   authority using the supplied compare-and-swap expectation, then reporting
//!   truthful outcomes.
//! * Inspecting that durable authority during explicit recovery.
//!
//! `AdapterVerified*` names describe adapter attestations, not proofs produced
//! by this module. Typed inputs alone do not establish authentication,
//! ownership, continuity, or persistence.
//!
//! # Authority and failure model
//!
//! An [`AuthorityAction`] is a request, not a persistence receipt. The
//! in-memory active record is only non-secret state metadata; it is not a
//! second credential store. Restart/rehydration policy belongs to the existing
//! durable authority adapter. Any serialization of these states is non-secret
//! metadata and cannot substitute for truthful adapter persistence evidence.
//!
//! Invitations are valid only while `now < expires_at`, with a maximum lifetime
//! of 300,000 milliseconds. At most eight offers are accepted per 60,000
//! millisecond window. Live nonce tombstones are never evicted under capacity
//! pressure. Expired entries may be pruned only after accepting a nondecreasing
//! clock observation in the configured epoch.
//! A commit or revocation freezes the affected local authority immediately.
//! Uncertain or partially observed durable outcomes enter fail-closed recovery,
//! emit no retry, and require an explicit [`Action::Recover`].

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

mod checkpoint;

/// Maximum number of simultaneously pending invitations.
pub const FC1_MAX_PENDING_INVITATIONS: usize = 8;

/// Maximum number of retained nonce tombstones, including live invitations.
pub const FC1_MAX_REPLAY_NONCES: usize = 32;

/// Maximum invitation lifetime, measured in milliseconds.
pub const FC1_MAX_INVITATION_LIFETIME_MS: u64 = 300_000;

/// Duration of an accepted-offer rate window, measured in milliseconds.
pub const FC1_OFFER_RATE_WINDOW_MS: u64 = 60_000;

/// Cancelling or denying an invitation does not refund this window's budget.
pub const FC1_MAX_OFFERS_PER_WINDOW: u8 = 8;

const TRANSCRIPT_DOMAIN: &[u8] = b"RDC-Connect/FC1/transcript/v1";
const INVITATION_DOMAIN: &[u8] = b"RDC-Connect/FC1/invitation-id/v1";
const AUTHORITY_DOMAIN: &[u8] = b"RDC-Connect/FC1/authority-record/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub [u8; 32]);

/// A leaf pin is deliberately a distinct type from a stable peer identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LeafPin(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetId(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Nonce(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InvitationId(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TranscriptDigest(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AuthorityRecordDigest(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(pub u64);

/// Identity of one monotonic clock domain, supplied by the trusted adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClockEpoch(pub [u8; 32]);

/// Milliseconds within the configured [`ClockEpoch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonotonicTime(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationTicket(pub u64);

/// Closed capability namespace. No arbitrary capability bits can be created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Capability {
    SessionView = 0,
    SessionControl = 1,
    FileTransfer = 2,
    Clipboard = 3,
    /// Synthetic Core fixture read permission; grants no session capability.
    ReadFixture = 4,
    /// Synthetic Core fixture write permission; grants no session capability.
    WriteFixture = 5,
}

impl Capability {
    pub const ALL: [Capability; 6] = [
        Capability::SessionView,
        Capability::SessionControl,
        Capability::FileTransfer,
        Capability::Clipboard,
        Capability::ReadFixture,
        Capability::WriteFixture,
    ];

    const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }
}

/// Default-deny capability set with private, validated bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapabilitySet(u8);

impl CapabilitySet {
    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn from_capability(capability: Capability) -> Self {
        Self(capability.bit())
    }

    pub fn insert(&mut self, capability: Capability) {
        self.0 |= capability.bit();
    }

    pub fn remove(&mut self, capability: Capability) {
        self.0 &= !capability.bit();
    }

    pub const fn contains(self, capability: Capability) -> bool {
        self.0 & capability.bit() != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn is_subset_of(self, other: Self) -> bool {
        self.0 & !other.0 == 0
    }

    const fn bits(self) -> u8 {
        self.0
    }
}

impl From<Capability> for CapabilitySet {
    fn from(capability: Capability) -> Self {
        Self::from_capability(capability)
    }
}

/// Canonical transcript claims. `capabilities` is the exact proposed grant,
/// not an offered superset and not an owner-attenuated value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptClaims {
    pub local_peer: PeerId,
    pub remote_peer: PeerId,
    pub local_leaf_pin: LeafPin,
    pub remote_leaf_pin: LeafPin,
    pub target: TargetId,
    pub generation: Generation,
    pub nonce: Nonce,
    pub expires_at: MonotonicTime,
    pub capabilities: CapabilitySet,
    pub clock_epoch: ClockEpoch,
}

impl TranscriptClaims {
    /// Binds both role-ordered identities, both pins, target, generation,
    /// nonce, expiry, clock epoch, and exact capability selection.
    pub fn digest(&self) -> TranscriptDigest {
        let mut hash = Sha256::new();
        hash.update(TRANSCRIPT_DOMAIN);
        hash.update([1u8]);
        hash.update(self.local_peer.0);
        hash.update(self.remote_peer.0);
        hash.update(self.local_leaf_pin.0);
        hash.update(self.remote_leaf_pin.0);
        hash.update(self.target.0);
        hash.update(self.generation.0.to_be_bytes());
        hash.update(self.nonce.0);
        hash.update(self.expires_at.0.to_be_bytes());
        hash.update([self.capabilities.bits()]);
        hash.update(self.clock_epoch.0);
        TranscriptDigest(finish(hash))
    }
}

/// Trusted-adapter attestation that a transcript was verified externally.
///
/// Construction performs no cryptographic verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterVerifiedTranscript {
    claims: TranscriptClaims,
    supplied_digest: TranscriptDigest,
}

impl AdapterVerifiedTranscript {
    /// # Trust boundary
    ///
    /// Call only from the trusted adapter after authenticating the handshake
    /// and verifying the transcript. This constructor itself proves nothing.
    pub fn from_trusted_adapter(
        claims: TranscriptClaims,
        supplied_digest: TranscriptDigest,
    ) -> Self {
        Self {
            claims,
            supplied_digest,
        }
    }

    pub fn claims(&self) -> &TranscriptClaims {
        &self.claims
    }

    pub fn supplied_digest(&self) -> TranscriptDigest {
        self.supplied_digest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvitationTerms {
    pub nonce: Nonce,
    pub local_leaf_pin: LeafPin,
    pub remote_peer: PeerId,
    pub remote_leaf_pin: LeafPin,
    pub target: TargetId,
    pub generation: Generation,
    pub capabilities: CapabilitySet,
    pub expires_at: MonotonicTime,
    pub clock_epoch: ClockEpoch,
}

impl InvitationTerms {
    pub fn transcript_claims(&self, local_peer: PeerId) -> TranscriptClaims {
        TranscriptClaims {
            local_peer,
            remote_peer: self.remote_peer,
            local_leaf_pin: self.local_leaf_pin,
            remote_leaf_pin: self.remote_leaf_pin,
            target: self.target,
            generation: self.generation,
            nonce: self.nonce,
            expires_at: self.expires_at,
            capabilities: self.capabilities,
            clock_epoch: self.clock_epoch,
        }
    }

    pub fn invitation_id(&self, local_peer: PeerId) -> InvitationId {
        invitation_id_for(&self.transcript_claims(local_peer))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvitationKind {
    Pairing,
    Rotation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfferInvitation {
    pub kind: InvitationKind,
    pub terms: InvitationTerms,
    pub now: MonotonicTime,
}

/// Explicit local-owner approval, bound to one invitation, transcript, and
/// exact capability selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalOwnerApproval {
    invitation_id: InvitationId,
    transcript_digest: TranscriptDigest,
    capabilities: CapabilitySet,
}

impl LocalOwnerApproval {
    /// # Trust boundary
    ///
    /// The adapter must call this only after the local owner explicitly
    /// approves the displayed authenticated terms. This type is not proof of
    /// that UI action.
    pub fn from_trusted_adapter(
        invitation_id: InvitationId,
        transcript_digest: TranscriptDigest,
        capabilities: CapabilitySet,
    ) -> Self {
        Self {
            invitation_id,
            transcript_digest,
            capabilities,
        }
    }

    pub fn invitation_id(&self) -> InvitationId {
        self.invitation_id
    }

    pub fn transcript_digest(&self) -> TranscriptDigest {
        self.transcript_digest
    }

    pub fn capabilities(&self) -> CapabilitySet {
        self.capabilities
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalOwnerDecision {
    Approve(LocalOwnerApproval),
    Deny { transcript_digest: TranscriptDigest },
}

/// Trusted-adapter attestation of remote owner consent, with no persistence
/// implication. Durable remote enrollment requires a separate receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterVerifiedRemoteApproval {
    invitation_id: InvitationId,
    transcript_digest: TranscriptDigest,
    capabilities: CapabilitySet,
}

impl AdapterVerifiedRemoteApproval {
    /// # Trust boundary
    ///
    /// The adapter must verify the remote approval before constructing this
    /// value. No remote cryptographic proof is checked here.
    pub fn from_trusted_adapter(
        invitation_id: InvitationId,
        transcript_digest: TranscriptDigest,
        capabilities: CapabilitySet,
    ) -> Self {
        Self {
            invitation_id,
            transcript_digest,
            capabilities,
        }
    }
}

/// Trusted-adapter attestation of remote durable enrollment for one exact
/// operation and authority record. Construction verifies no cryptography or
/// storage and must occur only at the trusted adapter boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterVerifiedRemoteCommit {
    ticket: OperationTicket,
    record_digest: AuthorityRecordDigest,
}

impl AdapterVerifiedRemoteCommit {
    /// # Trust boundary
    ///
    /// The adapter must authenticate the peer's durable receipt and correlate
    /// it to this local operation ticket and exact role-ordered authority
    /// record before calling this constructor. A remote owner's approval or
    /// transport success cannot supply this evidence.
    pub fn from_trusted_adapter(
        ticket: OperationTicket,
        record_digest: AuthorityRecordDigest,
    ) -> Self {
        Self {
            ticket,
            record_digest,
        }
    }

    pub fn ticket(&self) -> OperationTicket {
        self.ticket
    }

    pub fn record_digest(&self) -> AuthorityRecordDigest {
        self.record_digest
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuityClaims {
    pub old_generation: Generation,
    pub new_generation: Generation,
    pub local_peer: PeerId,
    pub remote_peer: PeerId,
    pub old_local_leaf_pin: LeafPin,
    pub new_local_leaf_pin: LeafPin,
    pub old_remote_leaf_pin: LeafPin,
    pub new_remote_leaf_pin: LeafPin,
    pub target: TargetId,
    pub transcript_digest: TranscriptDigest,
}

/// Trusted-adapter attestation that an external continuity proof was verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterVerifiedContinuity {
    claims: ContinuityClaims,
    opaque_proof_digest: [u8; 32],
}

impl AdapterVerifiedContinuity {
    /// # Trust boundary
    ///
    /// `opaque_proof_digest` is not validated by this module. The trusted
    /// adapter must verify a real continuity proof bound to `claims` before
    /// constructing this attestation.
    pub fn from_trusted_adapter(claims: ContinuityClaims, opaque_proof_digest: [u8; 32]) -> Self {
        Self {
            claims,
            opaque_proof_digest,
        }
    }

    pub fn claims(&self) -> &ContinuityClaims {
        &self.claims
    }

    pub fn opaque_proof_digest(&self) -> [u8; 32] {
        self.opaque_proof_digest
    }
}

/// Non-secret authority metadata for the existing durable authority adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorityRecord {
    pub generation: Generation,
    pub local_peer: PeerId,
    pub remote_peer: PeerId,
    pub local_leaf_pin: LeafPin,
    pub remote_leaf_pin: LeafPin,
    pub target: TargetId,
    pub capabilities: CapabilitySet,
    pub transcript_digest: TranscriptDigest,
}

impl AuthorityRecord {
    pub fn digest(&self) -> AuthorityRecordDigest {
        let mut hash = Sha256::new();
        hash.update(AUTHORITY_DOMAIN);
        hash.update([1u8]);
        hash.update(self.generation.0.to_be_bytes());
        hash.update(self.local_peer.0);
        hash.update(self.remote_peer.0);
        hash.update(self.local_leaf_pin.0);
        hash.update(self.remote_leaf_pin.0);
        hash.update(self.target.0);
        hash.update([self.capabilities.bits()]);
        hash.update(self.transcript_digest.0);
        AuthorityRecordDigest(finish(hash))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallAuthority {
    pub ticket: OperationTicket,
    /// Compare-and-swap expectation. `None` means no prior authority.
    pub expected_previous: Option<AuthorityRecord>,
    pub record: AuthorityRecord,
    /// Present only for rotation.
    pub continuity: Option<AdapterVerifiedContinuity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevokeAuthority {
    pub ticket: OperationTicket,
    /// The adapter must revoke only if this is still the current authority.
    pub expected_current: AuthorityRecord,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthorityAction {
    Install(Box<InstallAuthority>),
    Revoke(Box<RevokeAuthority>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The adapter observed this exact record after the install.
    Applied { record: Box<AuthorityRecord> },
    /// Definitive statement that the install did not occur.
    NotApplied,
    /// The adapter cannot determine whether all, part, or none was applied.
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitResult {
    pub ticket: OperationTicket,
    pub outcome: CommitOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevokeOutcome {
    Applied,
    NotApplied,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevokeResult {
    pub ticket: OperationTicket,
    pub outcome: RevokeOutcome,
}

/// Explicit adapter observation of the existing durable authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryObservation {
    /// `None` means the adapter definitively observed no durable authority.
    Current(Option<Box<AuthorityRecord>>),
    /// The adapter still cannot determine the durable state.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Offer(OfferInvitation),
    CancelInvitation {
        invitation_id: InvitationId,
    },
    BindTranscript {
        invitation_id: InvitationId,
        transcript: AdapterVerifiedTranscript,
        now: MonotonicTime,
    },
    RecordLocalOwnerDecision {
        invitation_id: InvitationId,
        decision: LocalOwnerDecision,
    },
    RecordRemoteApproval {
        invitation_id: InvitationId,
        approval: AdapterVerifiedRemoteApproval,
    },
    BindContinuity {
        invitation_id: InvitationId,
        continuity: AdapterVerifiedContinuity,
    },
    Commit {
        invitation_id: InvitationId,
        now: MonotonicTime,
    },
    CommitResult(CommitResult),
    RecordRemoteCommit {
        ticket: OperationTicket,
        acknowledgement: AdapterVerifiedRemoteCommit,
    },
    Revoke {
        generation: Generation,
    },
    RevokeResult(RevokeResult),
    Recover {
        ticket: OperationTicket,
        observation: RecoveryObservation,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryReason {
    UncertainCommit,
    PartialOrMismatchedCommit,
    RotationNotApplied,
    UncertainRevocation,
    RevocationNotApplied,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    InvitationOffered {
        invitation_id: InvitationId,
    },
    InvitationCancelled {
        invitation_id: InvitationId,
    },
    TranscriptBound {
        invitation_id: InvitationId,
    },
    LocalOwnerApproved {
        invitation_id: InvitationId,
    },
    InvitationDenied {
        invitation_id: InvitationId,
    },
    RemoteApprovalRecorded {
        invitation_id: InvitationId,
    },
    ContinuityBound {
        invitation_id: InvitationId,
    },
    ReadyToCommit {
        invitation_id: InvitationId,
    },
    CommitStarted {
        ticket: OperationTicket,
        generation: Generation,
    },
    Committed {
        ticket: OperationTicket,
        generation: Generation,
    },
    LocalCommitRecorded {
        ticket: OperationTicket,
        generation: Generation,
    },
    RemoteCommitRecorded {
        ticket: OperationTicket,
        generation: Generation,
    },
    CommitNotApplied {
        ticket: OperationTicket,
        generation: Generation,
    },
    RecoveryRequired {
        ticket: OperationTicket,
        reason: RecoveryReason,
    },
    RecoveryStillRequired {
        ticket: OperationTicket,
    },
    RecoveryMismatch {
        ticket: OperationTicket,
    },
    Recovered {
        ticket: OperationTicket,
        active_generation: Option<Generation>,
    },
    RevocationStarted {
        ticket: OperationTicket,
        generation: Generation,
    },
    Revoked {
        ticket: OperationTicket,
        generation: Generation,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transition {
    /// At most one durable request is emitted, and only for an explicit
    /// Commit or Revoke action. Recovery never emits an automatic retry.
    pub authority_action: Option<AuthorityAction>,
    pub event: Event,
}

impl Transition {
    fn new(event: Event) -> Self {
        Self {
            authority_action: None,
            event,
        }
    }

    fn with_action(authority_action: AuthorityAction, event: Event) -> Self {
        Self {
            authority_action: Some(authority_action),
            event,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    PendingCapacity,
    ReplayCapacity,
    ReplayDetected,
    InvitationNotFound,
    InvitationExpired,
    InvitationLifetime,
    ClockRollback,
    ClockEpochMismatch,
    RateLimited,
    InvalidCheckpoint,
    InvalidState(&'static str),
    LocalIdentityMismatch,
    PeerMismatch,
    AlreadyPaired,
    NoActiveAuthority,
    AuthorityBusy,
    RecoveryRequired,
    TranscriptMismatch,
    TranscriptDigestMismatch,
    ApprovalMismatch,
    ContinuityRequired,
    ContinuityMismatch,
    StaleGeneration {
        presented: Generation,
        high_watermark: Generation,
    },
    GenerationMismatch,
    InvalidTicket,
    NoDurableOperation,
    NoRecoveryState,
    TicketExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenialReason {
    NoActiveAuthority,
    AuthorityFrozen,
    RecoveryRequired,
    StaleGeneration,
    GenerationMismatch,
    PeerMismatch,
    TargetMismatch,
    CapabilityDenied,
}

#[derive(Clone, Debug)]
struct Invitation {
    kind: InvitationKind,
    terms: InvitationTerms,
    transcript: Option<AdapterVerifiedTranscript>,
    local_owner: Option<LocalOwnerApproval>,
    remote_approval: Option<AdapterVerifiedRemoteApproval>,
    continuity: Option<AdapterVerifiedContinuity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallKind {
    Pairing,
    Rotation,
}

#[derive(Clone, Debug)]
struct InstallOperation {
    ticket: OperationTicket,
    kind: InstallKind,
    expected: AuthorityRecord,
    previous: Option<AuthorityRecord>,
    continuity: Option<AdapterVerifiedContinuity>,
    local_applied: bool,
    remote_applied: bool,
}

impl InstallOperation {
    fn authority_action(&self) -> AuthorityAction {
        AuthorityAction::Install(Box::new(InstallAuthority {
            ticket: self.ticket,
            expected_previous: self.previous.clone(),
            record: self.expected.clone(),
            continuity: self.continuity.clone(),
        }))
    }
}

#[derive(Clone, Debug)]
struct RevokeOperation {
    ticket: OperationTicket,
    record: AuthorityRecord,
}

impl RevokeOperation {
    fn authority_action(&self) -> AuthorityAction {
        AuthorityAction::Revoke(Box::new(RevokeAuthority {
            ticket: self.ticket,
            expected_current: self.record.clone(),
        }))
    }
}

#[derive(Clone, Debug)]
enum DurableOperation {
    Install(Box<InstallOperation>),
    Revoke(Box<RevokeOperation>),
}

#[derive(Clone, Debug)]
enum RecoveryState {
    Install(Box<InstallOperation>),
    Revoke(Box<RevokeOperation>),
}

impl RecoveryState {
    fn ticket(&self) -> OperationTicket {
        match self {
            Self::Install(operation) => operation.ticket,
            Self::Revoke(operation) => operation.ticket,
        }
    }
}

/// Bounded pure state machine. It stores no keys and no durable credentials.
#[derive(Clone, Debug)]
pub struct PairingContract {
    local_peer: PeerId,
    local_leaf_pin: LeafPin,
    /// Highest generation ever reserved by a commit attempt.
    high_watermark: Generation,
    /// Usable only when no durable operation or recovery is in progress.
    active: Option<AuthorityRecord>,
    invitations: BTreeMap<InvitationId, Invitation>,
    replay_nonces: BTreeMap<Nonce, MonotonicTime>,
    operation: Option<DurableOperation>,
    recovery: Option<RecoveryState>,
    next_ticket: u64,
    clock_epoch: ClockEpoch,
    last_now: MonotonicTime,
    rate_window_start: Option<MonotonicTime>,
    rate_count: u8,
    /// Identity of the most recently completed bilateral installation, used
    /// solely to recognize exact duplicate receipts until the next operation.
    active_ticket: Option<OperationTicket>,
}

impl PairingContract {
    /// Fixture-compatible constructor using the zero clock epoch. Production
    /// adapters should identify their monotonic clock with `new_with_epoch`.
    pub fn new(local_peer: PeerId, local_leaf_pin: LeafPin) -> Self {
        Self::new_with_epoch(local_peer, local_leaf_pin, ClockEpoch([0; 32]))
    }

    pub fn new_with_epoch(
        local_peer: PeerId,
        local_leaf_pin: LeafPin,
        clock_epoch: ClockEpoch,
    ) -> Self {
        Self {
            local_peer,
            local_leaf_pin,
            high_watermark: Generation(0),
            active: None,
            invitations: BTreeMap::new(),
            replay_nonces: BTreeMap::new(),
            operation: None,
            recovery: None,
            next_ticket: 1,
            clock_epoch,
            last_now: MonotonicTime(0),
            rate_window_start: None,
            rate_count: 0,
            active_ticket: None,
        }
    }

    pub fn handle(&mut self, action: Action) -> Result<Transition, Error> {
        // Observe time before any timed action can prune or alter state. A
        // rejected invitation still supplies a truthful clock observation.
        let now = match &action {
            Action::Offer(offer) => Some(offer.now),
            Action::BindTranscript { now, .. } | Action::Commit { now, .. } => Some(*now),
            _ => None,
        };
        if let Some(now) = now {
            if now < self.last_now {
                return Err(Error::ClockRollback);
            }
            self.last_now = now;
        }

        match action {
            Action::Offer(offer) => self.offer(offer),
            Action::CancelInvitation { invitation_id } => self.cancel(invitation_id),
            Action::BindTranscript {
                invitation_id,
                transcript,
                now,
            } => self.bind_transcript(invitation_id, transcript, now),
            Action::RecordLocalOwnerDecision {
                invitation_id,
                decision,
            } => self.record_local_owner_decision(invitation_id, decision),
            Action::RecordRemoteApproval {
                invitation_id,
                approval,
            } => self.record_remote_approval(invitation_id, approval),
            Action::BindContinuity {
                invitation_id,
                continuity,
            } => self.bind_continuity(invitation_id, continuity),
            Action::Commit { invitation_id, now } => self.commit(invitation_id, now),
            Action::CommitResult(result) => self.commit_result(result),
            Action::RecordRemoteCommit {
                ticket,
                acknowledgement,
            } => self.record_remote_commit(ticket, acknowledgement),
            Action::Revoke { generation } => self.revoke(generation),
            Action::RevokeResult(result) => self.revoke_result(result),
            Action::Recover {
                ticket,
                observation,
            } => self.recover(ticket, observation),
        }
    }

    /// Default-deny authorization check against the active exact generation,
    /// peer, target, and capability selection.
    pub fn authorize(
        &self,
        generation: Generation,
        remote_peer: PeerId,
        target: TargetId,
        capability: Capability,
    ) -> Result<(), DenialReason> {
        if self.recovery.is_some() {
            return Err(DenialReason::RecoveryRequired);
        }
        if self.operation.is_some() {
            return Err(DenialReason::AuthorityFrozen);
        }

        let record = self
            .active
            .as_ref()
            .ok_or(DenialReason::NoActiveAuthority)?;

        if generation != record.generation {
            return Err(if generation.0 <= self.high_watermark.0 {
                DenialReason::StaleGeneration
            } else {
                DenialReason::GenerationMismatch
            });
        }
        if remote_peer != record.remote_peer {
            return Err(DenialReason::PeerMismatch);
        }
        if target != record.target {
            return Err(DenialReason::TargetMismatch);
        }
        if !record.capabilities.contains(capability) {
            return Err(DenialReason::CapabilityDenied);
        }
        Ok(())
    }

    pub fn active_record(&self) -> Option<&AuthorityRecord> {
        if self.operation.is_some() || self.recovery.is_some() {
            None
        } else {
            self.active.as_ref()
        }
    }

    pub fn active_generation(&self) -> Option<Generation> {
        self.active_record().map(|record| record.generation)
    }

    pub fn local_peer(&self) -> PeerId {
        self.local_peer
    }

    pub fn local_leaf_pin(&self) -> LeafPin {
        self.local_leaf_pin
    }

    pub fn clock_epoch(&self) -> ClockEpoch {
        self.clock_epoch
    }

    /// Locally durable metadata established by adapter evidence, independently
    /// of whether bilateral authority is enabled. Before an install receipt,
    /// the previous local record remains the known compare-and-swap value.
    /// An uncertain recovery state makes no claim about local durable storage.
    pub fn local_committed_record(&self) -> Option<&AuthorityRecord> {
        if self.recovery.is_some() {
            return None;
        }
        match self.operation.as_ref() {
            Some(DurableOperation::Install(operation)) if operation.local_applied => {
                Some(&operation.expected)
            }
            Some(DurableOperation::Install(operation)) => operation.previous.as_ref(),
            Some(DurableOperation::Revoke(operation)) => Some(&operation.record),
            None => self.active.as_ref(),
        }
    }

    /// Returns the original durable request for correlation and recovery.
    /// This read-only view never authorizes executing or retrying the action.
    /// It remains present after a local receipt while remote durability is
    /// pending, and while an uncertain outcome requires explicit observation.
    pub fn pending_authority_action(&self) -> Option<AuthorityAction> {
        match self.operation.as_ref() {
            Some(DurableOperation::Install(operation)) => Some(operation.authority_action()),
            Some(DurableOperation::Revoke(operation)) => Some(operation.authority_action()),
            None => match self.recovery.as_ref() {
                Some(RecoveryState::Install(operation)) => Some(operation.authority_action()),
                Some(RecoveryState::Revoke(operation)) => Some(operation.authority_action()),
                None => None,
            },
        }
    }

    pub fn high_watermark(&self) -> Generation {
        self.high_watermark
    }

    pub fn pending_invitations(&self) -> usize {
        self.invitations.len()
    }

    pub fn replay_tombstones(&self) -> usize {
        self.replay_nonces.len()
    }

    pub fn is_recovery_required(&self) -> bool {
        self.recovery.is_some()
    }

    pub fn has_operation_in_flight(&self) -> bool {
        self.operation.is_some()
    }

    fn ensure_idle(&self) -> Result<(), Error> {
        if self.recovery.is_some() {
            Err(Error::RecoveryRequired)
        } else if self.operation.is_some() {
            Err(Error::AuthorityBusy)
        } else {
            Ok(())
        }
    }

    fn prune_expired(&mut self, now: MonotonicTime) {
        self.invitations
            .retain(|_, invitation| invitation.terms.expires_at.0 > now.0);
        self.replay_nonces
            .retain(|_, expires_at| expires_at.0 > now.0);
    }

    fn stale_if_not_newer(&self, generation: Generation) -> Result<(), Error> {
        if generation.0 <= self.high_watermark.0 {
            Err(Error::StaleGeneration {
                presented: generation,
                high_watermark: self.high_watermark,
            })
        } else {
            Ok(())
        }
    }

    fn allocate_ticket(&mut self) -> Result<OperationTicket, Error> {
        if self.next_ticket == 0 {
            return Err(Error::TicketExhausted);
        }
        let ticket = OperationTicket(self.next_ticket);
        self.next_ticket = self.next_ticket.checked_add(1).unwrap_or(0);
        Ok(ticket)
    }

    fn activate(&mut self, record: AuthorityRecord) {
        self.local_leaf_pin = record.local_leaf_pin;
        self.active = Some(record);
    }

    fn offer(&mut self, offer: OfferInvitation) -> Result<Transition, Error> {
        self.prune_expired(offer.now);
        self.ensure_idle()?;

        let terms = offer.terms;
        if terms.clock_epoch != self.clock_epoch {
            return Err(Error::ClockEpochMismatch);
        }
        if terms.expires_at.0 <= offer.now.0 {
            return Err(Error::InvitationExpired);
        }
        if terms.expires_at.0 - offer.now.0 > FC1_MAX_INVITATION_LIFETIME_MS {
            return Err(Error::InvitationLifetime);
        }
        self.stale_if_not_newer(terms.generation)?;

        if terms.remote_peer == self.local_peer {
            return Err(Error::PeerMismatch);
        }
        if self.replay_nonces.contains_key(&terms.nonce) {
            return Err(Error::ReplayDetected);
        }

        match offer.kind {
            InvitationKind::Pairing => {
                if self.active.is_some() {
                    return Err(Error::AlreadyPaired);
                }
                if terms.local_leaf_pin != self.local_leaf_pin {
                    return Err(Error::LocalIdentityMismatch);
                }
            }
            InvitationKind::Rotation => {
                let active = self.active.as_ref().ok_or(Error::NoActiveAuthority)?;
                if terms.remote_peer != active.remote_peer {
                    return Err(Error::PeerMismatch);
                }
            }
        }

        let invitation_id = terms.invitation_id(self.local_peer);
        if self.invitations.contains_key(&invitation_id) {
            return Err(Error::ReplayDetected);
        }
        if self.invitations.len() >= FC1_MAX_PENDING_INVITATIONS {
            return Err(Error::PendingCapacity);
        }
        if self.replay_nonces.len() >= FC1_MAX_REPLAY_NONCES {
            return Err(Error::ReplayCapacity);
        }

        let starts_new_window = self
            .rate_window_start
            .is_none_or(|start| offer.now.0.saturating_sub(start.0) >= FC1_OFFER_RATE_WINDOW_MS);
        if !starts_new_window && self.rate_count >= FC1_MAX_OFFERS_PER_WINDOW {
            return Err(Error::RateLimited);
        }

        if starts_new_window {
            self.rate_window_start = Some(offer.now);
            self.rate_count = 1;
        } else {
            self.rate_count += 1;
        }
        self.replay_nonces.insert(terms.nonce, terms.expires_at);
        self.invitations.insert(
            invitation_id,
            Invitation {
                kind: offer.kind,
                terms,
                transcript: None,
                local_owner: None,
                remote_approval: None,
                continuity: None,
            },
        );

        Ok(Transition::new(Event::InvitationOffered { invitation_id }))
    }

    fn cancel(&mut self, invitation_id: InvitationId) -> Result<Transition, Error> {
        if self.invitations.remove(&invitation_id).is_some() {
            Ok(Transition::new(Event::InvitationCancelled {
                invitation_id,
            }))
        } else {
            Err(Error::InvitationNotFound)
        }
    }

    fn bind_transcript(
        &mut self,
        invitation_id: InvitationId,
        transcript: AdapterVerifiedTranscript,
        now: MonotonicTime,
    ) -> Result<Transition, Error> {
        let invitation = self
            .invitations
            .get(&invitation_id)
            .ok_or(Error::InvitationNotFound)?;

        if now.0 >= invitation.terms.expires_at.0 {
            self.invitations.remove(&invitation_id);
            return Err(Error::InvitationExpired);
        }
        if invitation.transcript.is_some() {
            return Err(Error::InvalidState("transcript already bound"));
        }

        let expected_claims = invitation.terms.transcript_claims(self.local_peer);
        if transcript.claims() != &expected_claims {
            return Err(Error::TranscriptMismatch);
        }

        let expected_digest = expected_claims.digest();
        if transcript.supplied_digest() != expected_digest {
            return Err(Error::TranscriptDigestMismatch);
        }

        self.invitations
            .get_mut(&invitation_id)
            .expect("invitation existence checked above")
            .transcript = Some(transcript);

        Ok(Transition::new(Event::TranscriptBound { invitation_id }))
    }

    fn record_local_owner_decision(
        &mut self,
        invitation_id: InvitationId,
        decision: LocalOwnerDecision,
    ) -> Result<Transition, Error> {
        let invitation = self
            .invitations
            .get(&invitation_id)
            .ok_or(Error::InvitationNotFound)?;

        let transcript = invitation
            .transcript
            .as_ref()
            .ok_or(Error::InvalidState("transcript not bound"))?;
        let expected_digest = transcript.claims().digest();

        match decision {
            LocalOwnerDecision::Deny { transcript_digest } => {
                if transcript_digest != expected_digest {
                    return Err(Error::ApprovalMismatch);
                }
                self.invitations.remove(&invitation_id);
                Ok(Transition::new(Event::InvitationDenied { invitation_id }))
            }
            LocalOwnerDecision::Approve(approval) => {
                let invitation = self
                    .invitations
                    .get_mut(&invitation_id)
                    .expect("invitation existence checked above");

                if approval.invitation_id != invitation_id
                    || approval.transcript_digest != expected_digest
                    || approval.capabilities != invitation.terms.capabilities
                {
                    return Err(Error::ApprovalMismatch);
                }

                if let Some(previous) = invitation.local_owner.as_ref() {
                    if previous != &approval {
                        return Err(Error::ApprovalMismatch);
                    }
                    return Ok(Transition::new(Event::LocalOwnerApproved { invitation_id }));
                }
                invitation.local_owner = Some(approval);
                Ok(Transition::new(Event::LocalOwnerApproved { invitation_id }))
            }
        }
    }

    fn record_remote_approval(
        &mut self,
        invitation_id: InvitationId,
        approval: AdapterVerifiedRemoteApproval,
    ) -> Result<Transition, Error> {
        let invitation = self
            .invitations
            .get_mut(&invitation_id)
            .ok_or(Error::InvitationNotFound)?;

        if invitation.local_owner.is_none() {
            return Err(Error::InvalidState("local owner approval missing"));
        }
        let transcript = invitation
            .transcript
            .as_ref()
            .ok_or(Error::InvalidState("transcript not bound"))?;
        let expected_digest = transcript.claims().digest();

        if approval.invitation_id != invitation_id
            || approval.transcript_digest != expected_digest
            || approval.capabilities != invitation.terms.capabilities
        {
            return Err(Error::ApprovalMismatch);
        }

        if let Some(previous) = invitation.remote_approval.as_ref() {
            if previous != &approval {
                return Err(Error::ApprovalMismatch);
            }
        }
        invitation.remote_approval = Some(approval);

        let ready = invitation.kind == InvitationKind::Pairing || invitation.continuity.is_some();

        if ready {
            Ok(Transition::new(Event::ReadyToCommit { invitation_id }))
        } else {
            Ok(Transition::new(Event::RemoteApprovalRecorded {
                invitation_id,
            }))
        }
    }

    fn bind_continuity(
        &mut self,
        invitation_id: InvitationId,
        continuity: AdapterVerifiedContinuity,
    ) -> Result<Transition, Error> {
        let invitation = self
            .invitations
            .get(&invitation_id)
            .ok_or(Error::InvitationNotFound)?;

        if invitation.kind != InvitationKind::Rotation {
            return Err(Error::InvalidState("continuity is only valid for rotation"));
        }
        if invitation.continuity.is_some() {
            return Err(Error::InvalidState("continuity already bound"));
        }

        let transcript = invitation
            .transcript
            .as_ref()
            .ok_or(Error::InvalidState("transcript not bound"))?;
        let transcript_digest = transcript.claims().digest();
        let terms = invitation.terms;
        let active = self.active.clone().ok_or(Error::NoActiveAuthority)?;

        let expected = ContinuityClaims {
            old_generation: active.generation,
            new_generation: terms.generation,
            local_peer: self.local_peer,
            remote_peer: active.remote_peer,
            old_local_leaf_pin: active.local_leaf_pin,
            new_local_leaf_pin: terms.local_leaf_pin,
            old_remote_leaf_pin: active.remote_leaf_pin,
            new_remote_leaf_pin: terms.remote_leaf_pin,
            target: terms.target,
            transcript_digest,
        };

        if continuity.claims() != &expected {
            return Err(Error::ContinuityMismatch);
        }

        self.invitations
            .get_mut(&invitation_id)
            .expect("invitation existence checked above")
            .continuity = Some(continuity);

        Ok(Transition::new(Event::ContinuityBound { invitation_id }))
    }

    fn commit(
        &mut self,
        invitation_id: InvitationId,
        now: MonotonicTime,
    ) -> Result<Transition, Error> {
        self.ensure_idle()?;

        let expired = {
            let invitation = self
                .invitations
                .get(&invitation_id)
                .ok_or(Error::InvitationNotFound)?;
            now.0 >= invitation.terms.expires_at.0
        };
        if expired {
            self.invitations.remove(&invitation_id);
            return Err(Error::InvitationExpired);
        }

        let (kind, terms, transcript_digest, continuity) = {
            let invitation = self
                .invitations
                .get(&invitation_id)
                .ok_or(Error::InvitationNotFound)?;

            let transcript = invitation
                .transcript
                .as_ref()
                .ok_or(Error::InvalidState("transcript not bound"))?;

            if invitation.local_owner.is_none() || invitation.remote_approval.is_none() {
                return Err(Error::InvalidState("bilateral approval incomplete"));
            }
            if invitation.kind == InvitationKind::Rotation && invitation.continuity.is_none() {
                return Err(Error::ContinuityRequired);
            }

            (
                invitation.kind,
                invitation.terms,
                transcript.claims().digest(),
                invitation.continuity.clone(),
            )
        };

        self.stale_if_not_newer(terms.generation)?;
        if terms.clock_epoch != self.clock_epoch {
            return Err(Error::ClockEpochMismatch);
        }

        let previous = match kind {
            InvitationKind::Pairing => {
                if self.active.is_some() {
                    return Err(Error::AlreadyPaired);
                }
                if terms.local_leaf_pin != self.local_leaf_pin {
                    return Err(Error::LocalIdentityMismatch);
                }
                None
            }
            InvitationKind::Rotation => {
                let active = self.active.as_ref().ok_or(Error::NoActiveAuthority)?;
                if terms.remote_peer != active.remote_peer {
                    return Err(Error::PeerMismatch);
                }
                let expected_continuity = ContinuityClaims {
                    old_generation: active.generation,
                    new_generation: terms.generation,
                    local_peer: self.local_peer,
                    remote_peer: active.remote_peer,
                    old_local_leaf_pin: active.local_leaf_pin,
                    new_local_leaf_pin: terms.local_leaf_pin,
                    old_remote_leaf_pin: active.remote_leaf_pin,
                    new_remote_leaf_pin: terms.remote_leaf_pin,
                    target: terms.target,
                    transcript_digest,
                };
                if continuity
                    .as_ref()
                    .ok_or(Error::ContinuityRequired)?
                    .claims()
                    != &expected_continuity
                {
                    return Err(Error::ContinuityMismatch);
                }
                Some(active.clone())
            }
        };

        let expected = AuthorityRecord {
            generation: terms.generation,
            local_peer: self.local_peer,
            remote_peer: terms.remote_peer,
            local_leaf_pin: terms.local_leaf_pin,
            remote_leaf_pin: terms.remote_leaf_pin,
            target: terms.target,
            capabilities: terms.capabilities,
            transcript_digest,
        };

        let ticket = self.allocate_ticket()?;
        // Every pending approval was made against the pre-commit context.
        // Keep its replay nonce while retiring the obsolete invitation itself.
        self.invitations.clear();

        // Reserve the generation before any durable outcome. It can never be
        // reused, including after an uncertain commit or recovery.
        self.high_watermark = terms.generation;

        // Freeze any prior authority before the request leaves the module.
        self.active = None;
        self.active_ticket = None;

        let install_kind = match kind {
            InvitationKind::Pairing => InstallKind::Pairing,
            InvitationKind::Rotation => InstallKind::Rotation,
        };

        self.operation = Some(DurableOperation::Install(Box::new(InstallOperation {
            ticket,
            kind: install_kind,
            expected: expected.clone(),
            previous: previous.clone(),
            continuity: continuity.clone(),
            local_applied: false,
            remote_applied: false,
        })));

        let action = AuthorityAction::Install(Box::new(InstallAuthority {
            ticket,
            expected_previous: previous,
            record: expected,
            continuity,
        }));

        Ok(Transition::with_action(
            action,
            Event::CommitStarted {
                ticket,
                generation: terms.generation,
            },
        ))
    }

    /// Activates only an installation whose exact local and remote durable
    /// evidence is known. Callers establish these facts before entering here.
    fn activate_install(&mut self, operation: InstallOperation) {
        debug_assert!(operation.local_applied && operation.remote_applied);
        self.operation = None;
        self.recovery = None;
        self.active_ticket = Some(operation.ticket);
        self.activate(operation.expected);
    }

    fn commit_result(&mut self, result: CommitResult) -> Result<Transition, Error> {
        if self.active_ticket == Some(result.ticket)
            && self.operation.is_none()
            && self.recovery.is_none()
        {
            let active = self.active.as_ref().ok_or(Error::NoDurableOperation)?;
            return match result.outcome {
                CommitOutcome::Applied { record } if record.as_ref() == active => {
                    Ok(Transition::new(Event::Committed {
                        ticket: result.ticket,
                        generation: active.generation,
                    }))
                }
                _ => Err(Error::InvalidState("conflicting local commit receipt")),
            };
        }
        if self.recovery.is_some() {
            // Once uncertainty has been reported, only an explicit exact
            // recovery observation can establish local durable state.
            return Err(Error::RecoveryRequired);
        }

        let mut operation = match self.operation.as_ref() {
            Some(DurableOperation::Install(operation)) => operation.clone(),
            Some(DurableOperation::Revoke(_)) => {
                return Err(Error::InvalidState(
                    "commit result for a non-install operation",
                ));
            }
            None => return Err(Error::NoDurableOperation),
        };
        if result.ticket != operation.ticket {
            return Err(Error::InvalidTicket);
        }
        if operation.local_applied {
            match &result.outcome {
                CommitOutcome::Applied { record } if record.as_ref() == &operation.expected => {}
                _ => return Err(Error::InvalidState("conflicting local commit receipt")),
            }
        }

        let ticket = operation.ticket;
        let generation = operation.expected.generation;
        match result.outcome {
            CommitOutcome::Applied { record } if record.as_ref() == &operation.expected => {
                operation.local_applied = true;
                if operation.remote_applied {
                    self.activate_install(*operation);
                    Ok(Transition::new(Event::Committed { ticket, generation }))
                } else {
                    self.operation = Some(DurableOperation::Install(operation));
                    Ok(Transition::new(Event::LocalCommitRecorded {
                        ticket,
                        generation,
                    }))
                }
            }
            CommitOutcome::Applied { .. } => {
                self.operation = None;
                self.recovery = Some(RecoveryState::Install(operation));
                Ok(Transition::new(Event::RecoveryRequired {
                    ticket,
                    reason: RecoveryReason::PartialOrMismatchedCommit,
                }))
            }
            CommitOutcome::NotApplied => {
                self.operation = None;
                match operation.kind {
                    InstallKind::Pairing => {
                        // The invitation and reserved generation remain consumed.
                        // Any remote success alone grants no local authority.
                        Ok(Transition::new(Event::CommitNotApplied {
                            ticket,
                            generation,
                        }))
                    }
                    InstallKind::Rotation => {
                        self.recovery = Some(RecoveryState::Install(operation));
                        Ok(Transition::new(Event::RecoveryRequired {
                            ticket,
                            reason: RecoveryReason::RotationNotApplied,
                        }))
                    }
                }
            }
            CommitOutcome::Uncertain => {
                self.operation = None;
                self.recovery = Some(RecoveryState::Install(operation));
                Ok(Transition::new(Event::RecoveryRequired {
                    ticket,
                    reason: RecoveryReason::UncertainCommit,
                }))
            }
        }
    }

    fn record_remote_commit(
        &mut self,
        ticket: OperationTicket,
        acknowledgement: AdapterVerifiedRemoteCommit,
    ) -> Result<Transition, Error> {
        if acknowledgement.ticket != ticket {
            return Err(Error::InvalidTicket);
        }

        if let Some(recovery) = self.recovery.as_mut() {
            let operation = match recovery {
                RecoveryState::Install(operation) => operation,
                RecoveryState::Revoke(_) => {
                    return Err(Error::InvalidState("remote commit for a revocation"));
                }
            };
            if ticket != operation.ticket {
                return Err(Error::InvalidTicket);
            }
            if acknowledgement.record_digest != operation.expected.digest() {
                return Err(Error::ApprovalMismatch);
            }
            // Preserve authenticated remote evidence without inferring anything
            // about the uncertain local write or releasing the recovery freeze.
            operation.remote_applied = true;
            return Ok(Transition::new(Event::RemoteCommitRecorded {
                ticket,
                generation: operation.expected.generation,
            }));
        }

        let mut operation = match self.operation.as_ref() {
            Some(DurableOperation::Install(operation)) => operation.clone(),
            Some(DurableOperation::Revoke(_)) => {
                return Err(Error::InvalidState("remote commit for a revocation"));
            }
            None => {
                let active = self.active.as_ref().ok_or(Error::NoDurableOperation)?;
                if self.active_ticket != Some(ticket) {
                    return Err(Error::InvalidTicket);
                }
                if acknowledgement.record_digest != active.digest() {
                    return Err(Error::ApprovalMismatch);
                }
                return Ok(Transition::new(Event::Committed {
                    ticket,
                    generation: active.generation,
                }));
            }
        };
        if ticket != operation.ticket {
            return Err(Error::InvalidTicket);
        }
        if acknowledgement.record_digest != operation.expected.digest() {
            return Err(Error::ApprovalMismatch);
        }
        operation.remote_applied = true;
        let generation = operation.expected.generation;
        if operation.local_applied {
            self.activate_install(*operation);
            Ok(Transition::new(Event::Committed { ticket, generation }))
        } else {
            self.operation = Some(DurableOperation::Install(operation));
            Ok(Transition::new(Event::RemoteCommitRecorded {
                ticket,
                generation,
            }))
        }
    }

    fn revoke(&mut self, generation: Generation) -> Result<Transition, Error> {
        self.ensure_idle()?;

        let record = self.active.clone().ok_or(Error::NoActiveAuthority)?;
        if generation != record.generation {
            return Err(if generation.0 <= self.high_watermark.0 {
                Error::StaleGeneration {
                    presented: generation,
                    high_watermark: self.high_watermark,
                }
            } else {
                Error::GenerationMismatch
            });
        }

        let ticket = self.allocate_ticket()?;

        // Local invalidation is immediate. No path restores this generation
        // merely because durable revocation later reports NotApplied.
        self.active = None;
        self.active_ticket = None;
        self.invitations.clear();
        self.operation = Some(DurableOperation::Revoke(Box::new(RevokeOperation {
            ticket,
            record: record.clone(),
        })));

        Ok(Transition::with_action(
            AuthorityAction::Revoke(Box::new(RevokeAuthority {
                ticket,
                expected_current: record,
            })),
            Event::RevocationStarted { ticket, generation },
        ))
    }

    fn revoke_result(&mut self, result: RevokeResult) -> Result<Transition, Error> {
        let operation = self.operation.take().ok_or(Error::NoDurableOperation)?;

        let operation = match operation {
            DurableOperation::Revoke(operation) => operation,
            other => {
                self.operation = Some(other);
                return Err(Error::InvalidState(
                    "revoke result for a non-revoke operation",
                ));
            }
        };

        if result.ticket != operation.ticket {
            self.operation = Some(DurableOperation::Revoke(operation));
            return Err(Error::InvalidTicket);
        }

        let ticket = operation.ticket;
        let generation = operation.record.generation;

        match result.outcome {
            RevokeOutcome::Applied => Ok(Transition::new(Event::Revoked { ticket, generation })),
            RevokeOutcome::NotApplied => {
                self.recovery = Some(RecoveryState::Revoke(operation));
                Ok(Transition::new(Event::RecoveryRequired {
                    ticket,
                    reason: RecoveryReason::RevocationNotApplied,
                }))
            }
            RevokeOutcome::Uncertain => {
                self.recovery = Some(RecoveryState::Revoke(operation));
                Ok(Transition::new(Event::RecoveryRequired {
                    ticket,
                    reason: RecoveryReason::UncertainRevocation,
                }))
            }
        }
    }

    fn recover(
        &mut self,
        ticket: OperationTicket,
        observation: RecoveryObservation,
    ) -> Result<Transition, Error> {
        let recovery = self.recovery.take().ok_or(Error::NoRecoveryState)?;

        if recovery.ticket() != ticket {
            self.recovery = Some(recovery);
            return Err(Error::InvalidTicket);
        }

        match recovery {
            RecoveryState::Install(mut operation) => match observation {
                RecoveryObservation::Unknown => {
                    self.recovery = Some(RecoveryState::Install(operation));
                    Ok(Transition::new(Event::RecoveryStillRequired { ticket }))
                }
                RecoveryObservation::Current(observed) => {
                    if observed.as_deref() == Some(&operation.expected) {
                        let generation = operation.expected.generation;
                        operation.local_applied = true;
                        if operation.remote_applied {
                            self.activate_install(*operation);
                            Ok(Transition::new(Event::Recovered {
                                ticket,
                                active_generation: Some(generation),
                            }))
                        } else {
                            // The exact local state is now known, while the
                            // original operation still awaits remote evidence.
                            self.operation = Some(DurableOperation::Install(operation));
                            Ok(Transition::new(Event::Recovered {
                                ticket,
                                active_generation: None,
                            }))
                        }
                    } else if observed.is_none() {
                        // Durable state definitely has no authority. This is
                        // safe, but no prior generation is resurrected.
                        self.active = None;
                        Ok(Transition::new(Event::Recovered {
                            ticket,
                            active_generation: None,
                        }))
                    } else {
                        // This includes the pre-rotation record. Observing its
                        // old pins grants no permission to restore authority.
                        // Recovery remains frozen pending a safe exact result.
                        self.recovery = Some(RecoveryState::Install(operation));
                        Ok(Transition::new(Event::RecoveryMismatch { ticket }))
                    }
                }
            },
            RecoveryState::Revoke(operation) => match observation {
                RecoveryObservation::Unknown => {
                    self.recovery = Some(RecoveryState::Revoke(operation));
                    Ok(Transition::new(Event::RecoveryStillRequired { ticket }))
                }
                RecoveryObservation::Current(None) => Ok(Transition::new(Event::Recovered {
                    ticket,
                    active_generation: None,
                })),
                RecoveryObservation::Current(Some(_)) => {
                    // This includes the old record still being present. Keep
                    // the revoked generation permanently unusable locally.
                    self.recovery = Some(RecoveryState::Revoke(operation));
                    Ok(Transition::new(Event::RecoveryMismatch { ticket }))
                }
            },
        }
    }
}

fn finish(hash: Sha256) -> [u8; 32] {
    let output = hash.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&output);
    bytes
}

fn invitation_id_for(claims: &TranscriptClaims) -> InvitationId {
    let mut hash = Sha256::new();
    hash.update(INVITATION_DOMAIN);
    hash.update([1u8]);
    hash.update(claims.digest().0);
    InvitationId(finish(hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(byte: u8) -> PeerId {
        PeerId([byte; 32])
    }

    fn pin(byte: u8) -> LeafPin {
        LeafPin([byte; 32])
    }

    fn capability_set(capabilities: &[Capability]) -> CapabilitySet {
        let mut set = CapabilitySet::empty();
        for capability in capabilities {
            set.insert(*capability);
        }
        set
    }

    fn base_terms(nonce_byte: u8) -> InvitationTerms {
        InvitationTerms {
            nonce: Nonce([nonce_byte; 32]),
            local_leaf_pin: pin(9),
            remote_peer: peer(2),
            remote_leaf_pin: pin(8),
            target: TargetId([7; 32]),
            generation: Generation(1),
            capabilities: capability_set(&[Capability::SessionView]),
            expires_at: MonotonicTime(100),
            clock_epoch: ClockEpoch([0; 32]),
        }
    }

    fn new_core() -> PairingContract {
        PairingContract::new(peer(1), pin(9))
    }

    fn offer(
        core: &mut PairingContract,
        kind: InvitationKind,
        terms: InvitationTerms,
        now: u64,
    ) -> InvitationId {
        match core
            .handle(Action::Offer(OfferInvitation {
                kind,
                terms,
                now: MonotonicTime(now),
            }))
            .unwrap()
            .event
        {
            Event::InvitationOffered { invitation_id } => invitation_id,
            other => panic!("expected invitation, got {other:?}"),
        }
    }

    fn transcript_for(
        core: &PairingContract,
        terms: &InvitationTerms,
    ) -> AdapterVerifiedTranscript {
        let claims = terms.transcript_claims(core.local_peer);
        let digest = claims.digest();
        AdapterVerifiedTranscript::from_trusted_adapter(claims, digest)
    }

    fn bind(
        core: &mut PairingContract,
        invitation_id: InvitationId,
        terms: &InvitationTerms,
        now: u64,
    ) {
        let transcript = transcript_for(core, terms);
        core.handle(Action::BindTranscript {
            invitation_id,
            transcript,
            now: MonotonicTime(now),
        })
        .unwrap();
    }

    fn approve_both(core: &mut PairingContract, invitation_id: InvitationId) {
        let (digest, capabilities) = {
            let invitation = core.invitations.get(&invitation_id).unwrap();
            (
                invitation.transcript.as_ref().unwrap().claims().digest(),
                invitation.terms.capabilities,
            )
        };

        core.handle(Action::RecordLocalOwnerDecision {
            invitation_id,
            decision: LocalOwnerDecision::Approve(LocalOwnerApproval::from_trusted_adapter(
                invitation_id,
                digest,
                capabilities,
            )),
        })
        .unwrap();

        core.handle(Action::RecordRemoteApproval {
            invitation_id,
            approval: AdapterVerifiedRemoteApproval::from_trusted_adapter(
                invitation_id,
                digest,
                capabilities,
            ),
        })
        .unwrap();
    }

    fn prepare_invitation(
        core: &mut PairingContract,
        kind: InvitationKind,
        terms: InvitationTerms,
    ) -> InvitationId {
        // Repeated positive setups on one contract share a monotonic clock.
        let now = core.last_now.0.max(1);
        let invitation_id = offer(core, kind, terms, now);
        bind(core, invitation_id, &terms, now);
        approve_both(core, invitation_id);
        invitation_id
    }

    fn take_install(
        core: &mut PairingContract,
        invitation_id: InvitationId,
        now: u64,
    ) -> InstallAuthority {
        match core
            .handle(Action::Commit {
                invitation_id,
                now: MonotonicTime(now),
            })
            .unwrap()
            .authority_action
        {
            Some(AuthorityAction::Install(request)) => *request,
            other => panic!("expected install action, got {other:?}"),
        }
    }

    fn pair_with_terms(core: &mut PairingContract, terms: InvitationTerms) -> AuthorityRecord {
        let invitation_id = prepare_invitation(core, InvitationKind::Pairing, terms);
        let request = take_install(core, invitation_id, 3);
        let record = request.record.clone();

        core.handle(Action::CommitResult(CommitResult {
            ticket: request.ticket,
            outcome: CommitOutcome::Applied {
                record: Box::new(record.clone()),
            },
        }))
        .unwrap();
        acknowledge_remote(core, &request);

        record
    }

    fn acknowledge_remote(core: &mut PairingContract, request: &InstallAuthority) {
        core.handle(Action::RecordRemoteCommit {
            ticket: request.ticket,
            acknowledgement: AdapterVerifiedRemoteCommit::from_trusted_adapter(
                request.ticket,
                request.record.digest(),
            ),
        })
        .unwrap();
    }

    fn continuity_claims(
        core: &PairingContract,
        terms: &InvitationTerms,
        old: &AuthorityRecord,
    ) -> ContinuityClaims {
        ContinuityClaims {
            old_generation: old.generation,
            new_generation: terms.generation,
            local_peer: core.local_peer,
            remote_peer: old.remote_peer,
            old_local_leaf_pin: old.local_leaf_pin,
            new_local_leaf_pin: terms.local_leaf_pin,
            old_remote_leaf_pin: old.remote_leaf_pin,
            new_remote_leaf_pin: terms.remote_leaf_pin,
            target: terms.target,
            transcript_digest: terms.transcript_claims(core.local_peer).digest(),
        }
    }

    #[test]
    fn default_deny_and_exact_capability_selection() {
        let mut core = new_core();
        let selected = capability_set(&[Capability::SessionView]);
        let terms = InvitationTerms {
            capabilities: selected,
            ..base_terms(1)
        };

        let record = pair_with_terms(&mut core, terms);

        assert_eq!(
            core.authorize(
                record.generation,
                record.remote_peer,
                record.target,
                Capability::SessionView,
            ),
            Ok(())
        );
        assert_eq!(
            core.authorize(
                record.generation,
                record.remote_peer,
                record.target,
                Capability::SessionControl,
            ),
            Err(DenialReason::CapabilityDenied)
        );

        let mut superset = selected;
        superset.insert(Capability::SessionControl);
        assert!(selected.is_subset_of(superset));
        assert!(!superset.is_subset_of(selected));
        assert_eq!(CapabilitySet::default(), CapabilitySet::empty());
    }

    #[test]
    fn transcript_mismatch_and_digest_mismatch_are_rejected() {
        let mut core = new_core();
        let terms = base_terms(2);
        let invitation_id = offer(&mut core, InvitationKind::Pairing, terms, 1);

        let mut wrong_claims = terms.transcript_claims(core.local_peer);
        wrong_claims.target = TargetId([0x55; 32]);
        let wrong_digest = wrong_claims.digest();
        let wrong_transcript =
            AdapterVerifiedTranscript::from_trusted_adapter(wrong_claims, wrong_digest);

        assert_eq!(
            core.handle(Action::BindTranscript {
                invitation_id,
                transcript: wrong_transcript,
                now: MonotonicTime(2),
            })
            .unwrap_err(),
            Error::TranscriptMismatch
        );

        let claims = terms.transcript_claims(core.local_peer);
        let bad_digest_transcript =
            AdapterVerifiedTranscript::from_trusted_adapter(claims, TranscriptDigest([0u8; 32]));
        assert_eq!(
            core.handle(Action::BindTranscript {
                invitation_id,
                transcript: bad_digest_transcript,
                now: MonotonicTime(2),
            })
            .unwrap_err(),
            Error::TranscriptDigestMismatch
        );

        bind(&mut core, invitation_id, &terms, 2);

        let digest = terms.transcript_claims(core.local_peer).digest();
        let attenuated =
            LocalOwnerApproval::from_trusted_adapter(invitation_id, digest, CapabilitySet::empty());
        assert_eq!(
            core.handle(Action::RecordLocalOwnerDecision {
                invitation_id,
                decision: LocalOwnerDecision::Approve(attenuated),
            })
            .unwrap_err(),
            Error::ApprovalMismatch
        );
    }

    #[test]
    fn expiry_is_fail_closed_at_the_deadline() {
        let mut core = new_core();
        let terms = InvitationTerms {
            expires_at: MonotonicTime(20),
            ..base_terms(3)
        };

        let invitation_id = offer(&mut core, InvitationKind::Pairing, terms, 10);
        let transcript = transcript_for(&core, &terms);

        assert_eq!(
            core.handle(Action::BindTranscript {
                invitation_id,
                transcript,
                now: MonotonicTime(20),
            })
            .unwrap_err(),
            Error::InvitationExpired
        );
        assert_eq!(core.pending_invitations(), 0);

        // The second expiry case is an independent clock history.
        let mut core = new_core();
        let terms = InvitationTerms {
            nonce: Nonce([4; 32]),
            expires_at: MonotonicTime(20),
            ..base_terms(4)
        };
        let invitation_id = offer(&mut core, InvitationKind::Pairing, terms, 10);
        bind(&mut core, invitation_id, &terms, 19);

        assert_eq!(
            core.handle(Action::Commit {
                invitation_id,
                now: MonotonicTime(20),
            })
            .unwrap_err(),
            Error::InvitationExpired
        );
        assert!(core.active_record().is_none());
    }

    #[test]
    fn nonce_replay_and_invitation_reuse_are_denied() {
        let mut core = new_core();
        let terms = base_terms(5);
        let invitation_id = offer(&mut core, InvitationKind::Pairing, terms, 1);

        assert_eq!(
            core.handle(Action::Offer(OfferInvitation {
                kind: InvitationKind::Pairing,
                terms,
                now: MonotonicTime(1),
            }))
            .unwrap_err(),
            Error::ReplayDetected
        );

        bind(&mut core, invitation_id, &terms, 2);
        approve_both(&mut core, invitation_id);
        let _request = take_install(&mut core, invitation_id, 3);

        let transcript = transcript_for(&core, &terms);
        assert_eq!(
            core.handle(Action::BindTranscript {
                invitation_id,
                transcript,
                now: MonotonicTime(4),
            })
            .unwrap_err(),
            Error::InvitationNotFound
        );
    }

    #[test]
    fn uncertain_and_partial_commits_fail_closed_and_require_recovery() {
        let mut core = new_core();
        let terms = base_terms(6);
        let invitation_id = prepare_invitation(&mut core, InvitationKind::Pairing, terms);
        let request = take_install(&mut core, invitation_id, 3);
        let ticket = request.ticket;
        let expected = request.record.clone();

        let transition = core
            .handle(Action::CommitResult(CommitResult {
                ticket,
                outcome: CommitOutcome::Uncertain,
            }))
            .unwrap();

        assert!(matches!(
            transition.event,
            Event::RecoveryRequired {
                reason: RecoveryReason::UncertainCommit,
                ..
            }
        ));
        assert!(core.is_recovery_required());
        assert!(transition.authority_action.is_none());
        assert_eq!(
            core.authorize(
                expected.generation,
                expected.remote_peer,
                expected.target,
                Capability::SessionView,
            ),
            Err(DenialReason::RecoveryRequired)
        );

        let transition = core
            .handle(Action::Recover {
                ticket,
                observation: RecoveryObservation::Unknown,
            })
            .unwrap();
        assert!(transition.authority_action.is_none());
        assert!(matches!(
            transition.event,
            Event::RecoveryStillRequired { .. }
        ));

        assert_eq!(
            core.handle(Action::Offer(OfferInvitation {
                kind: InvitationKind::Pairing,
                terms: base_terms(60),
                now: MonotonicTime(4),
            }))
            .unwrap_err(),
            Error::RecoveryRequired
        );

        core.handle(Action::Recover {
            ticket,
            observation: RecoveryObservation::Current(Some(Box::new(expected.clone()))),
        })
        .unwrap();
        acknowledge_remote(&mut core, &request);

        assert!(!core.is_recovery_required());
        assert_eq!(
            core.authorize(
                expected.generation,
                expected.remote_peer,
                expected.target,
                Capability::SessionView,
            ),
            Ok(())
        );

        // A mismatched "Applied" receipt is treated as a possible partial
        // commit and never activates the returned record.
        let mut second = new_core();
        let invitation_id =
            prepare_invitation(&mut second, InvitationKind::Pairing, base_terms(61));
        let request = take_install(&mut second, invitation_id, 3);
        let mut partial = request.record.clone();
        partial.capabilities = CapabilitySet::empty();

        let transition = second
            .handle(Action::CommitResult(CommitResult {
                ticket: request.ticket,
                outcome: CommitOutcome::Applied {
                    record: Box::new(partial),
                },
            }))
            .unwrap();

        assert!(matches!(
            transition.event,
            Event::RecoveryRequired {
                reason: RecoveryReason::PartialOrMismatchedCommit,
                ..
            }
        ));
        assert!(second.active_record().is_none());

        second
            .handle(Action::Recover {
                ticket: request.ticket,
                observation: RecoveryObservation::Current(Some(Box::new(request.record.clone()))),
            })
            .unwrap();
        acknowledge_remote(&mut second, &request);
        assert_eq!(second.active_generation(), Some(request.record.generation));
    }

    #[test]
    fn revocation_immediately_invalidates_the_generation() {
        let mut core = new_core();
        let record = pair_with_terms(&mut core, base_terms(7));

        assert_eq!(
            core.handle(Action::Revoke {
                generation: Generation(0),
            })
            .unwrap_err(),
            Error::StaleGeneration {
                presented: Generation(0),
                high_watermark: Generation(1),
            }
        );

        let request = match core
            .handle(Action::Revoke {
                generation: record.generation,
            })
            .unwrap()
            .authority_action
        {
            Some(AuthorityAction::Revoke(request)) => request,
            other => panic!("expected revoke action, got {other:?}"),
        };

        assert!(core.active_record().is_none());
        assert!(core
            .authorize(
                record.generation,
                record.remote_peer,
                record.target,
                Capability::SessionView,
            )
            .is_err());

        core.handle(Action::RevokeResult(RevokeResult {
            ticket: request.ticket,
            outcome: RevokeOutcome::Uncertain,
        }))
        .unwrap();
        assert!(core.is_recovery_required());

        // Observing the old durable record does not resurrect the revoked
        // generation.
        let transition = core
            .handle(Action::Recover {
                ticket: request.ticket,
                observation: RecoveryObservation::Current(Some(Box::new(record.clone()))),
            })
            .unwrap();
        assert!(matches!(transition.event, Event::RecoveryMismatch { .. }));
        assert!(core.is_recovery_required());

        core.handle(Action::Recover {
            ticket: request.ticket,
            observation: RecoveryObservation::Current(None),
        })
        .unwrap();
        assert!(!core.is_recovery_required());

        let old_generation_terms = InvitationTerms {
            nonce: Nonce([8; 32]),
            generation: Generation(1),
            ..base_terms(8)
        };
        assert!(matches!(
            core.handle(Action::Offer(OfferInvitation {
                kind: InvitationKind::Pairing,
                terms: old_generation_terms,
                now: MonotonicTime(5),
            })),
            Err(Error::StaleGeneration { .. })
        ));

        let new_generation_terms = InvitationTerms {
            nonce: Nonce([9; 32]),
            generation: Generation(2),
            ..base_terms(9)
        };
        assert!(core
            .handle(Action::Offer(OfferInvitation {
                kind: InvitationKind::Pairing,
                terms: new_generation_terms,
                now: MonotonicTime(5),
            }))
            .is_ok());
    }

    #[test]
    fn rotation_requires_owner_bilateral_approval_and_adapter_continuity() {
        let mut core = new_core();
        let old = pair_with_terms(&mut core, base_terms(10));

        let rotation_terms = InvitationTerms {
            nonce: Nonce([11; 32]),
            local_leaf_pin: pin(12),
            remote_leaf_pin: pin(13),
            generation: Generation(2),
            capabilities: capability_set(&[Capability::SessionControl]),
            ..base_terms(11)
        };

        let invitation_id = prepare_invitation(&mut core, InvitationKind::Rotation, rotation_terms);

        assert_eq!(
            core.handle(Action::Commit {
                invitation_id,
                now: MonotonicTime(3),
            })
            .unwrap_err(),
            Error::ContinuityRequired
        );

        let mut bad_claims = continuity_claims(&core, &rotation_terms, &old);
        bad_claims.old_generation = Generation(0);
        let bad_continuity = AdapterVerifiedContinuity::from_trusted_adapter(bad_claims, [1; 32]);

        assert_eq!(
            core.handle(Action::BindContinuity {
                invitation_id,
                continuity: bad_continuity,
            })
            .unwrap_err(),
            Error::ContinuityMismatch
        );

        let continuity = AdapterVerifiedContinuity::from_trusted_adapter(
            continuity_claims(&core, &rotation_terms, &old),
            [2; 32],
        );
        core.handle(Action::BindContinuity {
            invitation_id,
            continuity,
        })
        .unwrap();

        let request = take_install(&mut core, invitation_id, 3);
        assert_eq!(request.expected_previous, Some(old.clone()));
        assert!(request.continuity.is_some());

        // The old generation is frozen before the durable result arrives.
        assert!(core.active_record().is_none());
        assert_eq!(
            core.authorize(
                old.generation,
                old.remote_peer,
                old.target,
                Capability::SessionView,
            ),
            Err(DenialReason::AuthorityFrozen)
        );

        let new_record = request.record.clone();
        core.handle(Action::CommitResult(CommitResult {
            ticket: request.ticket,
            outcome: CommitOutcome::Applied {
                record: Box::new(new_record.clone()),
            },
        }))
        .unwrap();
        acknowledge_remote(&mut core, &request);

        assert_eq!(core.active_generation(), Some(Generation(2)));
        assert_eq!(core.local_leaf_pin, rotation_terms.local_leaf_pin);

        assert_eq!(
            core.authorize(
                old.generation,
                old.remote_peer,
                old.target,
                Capability::SessionView,
            ),
            Err(DenialReason::StaleGeneration)
        );
        assert_eq!(
            core.authorize(
                new_record.generation,
                new_record.remote_peer,
                new_record.target,
                Capability::SessionControl,
            ),
            Ok(())
        );
        assert_eq!(
            core.authorize(
                new_record.generation,
                new_record.remote_peer,
                new_record.target,
                Capability::SessionView,
            ),
            Err(DenialReason::CapabilityDenied)
        );
    }

    #[test]
    fn pending_and_replay_capacities_fail_closed() {
        let mut core = new_core();

        for index in 0..FC1_MAX_PENDING_INVITATIONS {
            let nonce = index as u8 + 1;
            offer(&mut core, InvitationKind::Pairing, base_terms(nonce), 1);
        }

        assert_eq!(
            core.handle(Action::Offer(OfferInvitation {
                kind: InvitationKind::Pairing,
                terms: base_terms(200),
                now: MonotonicTime(1),
            }))
            .unwrap_err(),
            Error::PendingCapacity
        );

        let mut replay_core = new_core();
        for index in 0..FC1_MAX_REPLAY_NONCES {
            let nonce = index as u8 + 1;
            // Preserve all live tombstones while respecting accepted-offer
            // policy across four separate minute windows.
            let now = 1 + (index as u64 / 8) * FC1_OFFER_RATE_WINDOW_MS;
            let invitation_id = offer(
                &mut replay_core,
                InvitationKind::Pairing,
                InvitationTerms {
                    expires_at: MonotonicTime(300_001),
                    ..base_terms(nonce)
                },
                now,
            );
            replay_core
                .handle(Action::CancelInvitation { invitation_id })
                .unwrap();
        }

        assert_eq!(replay_core.pending_invitations(), 0);
        assert_eq!(replay_core.replay_tombstones(), FC1_MAX_REPLAY_NONCES);
        assert_eq!(
            replay_core
                .handle(Action::Offer(OfferInvitation {
                    kind: InvitationKind::Pairing,
                    terms: InvitationTerms {
                        expires_at: MonotonicTime(300_001),
                        ..base_terms(201)
                    },
                    now: MonotonicTime(180_001),
                }))
                .unwrap_err(),
            Error::ReplayCapacity
        );
    }
}

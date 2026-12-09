//! Deterministic checkpoint codec for trusted durable pairing snapshots.
//!
//! The trailing SHA-256 checksum detects accidental corruption only. It does
//! not authenticate a snapshot and cannot prevent rollback to an older valid
//! snapshot. Rollback resistance requires the externally supplied
//! `minimum_generation` floor (and, in general, an external trusted counter or
//! store). A counter stored in the same replaceable snapshot cannot provide
//! that protection.
//!
//! Typed adapter attestations are reconstructed solely while restoring the
//! trusted durable store. This codec never treats network messages as trusted
//! adapter output.

use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const CHECKPOINT_MAGIC: &[u8; 8] = b"RDCFCP01";
const CHECKPOINT_MAX_BYTES: usize = 65_536;
const CHECKPOINT_DIGEST_BYTES: usize = 32;
const CHECKPOINT_MAX_PENDING: usize = 8;
const CHECKPOINT_MAX_NONCES: usize = 32;
const CHECKPOINT_CAPABILITY_MASK: u8 = 0x3f;

fn checkpoint_error() -> Error {
    Error::InvalidCheckpoint
}

fn checkpoint_require(condition: bool) -> Result<(), Error> {
    if condition {
        Ok(())
    } else {
        Err(checkpoint_error())
    }
}

fn checkpoint_claims_equal(a: &TranscriptClaims, b: &TranscriptClaims) -> bool {
    a.local_peer == b.local_peer
        && a.remote_peer == b.remote_peer
        && a.local_leaf_pin == b.local_leaf_pin
        && a.remote_leaf_pin == b.remote_leaf_pin
        && a.target == b.target
        && a.generation == b.generation
        && a.nonce == b.nonce
        && a.expires_at == b.expires_at
        && a.capabilities.0 == b.capabilities.0
        && a.clock_epoch == b.clock_epoch
}

fn checkpoint_continuity_equal(a: &ContinuityClaims, b: &ContinuityClaims) -> bool {
    a.old_generation == b.old_generation
        && a.new_generation == b.new_generation
        && a.local_peer == b.local_peer
        && a.remote_peer == b.remote_peer
        && a.old_local_leaf_pin == b.old_local_leaf_pin
        && a.new_local_leaf_pin == b.new_local_leaf_pin
        && a.old_remote_leaf_pin == b.old_remote_leaf_pin
        && a.new_remote_leaf_pin == b.new_remote_leaf_pin
        && a.target == b.target
        && a.transcript_digest == b.transcript_digest
}

fn checkpoint_validate_ticket(ticket: OperationTicket, next_ticket: u64) -> Result<(), Error> {
    checkpoint_require(ticket.0 != 0)?;
    if next_ticket == 0 {
        // Zero is the exhausted-next-ticket sentinel. The only ticket that can
        // credibly remain live/completed at exhaustion is u64::MAX.
        checkpoint_require(ticket.0 == u64::MAX)?;
    } else {
        checkpoint_require(ticket.0 < next_ticket)?;
    }
    Ok(())
}

fn checkpoint_validate_authority(
    record: &AuthorityRecord,
    state: &PairingContract,
) -> Result<(), Error> {
    checkpoint_require(record.local_peer == state.local_peer)?;
    checkpoint_require(record.remote_peer != state.local_peer)?;
    checkpoint_require(record.generation.0 != 0)?;
    checkpoint_require(record.generation.0 <= state.high_watermark.0)?;
    checkpoint_require(record.capabilities.0 & !CHECKPOINT_CAPABILITY_MASK == 0)?;
    Ok(())
}

fn checkpoint_validate_install(
    operation: &InstallOperation,
    state: &PairingContract,
    recovery: bool,
) -> Result<(), Error> {
    checkpoint_validate_ticket(operation.ticket, state.next_ticket)?;
    checkpoint_validate_authority(&operation.expected, state)?;
    checkpoint_require(operation.expected.generation == state.high_watermark)?;

    // An ordinary pending operation with both sides applied should already
    // have become active. Recovery may retain this evidence without activating
    // anything during restore.
    if !recovery {
        checkpoint_require(!(operation.local_applied && operation.remote_applied))?;
    }

    match &operation.kind {
        InstallKind::Pairing => {
            checkpoint_require(operation.previous.is_none())?;
            checkpoint_require(operation.continuity.is_none())?;
        }
        InstallKind::Rotation => {
            let previous = match &operation.previous {
                Some(previous) => previous,
                None => return Err(checkpoint_error()),
            };
            let continuity = match &operation.continuity {
                Some(continuity) => continuity,
                None => return Err(checkpoint_error()),
            };

            checkpoint_validate_authority(previous, state)?;
            checkpoint_require(previous.generation.0 < operation.expected.generation.0)?;
            checkpoint_require(previous.local_peer == operation.expected.local_peer)?;
            checkpoint_require(previous.remote_peer == operation.expected.remote_peer)?;

            let expected_claims = ContinuityClaims {
                old_generation: previous.generation,
                new_generation: operation.expected.generation,
                local_peer: state.local_peer,
                remote_peer: operation.expected.remote_peer,
                old_local_leaf_pin: previous.local_leaf_pin,
                new_local_leaf_pin: operation.expected.local_leaf_pin,
                old_remote_leaf_pin: previous.remote_leaf_pin,
                new_remote_leaf_pin: operation.expected.remote_leaf_pin,
                target: operation.expected.target,
                transcript_digest: operation.expected.transcript_digest,
            };
            checkpoint_require(checkpoint_continuity_equal(
                &continuity.claims,
                &expected_claims,
            ))?;
        }
    }
    Ok(())
}

fn checkpoint_validate_revoke(
    operation: &RevokeOperation,
    state: &PairingContract,
) -> Result<(), Error> {
    checkpoint_validate_ticket(operation.ticket, state.next_ticket)?;
    checkpoint_validate_authority(&operation.record, state)?;
    checkpoint_require(operation.record.generation == state.high_watermark)?;
    checkpoint_require(state.active.is_none())?;
    Ok(())
}

fn checkpoint_validate_invitation(
    key: &InvitationId,
    invitation: &Invitation,
    state: &PairingContract,
    invitation_nonces: &mut BTreeSet<Nonce>,
) -> Result<(), Error> {
    let terms = &invitation.terms;

    checkpoint_require(*key == terms.invitation_id(state.local_peer))?;
    checkpoint_require(invitation_nonces.insert(terms.nonce))?;
    checkpoint_require(state.replay_nonces.get(&terms.nonce) == Some(&terms.expires_at))?;

    checkpoint_require(terms.clock_epoch == state.clock_epoch)?;
    checkpoint_require(terms.generation.0 > state.high_watermark.0)?;
    checkpoint_require(terms.remote_peer != state.local_peer)?;
    checkpoint_require(terms.capabilities.0 & !CHECKPOINT_CAPABILITY_MASK == 0)?;

    let rotation = match &invitation.kind {
        InvitationKind::Pairing => {
            checkpoint_require(state.active.is_none())?;
            checkpoint_require(terms.local_leaf_pin == state.local_leaf_pin)?;
            false
        }
        InvitationKind::Rotation => {
            let active = match &state.active {
                Some(active) => active,
                None => return Err(checkpoint_error()),
            };
            checkpoint_require(terms.remote_peer == active.remote_peer)?;
            true
        }
    };

    let mut transcript_digest = None;
    if let Some(transcript) = &invitation.transcript {
        let expected_claims = terms.transcript_claims(state.local_peer);
        checkpoint_require(checkpoint_claims_equal(
            &transcript.claims,
            &expected_claims,
        ))?;
        let computed_digest = expected_claims.digest();
        checkpoint_require(transcript.supplied_digest == computed_digest)?;
        transcript_digest = Some(computed_digest);
    }

    if let Some(local_owner) = &invitation.local_owner {
        let digest = match transcript_digest {
            Some(digest) => digest,
            None => return Err(checkpoint_error()),
        };
        checkpoint_require(local_owner.invitation_id == *key)?;
        checkpoint_require(local_owner.transcript_digest == digest)?;
        checkpoint_require(local_owner.capabilities.0 == terms.capabilities.0)?;
    }

    if let Some(remote_approval) = &invitation.remote_approval {
        checkpoint_require(invitation.local_owner.is_some())?;
        let digest = match transcript_digest {
            Some(digest) => digest,
            None => return Err(checkpoint_error()),
        };
        checkpoint_require(remote_approval.invitation_id == *key)?;
        checkpoint_require(remote_approval.transcript_digest == digest)?;
        checkpoint_require(remote_approval.capabilities.0 == terms.capabilities.0)?;
    }

    if let Some(continuity) = &invitation.continuity {
        checkpoint_require(rotation)?;
        let active = match &state.active {
            Some(active) => active,
            None => return Err(checkpoint_error()),
        };
        let digest = match transcript_digest {
            Some(digest) => digest,
            None => return Err(checkpoint_error()),
        };
        let expected_claims = ContinuityClaims {
            old_generation: active.generation,
            new_generation: terms.generation,
            local_peer: state.local_peer,
            remote_peer: active.remote_peer,
            old_local_leaf_pin: active.local_leaf_pin,
            new_local_leaf_pin: terms.local_leaf_pin,
            old_remote_leaf_pin: active.remote_leaf_pin,
            new_remote_leaf_pin: terms.remote_leaf_pin,
            target: terms.target,
            transcript_digest: digest,
        };
        checkpoint_require(checkpoint_continuity_equal(
            &continuity.claims,
            &expected_claims,
        ))?;
    }

    Ok(())
}

fn checkpoint_validate_state(state: &PairingContract, expected_local: PeerId) -> Result<(), Error> {
    checkpoint_require(state.local_peer == expected_local)?;
    checkpoint_require(state.invitations.len() <= CHECKPOINT_MAX_PENDING)?;
    checkpoint_require(state.replay_nonces.len() <= CHECKPOINT_MAX_NONCES)?;
    checkpoint_require(state.rate_count <= CHECKPOINT_MAX_PENDING as u8)?;

    match state.rate_window_start {
        Some(start) => checkpoint_require(start.0 <= state.last_now.0)?,
        None => checkpoint_require(state.rate_count == 0)?,
    }

    checkpoint_require(!(state.operation.is_some() && state.recovery.is_some()))?;

    if let Some(active) = &state.active {
        checkpoint_require(state.active_ticket.is_some())?;
        checkpoint_require(state.operation.is_none())?;
        checkpoint_require(state.recovery.is_none())?;
        checkpoint_validate_authority(active, state)?;
        checkpoint_require(active.generation == state.high_watermark)?;
        checkpoint_require(active.local_leaf_pin == state.local_leaf_pin)?;
        if let Some(ticket) = state.active_ticket {
            checkpoint_validate_ticket(ticket, state.next_ticket)?;
        }
    } else {
        checkpoint_require(state.active_ticket.is_none())?;
    }

    if let Some(operation) = &state.operation {
        match operation {
            DurableOperation::Install(operation) => {
                checkpoint_validate_install(operation, state, false)?;
            }
            DurableOperation::Revoke(operation) => {
                checkpoint_validate_revoke(operation, state)?;
            }
        }
    }

    if let Some(recovery) = &state.recovery {
        match recovery {
            RecoveryState::Install(operation) => {
                checkpoint_validate_install(operation, state, true)?;
            }
            RecoveryState::Revoke(operation) => {
                checkpoint_validate_revoke(operation, state)?;
            }
        }
    }

    let mut invitation_nonces = BTreeSet::new();
    for (key, invitation) in &state.invitations {
        checkpoint_validate_invitation(key, invitation, state, &mut invitation_nonces)?;
    }

    Ok(())
}

struct CheckpointEncoder {
    bytes: Vec<u8>,
}

impl CheckpointEncoder {
    fn new() -> Self {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(CHECKPOINT_MAGIC);
        Self { bytes }
    }

    fn byte(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn boolean(&mut self, value: bool) {
        self.byte(if value { 1 } else { 0 });
    }

    fn word(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn array(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    fn capabilities(&mut self, value: CapabilitySet) {
        self.byte(value.0);
    }

    fn authority(&mut self, value: &AuthorityRecord) {
        self.word(value.generation.0);
        self.array(&value.local_peer.0);
        self.array(&value.remote_peer.0);
        self.array(&value.local_leaf_pin.0);
        self.array(&value.remote_leaf_pin.0);
        self.array(&value.target.0);
        self.capabilities(value.capabilities);
        self.array(&value.transcript_digest.0);
    }

    fn transcript_claims(&mut self, value: &TranscriptClaims) {
        self.array(&value.local_peer.0);
        self.array(&value.remote_peer.0);
        self.array(&value.local_leaf_pin.0);
        self.array(&value.remote_leaf_pin.0);
        self.array(&value.target.0);
        self.word(value.generation.0);
        self.array(&value.nonce.0);
        self.word(value.expires_at.0);
        self.capabilities(value.capabilities);
        self.array(&value.clock_epoch.0);
    }

    fn transcript(&mut self, value: &AdapterVerifiedTranscript) {
        self.transcript_claims(&value.claims);
        self.array(&value.supplied_digest.0);
    }

    fn terms(&mut self, value: &InvitationTerms) {
        self.array(&value.nonce.0);
        self.array(&value.local_leaf_pin.0);
        self.array(&value.remote_peer.0);
        self.array(&value.remote_leaf_pin.0);
        self.array(&value.target.0);
        self.word(value.generation.0);
        self.capabilities(value.capabilities);
        self.word(value.expires_at.0);
        self.array(&value.clock_epoch.0);
    }

    fn continuity_claims(&mut self, value: &ContinuityClaims) {
        self.word(value.old_generation.0);
        self.word(value.new_generation.0);
        self.array(&value.local_peer.0);
        self.array(&value.remote_peer.0);
        self.array(&value.old_local_leaf_pin.0);
        self.array(&value.new_local_leaf_pin.0);
        self.array(&value.old_remote_leaf_pin.0);
        self.array(&value.new_remote_leaf_pin.0);
        self.array(&value.target.0);
        self.array(&value.transcript_digest.0);
    }

    fn continuity(&mut self, value: &AdapterVerifiedContinuity) {
        self.continuity_claims(&value.claims);
        self.array(&value.opaque_proof_digest);
    }

    fn invitation(&mut self, value: &Invitation) {
        self.byte(match &value.kind {
            InvitationKind::Pairing => 0,
            InvitationKind::Rotation => 1,
        });
        self.terms(&value.terms);

        match &value.transcript {
            Some(transcript) => {
                self.boolean(true);
                self.transcript(transcript);
            }
            None => self.boolean(false),
        }

        match &value.local_owner {
            Some(approval) => {
                self.boolean(true);
                self.array(&approval.invitation_id.0);
                self.array(&approval.transcript_digest.0);
                self.capabilities(approval.capabilities);
            }
            None => self.boolean(false),
        }

        match &value.remote_approval {
            Some(approval) => {
                self.boolean(true);
                self.array(&approval.invitation_id.0);
                self.array(&approval.transcript_digest.0);
                self.capabilities(approval.capabilities);
            }
            None => self.boolean(false),
        }

        match &value.continuity {
            Some(continuity) => {
                self.boolean(true);
                self.continuity(continuity);
            }
            None => self.boolean(false),
        }
    }

    fn install(&mut self, value: &InstallOperation) {
        self.word(value.ticket.0);
        self.byte(match &value.kind {
            InstallKind::Pairing => 0,
            InstallKind::Rotation => 1,
        });
        self.authority(&value.expected);
        match &value.previous {
            Some(previous) => {
                self.boolean(true);
                self.authority(previous);
            }
            None => self.boolean(false),
        }
        match &value.continuity {
            Some(continuity) => {
                self.boolean(true);
                self.continuity(continuity);
            }
            None => self.boolean(false),
        }
        self.boolean(value.local_applied);
        self.boolean(value.remote_applied);
    }

    fn revoke(&mut self, value: &RevokeOperation) {
        self.word(value.ticket.0);
        self.authority(&value.record);
    }

    fn durable_operation(&mut self, value: &DurableOperation) {
        match value {
            DurableOperation::Install(operation) => {
                self.byte(0);
                self.install(operation);
            }
            DurableOperation::Revoke(operation) => {
                self.byte(1);
                self.revoke(operation);
            }
        }
    }

    fn recovery(&mut self, value: &RecoveryState) {
        match value {
            RecoveryState::Install(operation) => {
                self.byte(0);
                self.install(operation);
            }
            RecoveryState::Revoke(operation) => {
                self.byte(1);
                self.revoke(operation);
            }
        }
    }
}

struct CheckpointDecoder<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> CheckpointDecoder<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.position)
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = match self.position.checked_add(count) {
            Some(end) => end,
            None => return Err(checkpoint_error()),
        };
        if end > self.bytes.len() {
            return Err(checkpoint_error());
        }
        let result = &self.bytes[self.position..end];
        self.position = end;
        Ok(result)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn boolean(&mut self) -> Result<bool, Error> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(checkpoint_error()),
        }
    }

    fn word(&mut self) -> Result<u64, Error> {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(self.take(8)?);
        Ok(u64::from_be_bytes(bytes))
    }

    fn array(&mut self) -> Result<[u8; 32], Error> {
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(self.take(32)?);
        Ok(bytes)
    }

    fn capabilities(&mut self) -> Result<CapabilitySet, Error> {
        let bits = self.byte()?;
        if bits & !CHECKPOINT_CAPABILITY_MASK != 0 {
            return Err(checkpoint_error());
        }
        Ok(CapabilitySet(bits))
    }

    fn authority(&mut self) -> Result<AuthorityRecord, Error> {
        Ok(AuthorityRecord {
            generation: Generation(self.word()?),
            local_peer: PeerId(self.array()?),
            remote_peer: PeerId(self.array()?),
            local_leaf_pin: LeafPin(self.array()?),
            remote_leaf_pin: LeafPin(self.array()?),
            target: TargetId(self.array()?),
            capabilities: self.capabilities()?,
            transcript_digest: TranscriptDigest(self.array()?),
        })
    }

    fn transcript_claims(&mut self) -> Result<TranscriptClaims, Error> {
        Ok(TranscriptClaims {
            local_peer: PeerId(self.array()?),
            remote_peer: PeerId(self.array()?),
            local_leaf_pin: LeafPin(self.array()?),
            remote_leaf_pin: LeafPin(self.array()?),
            target: TargetId(self.array()?),
            generation: Generation(self.word()?),
            nonce: Nonce(self.array()?),
            expires_at: MonotonicTime(self.word()?),
            capabilities: self.capabilities()?,
            clock_epoch: ClockEpoch(self.array()?),
        })
    }

    fn transcript(&mut self) -> Result<AdapterVerifiedTranscript, Error> {
        let claims = self.transcript_claims()?;
        let supplied_digest = TranscriptDigest(self.array()?);
        Ok(AdapterVerifiedTranscript::from_trusted_adapter(
            claims,
            supplied_digest,
        ))
    }

    fn terms(&mut self) -> Result<InvitationTerms, Error> {
        Ok(InvitationTerms {
            nonce: Nonce(self.array()?),
            local_leaf_pin: LeafPin(self.array()?),
            remote_peer: PeerId(self.array()?),
            remote_leaf_pin: LeafPin(self.array()?),
            target: TargetId(self.array()?),
            generation: Generation(self.word()?),
            capabilities: self.capabilities()?,
            expires_at: MonotonicTime(self.word()?),
            clock_epoch: ClockEpoch(self.array()?),
        })
    }

    fn continuity_claims(&mut self) -> Result<ContinuityClaims, Error> {
        Ok(ContinuityClaims {
            old_generation: Generation(self.word()?),
            new_generation: Generation(self.word()?),
            local_peer: PeerId(self.array()?),
            remote_peer: PeerId(self.array()?),
            old_local_leaf_pin: LeafPin(self.array()?),
            new_local_leaf_pin: LeafPin(self.array()?),
            old_remote_leaf_pin: LeafPin(self.array()?),
            new_remote_leaf_pin: LeafPin(self.array()?),
            target: TargetId(self.array()?),
            transcript_digest: TranscriptDigest(self.array()?),
        })
    }

    fn continuity(&mut self) -> Result<AdapterVerifiedContinuity, Error> {
        let claims = self.continuity_claims()?;
        let opaque_proof_digest = self.array()?;
        Ok(AdapterVerifiedContinuity::from_trusted_adapter(
            claims,
            opaque_proof_digest,
        ))
    }

    fn invitation(&mut self) -> Result<Invitation, Error> {
        let kind = match self.byte()? {
            0 => InvitationKind::Pairing,
            1 => InvitationKind::Rotation,
            _ => return Err(checkpoint_error()),
        };
        let terms = self.terms()?;

        let transcript = if self.boolean()? {
            Some(self.transcript()?)
        } else {
            None
        };

        let local_owner = if self.boolean()? {
            Some(LocalOwnerApproval::from_trusted_adapter(
                InvitationId(self.array()?),
                TranscriptDigest(self.array()?),
                self.capabilities()?,
            ))
        } else {
            None
        };

        let remote_approval = if self.boolean()? {
            Some(AdapterVerifiedRemoteApproval::from_trusted_adapter(
                InvitationId(self.array()?),
                TranscriptDigest(self.array()?),
                self.capabilities()?,
            ))
        } else {
            None
        };

        let continuity = if self.boolean()? {
            Some(self.continuity()?)
        } else {
            None
        };

        Ok(Invitation {
            kind,
            terms,
            transcript,
            local_owner,
            remote_approval,
            continuity,
        })
    }

    fn install(&mut self) -> Result<InstallOperation, Error> {
        let ticket = OperationTicket(self.word()?);
        let kind = match self.byte()? {
            0 => InstallKind::Pairing,
            1 => InstallKind::Rotation,
            _ => return Err(checkpoint_error()),
        };
        let expected = self.authority()?;
        let previous = if self.boolean()? {
            Some(self.authority()?)
        } else {
            None
        };
        let continuity = if self.boolean()? {
            Some(self.continuity()?)
        } else {
            None
        };
        let local_applied = self.boolean()?;
        let remote_applied = self.boolean()?;

        Ok(InstallOperation {
            ticket,
            kind,
            expected,
            previous,
            continuity,
            local_applied,
            remote_applied,
        })
    }

    fn revoke(&mut self) -> Result<RevokeOperation, Error> {
        Ok(RevokeOperation {
            ticket: OperationTicket(self.word()?),
            record: self.authority()?,
        })
    }

    fn durable_operation(&mut self) -> Result<DurableOperation, Error> {
        match self.byte()? {
            0 => Ok(DurableOperation::Install(Box::new(self.install()?))),
            1 => Ok(DurableOperation::Revoke(Box::new(self.revoke()?))),
            _ => Err(checkpoint_error()),
        }
    }

    fn recovery(&mut self) -> Result<RecoveryState, Error> {
        match self.byte()? {
            0 => Ok(RecoveryState::Install(Box::new(self.install()?))),
            1 => Ok(RecoveryState::Revoke(Box::new(self.revoke()?))),
            _ => Err(checkpoint_error()),
        }
    }

    fn finish(&self) -> Result<(), Error> {
        checkpoint_require(self.position == self.bytes.len())
    }
}

impl PairingContract {
    /// Encodes the complete authoritative pairing state into the existing
    /// durable-snapshot payload. The caller remains responsible for atomic
    /// storage and for any external authenticity/rollback protection.
    pub fn checkpoint(&self) -> Result<Vec<u8>, Error> {
        checkpoint_validate_state(self, self.local_peer)?;

        let mut encoder = CheckpointEncoder::new();
        encoder.array(&self.local_peer.0);
        encoder.array(&self.local_leaf_pin.0);
        encoder.array(&self.clock_epoch.0);
        encoder.word(self.last_now.0);

        match self.rate_window_start {
            Some(start) => {
                encoder.boolean(true);
                encoder.word(start.0);
            }
            None => encoder.boolean(false),
        }
        encoder.byte(self.rate_count);
        encoder.word(self.high_watermark.0);
        encoder.word(self.next_ticket);

        match self.active_ticket {
            Some(ticket) => {
                encoder.boolean(true);
                encoder.word(ticket.0);
            }
            None => encoder.boolean(false),
        }

        match &self.active {
            Some(active) => {
                encoder.boolean(true);
                encoder.authority(active);
            }
            None => encoder.boolean(false),
        }

        encoder.byte(self.invitations.len() as u8);
        for (key, invitation) in &self.invitations {
            encoder.array(&key.0);
            encoder.invitation(invitation);
        }

        encoder.byte(self.replay_nonces.len() as u8);
        for (nonce, expiry) in &self.replay_nonces {
            encoder.array(&nonce.0);
            encoder.word(expiry.0);
        }

        match &self.operation {
            Some(operation) => {
                encoder.boolean(true);
                encoder.durable_operation(operation);
            }
            None => encoder.boolean(false),
        }

        match &self.recovery {
            Some(recovery) => {
                encoder.boolean(true);
                encoder.recovery(recovery);
            }
            None => encoder.boolean(false),
        }

        if encoder
            .bytes
            .len()
            .checked_add(CHECKPOINT_DIGEST_BYTES)
            .is_none_or(|length| length > CHECKPOINT_MAX_BYTES)
        {
            return Err(checkpoint_error());
        }

        let digest = Sha256::digest(&encoder.bytes);
        encoder.bytes.extend_from_slice(&digest);
        Ok(encoder.bytes)
    }

    /// Restores validated metadata from the trusted durable store.
    ///
    /// `minimum_generation` is an externally trusted rollback floor. The
    /// checksum alone cannot establish authenticity or freshness.
    pub fn restore(
        bytes: &[u8],
        expected_local: PeerId,
        clock_epoch: ClockEpoch,
        minimum_generation: Generation,
    ) -> Result<Self, Error> {
        if bytes.len() > CHECKPOINT_MAX_BYTES
            || bytes.len() < CHECKPOINT_MAGIC.len() + CHECKPOINT_DIGEST_BYTES
        {
            return Err(checkpoint_error());
        }
        if &bytes[..CHECKPOINT_MAGIC.len()] != CHECKPOINT_MAGIC {
            return Err(checkpoint_error());
        }

        let checksum_start = bytes.len() - CHECKPOINT_DIGEST_BYTES;
        let payload = &bytes[..checksum_start];
        let checksum = &bytes[checksum_start..];
        let actual_checksum = Sha256::digest(payload);
        if &actual_checksum[..] != checksum {
            return Err(checkpoint_error());
        }

        let mut decoder = CheckpointDecoder::new(payload);
        decoder.take(CHECKPOINT_MAGIC.len())?;

        let local_peer = PeerId(decoder.array()?);
        let local_leaf_pin = LeafPin(decoder.array()?);
        let stored_clock_epoch = ClockEpoch(decoder.array()?);
        let last_now = MonotonicTime(decoder.word()?);

        let rate_window_start = if decoder.boolean()? {
            Some(MonotonicTime(decoder.word()?))
        } else {
            None
        };
        let rate_count = decoder.byte()?;
        let high_watermark = Generation(decoder.word()?);
        let next_ticket = decoder.word()?;

        let active_ticket = if decoder.boolean()? {
            Some(OperationTicket(decoder.word()?))
        } else {
            None
        };
        let active = if decoder.boolean()? {
            Some(decoder.authority()?)
        } else {
            None
        };

        let invitation_count = decoder.byte()? as usize;
        checkpoint_require(invitation_count <= CHECKPOINT_MAX_PENDING)?;
        checkpoint_require(invitation_count <= decoder.remaining())?;
        let mut invitations = BTreeMap::new();
        let mut previous_invitation = None;
        for _ in 0..invitation_count {
            let key = InvitationId(decoder.array()?);
            if let Some(previous) = previous_invitation {
                // Canonical order also rejects duplicate keys.
                checkpoint_require(key > previous)?;
            }
            previous_invitation = Some(key);
            let invitation = decoder.invitation()?;
            invitations.insert(key, invitation);
        }

        let nonce_count = decoder.byte()? as usize;
        checkpoint_require(nonce_count <= CHECKPOINT_MAX_NONCES)?;
        checkpoint_require(nonce_count <= decoder.remaining())?;
        let mut replay_nonces = BTreeMap::new();
        let mut previous_nonce = None;
        for _ in 0..nonce_count {
            let nonce = Nonce(decoder.array()?);
            if let Some(previous) = previous_nonce {
                checkpoint_require(nonce > previous)?;
            }
            previous_nonce = Some(nonce);
            let expiry = MonotonicTime(decoder.word()?);
            replay_nonces.insert(nonce, expiry);
        }

        let operation = if decoder.boolean()? {
            Some(decoder.durable_operation()?)
        } else {
            None
        };
        let recovery = if decoder.boolean()? {
            Some(decoder.recovery()?)
        } else {
            None
        };

        decoder.finish()?;

        let mut state = PairingContract {
            local_peer,
            local_leaf_pin,
            clock_epoch: stored_clock_epoch,
            last_now,
            rate_window_start,
            rate_count,
            high_watermark,
            active_ticket,
            active,
            invitations,
            replay_nonces,
            operation,
            recovery,
            next_ticket,
        };

        checkpoint_require(state.high_watermark.0 >= minimum_generation.0)?;
        checkpoint_validate_state(&state, expected_local)?;

        if state.clock_epoch != clock_epoch {
            state.clock_epoch = clock_epoch;
            state.last_now = MonotonicTime(0);
            state.rate_window_start = None;
            state.rate_count = 0;
            state.invitations.clear();
            state.replay_nonces.clear();
            // Preserve active authority, pins, generation, tickets,
            // next_ticket, operation/recovery, and applied flags exactly.
        }

        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    fn peer(byte: u8) -> PeerId {
        PeerId([byte; 32])
    }

    fn pin(byte: u8) -> LeafPin {
        LeafPin([byte; 32])
    }

    fn target(byte: u8) -> TargetId {
        TargetId([byte; 32])
    }

    fn epoch(byte: u8) -> ClockEpoch {
        ClockEpoch([byte; 32])
    }

    fn nonce(byte: u8) -> Nonce {
        Nonce([byte; 32])
    }

    fn empty_state() -> PairingContract {
        PairingContract {
            local_peer: peer(1),
            local_leaf_pin: pin(2),
            clock_epoch: epoch(3),
            last_now: MonotonicTime(10),
            rate_window_start: None,
            rate_count: 0,
            high_watermark: Generation(0),
            active_ticket: None,
            active: None,
            invitations: BTreeMap::new(),
            replay_nonces: BTreeMap::new(),
            operation: None,
            recovery: None,
            next_ticket: 1,
        }
    }

    fn authority(
        (local_peer, local_leaf_pin): (PeerId, LeafPin),
        (remote_peer, remote_leaf_pin): (PeerId, LeafPin),
        target: TargetId,
        generation: u64,
        capabilities: u8,
        transcript_byte: u8,
    ) -> AuthorityRecord {
        AuthorityRecord {
            generation: Generation(generation),
            local_peer,
            remote_peer,
            local_leaf_pin,
            remote_leaf_pin,
            target,
            capabilities: CapabilitySet(capabilities),
            transcript_digest: TranscriptDigest([transcript_byte; 32]),
        }
    }

    fn active_state() -> PairingContract {
        let mut state = empty_state();
        state.high_watermark = Generation(7);
        state.next_ticket = 5;
        state.active_ticket = Some(OperationTicket(4));
        state.active = Some(authority(
            (state.local_peer, state.local_leaf_pin),
            (peer(9), pin(10)),
            target(11),
            7,
            0x05,
            12,
        ));
        state
    }

    fn pairing_invitation(state: &PairingContract, nonce_byte: u8) -> (InvitationId, Invitation) {
        let terms = InvitationTerms {
            nonce: nonce(nonce_byte),
            local_leaf_pin: state.local_leaf_pin,
            remote_peer: peer(9),
            remote_leaf_pin: pin(10),
            target: target(11),
            generation: Generation(state.high_watermark.0 + 1),
            capabilities: CapabilitySet(0x03),
            expires_at: MonotonicTime(50),
            clock_epoch: state.clock_epoch,
        };
        let id = terms.invitation_id(state.local_peer);
        let invitation = Invitation {
            kind: InvitationKind::Pairing,
            terms,
            transcript: None,
            local_owner: None,
            remote_approval: None,
            continuity: None,
        };
        (id, invitation)
    }

    fn add_verified_rotation_invitation(state: &mut PairingContract) {
        let active = state.active.as_ref().unwrap();
        let old_local_pin = active.local_leaf_pin;
        let old_remote_pin = active.remote_leaf_pin;
        let remote_peer = active.remote_peer;

        let terms = InvitationTerms {
            nonce: nonce(24),
            local_leaf_pin: pin(21),
            remote_peer,
            remote_leaf_pin: pin(22),
            target: target(23),
            generation: Generation(state.high_watermark.0 + 1),
            capabilities: CapabilitySet(0x03),
            expires_at: MonotonicTime(100),
            clock_epoch: state.clock_epoch,
        };
        let invitation_id = terms.invitation_id(state.local_peer);
        let claims = terms.transcript_claims(state.local_peer);
        let transcript_digest = claims.digest();
        let transcript = AdapterVerifiedTranscript::from_trusted_adapter(claims, transcript_digest);
        let local_owner = LocalOwnerApproval::from_trusted_adapter(
            invitation_id,
            transcript_digest,
            terms.capabilities,
        );
        let remote_approval = AdapterVerifiedRemoteApproval::from_trusted_adapter(
            invitation_id,
            transcript_digest,
            terms.capabilities,
        );
        let continuity = AdapterVerifiedContinuity::from_trusted_adapter(
            ContinuityClaims {
                old_generation: active.generation,
                new_generation: terms.generation,
                local_peer: state.local_peer,
                remote_peer,
                old_local_leaf_pin: old_local_pin,
                new_local_leaf_pin: terms.local_leaf_pin,
                old_remote_leaf_pin: old_remote_pin,
                new_remote_leaf_pin: terms.remote_leaf_pin,
                target: terms.target,
                transcript_digest,
            },
            [25; 32],
        );

        state.replay_nonces.insert(terms.nonce, terms.expires_at);
        state.invitations.insert(
            invitation_id,
            Invitation {
                kind: InvitationKind::Rotation,
                terms,
                transcript: Some(transcript),
                local_owner: Some(local_owner),
                remote_approval: Some(remote_approval),
                continuity: Some(continuity),
            },
        );
    }

    fn install_continuity(
        local_peer: PeerId,
        previous: &AuthorityRecord,
        expected: &AuthorityRecord,
    ) -> AdapterVerifiedContinuity {
        AdapterVerifiedContinuity::from_trusted_adapter(
            ContinuityClaims {
                old_generation: previous.generation,
                new_generation: expected.generation,
                local_peer,
                remote_peer: expected.remote_peer,
                old_local_leaf_pin: previous.local_leaf_pin,
                new_local_leaf_pin: expected.local_leaf_pin,
                old_remote_leaf_pin: previous.remote_leaf_pin,
                new_remote_leaf_pin: expected.remote_leaf_pin,
                target: expected.target,
                transcript_digest: expected.transcript_digest,
            },
            [66; 32],
        )
    }

    fn resign(bytes: &mut [u8]) {
        let split = bytes.len() - CHECKPOINT_DIGEST_BYTES;
        let digest = Sha256::digest(&bytes[..split]);
        bytes[split..].copy_from_slice(&digest);
    }

    #[test]
    fn empty_and_active_roundtrips_are_canonical() {
        let empty = empty_state();
        let empty_bytes = empty.checkpoint().unwrap();
        let restored = PairingContract::restore(
            &empty_bytes,
            empty.local_peer,
            empty.clock_epoch,
            Generation(0),
        )
        .unwrap();
        assert_eq!(restored.checkpoint().unwrap(), empty_bytes);
        assert!(restored.active.is_none());

        let active = active_state();
        let active_bytes = active.checkpoint().unwrap();
        let restored = PairingContract::restore(
            &active_bytes,
            active.local_peer,
            active.clock_epoch,
            Generation(7),
        )
        .unwrap();
        assert_eq!(restored.active_ticket, Some(OperationTicket(4)));
        assert_eq!(restored.active.as_ref().unwrap().generation, Generation(7));
        assert_eq!(restored.checkpoint().unwrap(), active_bytes);
    }

    #[test]
    fn pending_install_and_recovery_preserve_flags_and_tickets() {
        let mut pending = empty_state();
        pending.high_watermark = Generation(5);
        pending.next_ticket = 5;
        let expected = authority(
            (pending.local_peer, pending.local_leaf_pin),
            (peer(9), pin(10)),
            target(11),
            5,
            0x05,
            12,
        );
        pending.operation = Some(DurableOperation::Install(Box::new(InstallOperation {
            ticket: OperationTicket(4),
            kind: InstallKind::Pairing,
            expected,
            previous: None,
            continuity: None,
            local_applied: false,
            remote_applied: true,
        })));

        let pending_bytes = pending.checkpoint().unwrap();
        let restored = PairingContract::restore(
            &pending_bytes,
            pending.local_peer,
            pending.clock_epoch,
            Generation(5),
        )
        .unwrap();
        match &restored.operation {
            Some(DurableOperation::Install(operation)) => {
                assert_eq!(operation.ticket, OperationTicket(4));
                assert!(matches!(&operation.kind, InstallKind::Pairing));
                assert!(!operation.local_applied);
                assert!(operation.remote_applied);
                assert!(operation.previous.is_none());
                assert!(operation.continuity.is_none());
            }
            _ => panic!("pending install was not preserved"),
        }
        assert_eq!(restored.checkpoint().unwrap(), pending_bytes);

        let mut recovery = empty_state();
        recovery.high_watermark = Generation(9);
        recovery.next_ticket = 10;
        let previous = authority(
            (recovery.local_peer, recovery.local_leaf_pin),
            (peer(9), pin(10)),
            target(30),
            8,
            0x01,
            31,
        );
        let expected = authority(
            (recovery.local_peer, pin(21)),
            (peer(9), pin(22)),
            target(32),
            9,
            0x03,
            33,
        );
        let continuity = install_continuity(recovery.local_peer, &previous, &expected);
        recovery.recovery = Some(RecoveryState::Install(Box::new(InstallOperation {
            ticket: OperationTicket(9),
            kind: InstallKind::Rotation,
            expected,
            previous: Some(previous),
            continuity: Some(continuity),
            local_applied: true,
            remote_applied: true,
        })));

        let recovery_bytes = recovery.checkpoint().unwrap();
        let restored = PairingContract::restore(
            &recovery_bytes,
            recovery.local_peer,
            recovery.clock_epoch,
            Generation(9),
        )
        .unwrap();
        match &restored.recovery {
            Some(RecoveryState::Install(operation)) => {
                assert_eq!(operation.ticket, OperationTicket(9));
                assert!(operation.local_applied);
                assert!(operation.remote_applied);
                assert_eq!(operation.expected.local_leaf_pin, pin(21));
                assert_eq!(
                    operation.previous.as_ref().unwrap().generation,
                    Generation(8)
                );
                assert_eq!(operation.previous.as_ref().unwrap().target, target(30));
                assert_eq!(operation.expected.target, target(32));
                assert!(operation.continuity.is_some());
            }
            _ => panic!("recovery install was not preserved"),
        }
        assert!(restored.active.is_none());
        assert!(restored.active_ticket.is_none());
        assert!(restored.operation.is_none());
        assert_eq!(restored.checkpoint().unwrap(), recovery_bytes);
    }

    #[test]
    fn same_and_changed_clock_epochs_follow_different_paths() {
        let mut state = active_state();
        state.last_now = MonotonicTime(100);
        state.rate_window_start = Some(MonotonicTime(90));
        state.rate_count = 3;
        add_verified_rotation_invitation(&mut state);

        let bytes = state.checkpoint().unwrap();
        let same =
            PairingContract::restore(&bytes, state.local_peer, state.clock_epoch, Generation(7))
                .unwrap();
        assert_eq!(same.clock_epoch, state.clock_epoch);
        assert_eq!(same.last_now, MonotonicTime(100));
        assert_eq!(same.rate_window_start, Some(MonotonicTime(90)));
        assert_eq!(same.rate_count, 3);
        assert_eq!(same.invitations.len(), 1);
        assert_eq!(same.replay_nonces.len(), 1);
        assert_eq!(same.checkpoint().unwrap(), bytes);

        let new_epoch = epoch(77);
        let changed =
            PairingContract::restore(&bytes, state.local_peer, new_epoch, Generation(7)).unwrap();
        assert_eq!(changed.clock_epoch, new_epoch);
        assert_eq!(changed.last_now, MonotonicTime(0));
        assert!(changed.rate_window_start.is_none());
        assert_eq!(changed.rate_count, 0);
        assert!(changed.invitations.is_empty());
        assert!(changed.replay_nonces.is_empty());

        assert_eq!(changed.local_peer, state.local_peer);
        assert_eq!(changed.local_leaf_pin, state.local_leaf_pin);
        assert_eq!(changed.high_watermark, Generation(7));
        assert_eq!(changed.next_ticket, 5);
        assert_eq!(changed.active_ticket, Some(OperationTicket(4)));
        assert_eq!(changed.active.as_ref().unwrap().generation, Generation(7));
        assert_eq!(
            changed.active.as_ref().unwrap().transcript_digest,
            state.active.as_ref().unwrap().transcript_digest
        );
        assert!(changed.operation.is_none());
        assert!(changed.recovery.is_none());
    }

    #[test]
    fn rejects_floor_identity_corruption_truncation_and_trailing_data() {
        let state = active_state();
        let bytes = state.checkpoint().unwrap();

        assert!(PairingContract::restore(
            &bytes,
            state.local_peer,
            state.clock_epoch,
            Generation(8)
        )
        .is_err());
        assert!(
            PairingContract::restore(&bytes, peer(99), state.clock_epoch, Generation(7)).is_err()
        );

        let mut corrupted = bytes.clone();
        corrupted[20] ^= 1;
        assert!(PairingContract::restore(
            &corrupted,
            state.local_peer,
            state.clock_epoch,
            Generation(7)
        )
        .is_err());

        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(PairingContract::restore(
            &truncated,
            state.local_peer,
            state.clock_epoch,
            Generation(7)
        )
        .is_err());

        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(PairingContract::restore(
            &trailing,
            state.local_peer,
            state.clock_epoch,
            Generation(7)
        )
        .is_err());

        let oversized = vec![0u8; CHECKPOINT_MAX_BYTES + 1];
        assert!(PairingContract::restore(
            &oversized,
            state.local_peer,
            state.clock_epoch,
            Generation(0)
        )
        .is_err());
    }

    #[test]
    fn rejects_valid_checksums_with_unknown_tags_masks_and_bad_active_state() {
        let empty = empty_state();
        let empty_bytes = empty.checkpoint().unwrap();

        // rate_window_start option tag for this canonical empty state.
        let mut unknown_bool = empty_bytes.clone();
        unknown_bool[112] = 2;
        resign(&mut unknown_bool);
        assert!(PairingContract::restore(
            &unknown_bool,
            empty.local_peer,
            empty.clock_epoch,
            Generation(0)
        )
        .is_err());

        let active = active_state();
        let active_bytes = active.checkpoint().unwrap();

        // Active AuthorityRecord starts at 140; capabilities are at offset 308.
        let mut bad_capabilities = active_bytes.clone();
        bad_capabilities[308] = 0x40;
        resign(&mut bad_capabilities);
        assert!(PairingContract::restore(
            &bad_capabilities,
            active.local_peer,
            active.clock_epoch,
            Generation(7)
        )
        .is_err());

        // Active generation is the first u64 in the AuthorityRecord.
        let mut bad_generation = active_bytes;
        bad_generation[140..148].copy_from_slice(&8u64.to_be_bytes());
        resign(&mut bad_generation);
        assert!(PairingContract::restore(
            &bad_generation,
            active.local_peer,
            active.clock_epoch,
            Generation(7)
        )
        .is_err());

        let mut invalid_state = active_state();
        invalid_state.active_ticket = None;
        assert!(invalid_state.checkpoint().is_err());
    }

    #[test]
    fn rejects_duplicate_map_keys_even_with_a_valid_checksum() {
        let mut state = empty_state();
        let (id, invitation) = pairing_invitation(&state, 44);
        state
            .replay_nonces
            .insert(invitation.terms.nonce, invitation.terms.expires_at);
        state.invitations.insert(id, invitation);
        let bytes = state.checkpoint().unwrap();

        // Empty-state invitation data starts after the count at offset 132.
        // Preserve the valid one-entry nonce table and absent operation/recovery
        // so only the duplicate invitation key invalidates the forged snapshot.
        let nonce_table_start = bytes.len() - (1 + 32 + 8 + 1 + 1 + CHECKPOINT_DIGEST_BYTES);
        let invitation_data = bytes[133..nonce_table_start].to_vec();
        let mut forged = Vec::new();
        forged.extend_from_slice(&bytes[..133]);
        forged[132] = 2;
        forged.extend_from_slice(&invitation_data);
        forged.extend_from_slice(&invitation_data);
        forged.extend_from_slice(&bytes[nonce_table_start..bytes.len() - CHECKPOINT_DIGEST_BYTES]);
        forged.extend_from_slice(&[0u8; CHECKPOINT_DIGEST_BYTES]);
        resign(&mut forged);

        assert!(PairingContract::restore(
            &forged,
            state.local_peer,
            state.clock_epoch,
            Generation(0)
        )
        .is_err());
    }
}

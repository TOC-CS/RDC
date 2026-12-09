//! Synthetic durable wire dispatch; only a trusted authenticated transport may call open.
pub mod exchange;

use super::{DurableCore, StoreError};
use crate::wire::{decode, Decoded, WireError};
use crate::{Outcome, PeerId, Session, Start};

#[derive(Debug, Eq, PartialEq)]
pub enum DurableWireError {
    Wire(WireError),
    Store(StoreError),
}

pub struct DurableWireSession {
    session: Session,
    peer: PeerId,
    target: PeerId,
}

impl DurableWireSession {
    /// Pairing-aware admission. The trusted transport adapter must authenticate
    /// both the stable peer identity and the supplied current certificate pin.
    /// Neither discovery nor these typed arguments establish that proof.
    pub fn open_paired(
        store: &mut DurableCore,
        authenticated_peer: PeerId,
        local_target: PeerId,
        protocol: u16,
        generation: crate::pairing::Generation,
        authenticated_remote_pin: crate::pairing::LeafPin,
    ) -> Result<Result<Self, Outcome>, StoreError> {
        if local_target != store.core.id || authenticated_peer == local_target {
            return Ok(Err(Outcome::Denied));
        }
        Ok(store
            .open_paired(
                authenticated_peer,
                generation,
                authenticated_remote_pin,
                protocol,
            )?
            .map(|session| Self {
                session,
                peer: authenticated_peer,
                target: local_target,
            }))
    }

    pub fn open(
        store: &mut DurableCore,
        authenticated_peer: PeerId,
        local_target: PeerId,
        protocol: u16,
    ) -> Result<Result<Self, Outcome>, StoreError> {
        if local_target != store.core.id || authenticated_peer == local_target {
            return Ok(Err(Outcome::Denied));
        }
        Ok(store
            .open_authenticated(authenticated_peer, protocol)?
            .map(|session| Self {
                session,
                peer: authenticated_peer,
                target: local_target,
            }))
    }

    pub fn handle(
        &self,
        store: &mut DurableCore,
        frame: &[u8],
    ) -> Result<Outcome, DurableWireError> {
        self.handle_with_resource_intent(store, frame, None)
    }

    pub(crate) fn handle_with_resource_intent(
        &self,
        store: &mut DurableCore,
        frame: &[u8],
        intent: Option<crate::resource_intent::ResourceIntent>,
    ) -> Result<Outcome, DurableWireError> {
        let decoded = decode(frame, self.peer, self.target).map_err(DurableWireError::Wire)?;
        if store.core.id != self.target {
            return Err(DurableWireError::Wire(WireError::Closed));
        }
        // Every admitted request crosses DurableCore::begin and, if reserved,
        // DurableCore::complete. Never fall back to the in-memory Core.
        match decoded {
            Decoded::Recover(id) => {
                if intent.is_some() {
                    return Err(DurableWireError::Store(StoreError::Invalid));
                }
                store
                    .recover(self.session, id)
                    .map_err(DurableWireError::Store)
            }
            Decoded::Execute(request) => match match intent {
                Some(intent) => store.begin_with_resource_intent(self.session, request, intent),
                None => store.begin(self.session, request),
            }
            .map_err(DurableWireError::Store)?
            {
                Start::Dispatch(dispatch) => {
                    store.complete(dispatch).map_err(DurableWireError::Store)
                }
                Start::Known(outcome) => Ok(outcome),
            },
        }
    }

    pub fn close(self, store: &mut DurableCore) -> Result<bool, StoreError> {
        store.close(self.session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable::{Failpoint, FAILPOINT};
    use crate::wire::{encode, Kind};
    use crate::{Capability, PROTOCOL};
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    const A: PeerId = [11; 32];
    const B: PeerId = [12; 32];
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Temp(PathBuf, u64, u64);
    impl Temp {
        fn new() -> Self {
            let base = fs::canonicalize(std::env::temp_dir()).unwrap();
            for _ in 0..256 {
                let p = base.join(format!(
                    "rdc-wire-commit-{}-{}",
                    std::process::id(),
                    COUNTER.fetch_add(1, Ordering::Relaxed)
                ));
                match DirBuilder::new().mode(0o700).create(&p) {
                    Ok(()) => {
                        let m = fs::symlink_metadata(&p).unwrap();
                        return Self(p, m.dev(), m.ino());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("private fixture directory: {e}"),
                }
            }
            panic!("no unique fixture directory");
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            if let Ok(m) = fs::symlink_metadata(&self.0) {
                if m.is_dir() && m.dev() == self.1 && m.ino() == self.2 {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
        }
    }

    fn open(store: &mut DurableCore) -> DurableWireSession {
        DurableWireSession::open(store, A, B, PROTOCOL)
            .unwrap()
            .unwrap()
    }

    fn reservation_fault(point: Failpoint, error: StoreError, recovered: Outcome) {
        let d = Temp::new();
        let mut store = DurableCore::create(&d.0, B, 8).unwrap();
        assert!(store.enroll(A).unwrap());
        assert!(store.grant(A, Capability::WriteFixture).unwrap());
        let w = open(&mut store);
        let id = [1; 16];
        let frame = encode(A, B, id, Kind::Write(42));
        FAILPOINT.with(|slot| slot.set(Some(point)));
        assert_eq!(
            w.handle(&mut store, &frame),
            Err(DurableWireError::Store(error))
        );
        assert_eq!(store.value(), Err(StoreError::Poisoned));
        drop(store);
        let mut store = DurableCore::open(&d.0, B).unwrap();
        let w = open(&mut store);
        assert_eq!(
            w.handle(&mut store, &encode(A, B, id, Kind::Recover)),
            Ok(recovered)
        );
        assert_eq!(store.value().unwrap(), 0);
        if recovered == Outcome::Uncertain {
            assert_eq!(w.handle(&mut store, &frame), Ok(Outcome::Uncertain));
            assert_eq!(store.value().unwrap(), 0);
        }
    }

    #[test]
    fn wire_never_reports_success_when_reservation_publish_fails() {
        reservation_fault(Failpoint::BeforePublish, StoreError::Io, Outcome::Unknown);
    }
    #[test]
    fn wire_never_replays_an_uncertain_reservation_after_publish() {
        reservation_fault(
            Failpoint::AfterPublish,
            StoreError::Uncertain,
            Outcome::Uncertain,
        );
    }
}

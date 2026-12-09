use crate::NativeDnsSdProvider;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};

/// Hard upper bound on simultaneously admitted distinct scan keys.
const MAX_ACTIVE_SCANS: usize = 16;

// `new` accepts "_" + a 1..=15-byte label + "._tcp".
const MAX_SERVICE_TYPE_LEN: usize = 1 + 15 + 5;

/// Full-key comparison avoids hash-collision false exclusion.
///
/// `NativeDnsSdProvider::new` is the only constructor and stores the service
/// type ASCII-lowercased. Budget and cancellation state deliberately do not
/// participate in the key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ScanKey {
    service_type: [u8; MAX_SERVICE_TYPE_LEN],
    service_type_len: usize,
    interface: u32,
}

impl ScanKey {
    pub(crate) fn for_provider(provider: &NativeDnsSdProvider) -> Option<Self> {
        let bytes = provider.service_type.as_bytes();
        if bytes.len() > MAX_SERVICE_TYPE_LEN {
            return None;
        }

        let mut service_type = [0; MAX_SERVICE_TYPE_LEN];
        service_type[..bytes.len()].copy_from_slice(bytes);

        Some(Self {
            service_type,
            service_type_len: bytes.len(),
            interface: provider.interface,
        })
    }
}

struct State {
    // Keys are accessed only while holding `Exclusion::state`.
    keys: [Option<ScanKey>; MAX_ACTIVE_SCANS],
}

struct Exclusion {
    state: Mutex<State>,
    occupied: [AtomicBool; MAX_ACTIVE_SCANS],
}

impl Exclusion {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                keys: [None; MAX_ACTIVE_SCANS],
            }),
            occupied: [const { AtomicBool::new(false) }; MAX_ACTIVE_SCANS],
        }
    }

    fn try_acquire(&self, key: ScanKey) -> Option<ScanExclusion<'_>> {
        // Internal table contention also fails fast; there is no queue.
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => return None,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };

        let mut free_slot = None;

        // Continue scanning after finding a free slot: an existing identical
        // key must always win, otherwise it could be admitted twice.
        for (slot, occupied) in self.occupied.iter().enumerate() {
            if occupied.load(Ordering::Acquire) {
                if state.keys[slot] == Some(key) {
                    return None;
                }
            } else if free_slot.is_none() {
                free_slot = Some(slot);
            }
        }

        let slot = free_slot?;
        state.keys[slot] = Some(key);
        self.occupied[slot].store(true, Ordering::Release);

        Some(ScanExclusion {
            exclusion: self,
            slot,
        })
    }
}

pub(crate) struct ScanExclusion<'a> {
    exclusion: &'a Exclusion,
    slot: usize,
}

impl Drop for ScanExclusion<'_> {
    fn drop(&mut self) {
        // Release is nonblocking and cannot be poisoned. A released key is
        // inert and is overwritten before the slot can be reused.
        if let Some(occupied) = self.exclusion.occupied.get(self.slot) {
            occupied.store(false, Ordering::Release);
        }
    }
}

static PROCESS_EXCLUSION: Exclusion = Exclusion::new();

pub(crate) fn try_acquire(key: ScanKey) -> Option<ScanExclusion<'static>> {
    PROCESS_EXCLUSION.try_acquire(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NativeDnsSdProvider;
    use std::panic::AssertUnwindSafe;
    use std::time::Duration;

    fn provider(service_type: &str, interface: u32) -> NativeDnsSdProvider {
        NativeDnsSdProvider::new(service_type, interface, Duration::from_millis(250)).unwrap()
    }

    fn key(provider: &NativeDnsSdProvider) -> ScanKey {
        ScanKey::for_provider(provider).expect("provider was validated")
    }

    fn key_for(service_type: &str, interface: u32) -> ScanKey {
        key(&provider(service_type, interface))
    }

    #[test]
    fn process_exclusion_uses_normalized_type_and_interface_without_waiting() {
        let table = Exclusion::new();
        let upper = provider("_ERGO-EXCLUSION._tcp", 0x1234);

        // Different budget: budget is not part of exclusion identity.
        let same =
            NativeDnsSdProvider::new("_ergo-exclusion._tcp", 0x1234, Duration::from_millis(500))
                .unwrap();

        let other_interface = provider("_ergo-exclusion._tcp", 0x1235);
        let other_type = provider("_ergo-other._tcp", 0x1234);

        assert_eq!(key(&upper), key(&same));
        assert_ne!(key(&upper), key(&other_interface));
        assert_ne!(key(&upper), key(&other_type));

        let first = table
            .try_acquire(key(&upper))
            .expect("first scan should be admitted");

        // This call returns immediately. A waiting implementation would hang
        // here rather than produce a successful overlapping scan.
        assert!(table.try_acquire(key(&same)).is_none());

        let _other_interface_guard = table
            .try_acquire(key(&other_interface))
            .expect("different interface should be admitted");
        let _other_type_guard = table
            .try_acquire(key(&other_type))
            .expect("different type should be admitted");

        drop(first);

        let retry = table
            .try_acquire(key(&same))
            .expect("normal guard drop should release the key");
        drop(retry);
    }

    #[test]
    fn capacity_is_bounded_and_released_slots_are_reusable() {
        let exclusion = Exclusion::new();
        let mut guards = Vec::with_capacity(MAX_ACTIVE_SCANS);

        for index in 0..MAX_ACTIVE_SCANS {
            let interface = 0x3000_u32 + index as u32;
            guards.push(
                exclusion
                    .try_acquire(key_for("_capacity._tcp", interface))
                    .expect("each free slot should be admitted"),
            );
        }

        let extra = key_for("_capacity._tcp", 0x4000);
        assert!(exclusion.try_acquire(extra).is_none());

        drop(guards);

        // The slot may contain an old key. It must be ignored and overwritten,
        // not treated as a stale exclusion or credential.
        let guard = exclusion
            .try_acquire(extra)
            .expect("released capacity should be reusable");
        drop(guard);
    }

    #[test]
    fn internal_lock_contention_fails_instead_of_blocking() {
        let exclusion = Exclusion::new();
        let _state = exclusion.state.lock().unwrap();

        assert!(exclusion
            .try_acquire(key_for("_contention._tcp", 0x5000))
            .is_none());
    }

    #[test]
    fn unwinding_releases_the_slot() {
        let exclusion = Exclusion::new();
        let key = key_for("_panic._tcp", 0x6000);

        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _guard = exclusion
                .try_acquire(key)
                .expect("first scan should be admitted");
            panic!("simulated callback panic");
        }));

        assert!(result.is_err());

        let _guard = exclusion
            .try_acquire(key)
            .expect("unwinding must release the slot");
    }
}

//! Bounded control fan-out for the existing trusted host. Never pass media frames here.
//! Keep one shared admission owner across all callers. The host authenticates each
//! route, checks device-local capacity and authority, and journals originals before
//! dispatch. Recheck authority and route in the adapter immediately before I/O.
//! A group reservation precedes every send. Physical delivery is independent per
//! device. Recover unknown outcomes by original ID; never replay a whole group.
pub mod timing;

use super::*;
use sha2::{Digest, Sha256};
use std::sync::Condvar;

#[derive(Debug)]
pub enum Delivery {
    Confirmed,
    NoEffect,
    Unknown,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Confirmed,
    NotStarted,
    NoEffect,
    Uncertain,
    Blocked(AdmissionError),
    AccountingError,
}
#[derive(Debug)]
pub enum Reject {
    Size,
    RepeatedDevice,
    Denied,
    Duplicate,
    Admission(AdmissionError),
}

/// The adapter interprets the payload using its approved capability schema.
/// The exact bytes and original ID are bound together before admission.
#[derive(Clone, Debug)]
pub struct CueLeg {
    binding: WorkBinding,
    payload: Vec<u8>,
}
impl CueLeg {
    pub fn new(
        target: AuthenticatedTarget,
        original: [u8; 16],
        deadline: Instant,
        payload: &[u8],
    ) -> Result<Self, Reject> {
        if payload.is_empty() || payload.len() > 4096 {
            return Err(Reject::Size);
        }
        let original =
            OriginalOperation::from_authenticated_parts(original, Sha256::digest(payload).into())
                .map_err(Reject::Admission)?;
        Ok(Self {
            binding: WorkBinding::new(target, original, deadline),
            payload: payload.to_vec(),
        })
    }
    pub fn binding(&self) -> &WorkBinding {
        &self.binding
    }
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }
    pub fn original_id(&self) -> [u8; 16] {
        self.binding.original.id
    }
}
/// Workers wait for a common release after all reservations and thread starts.
/// No retries, background polling or media buffering. Results follow input order.
/// Callbacks must be bounded and return only after their owned work settles.
/// The budgets account for control payloads. The host also budgets adapter overhead.
pub fn dispatch<F, G>(
    host: &Arc<HostAdmission>,
    legs: &[CueLeg],
    authorize: F,
    send: G,
) -> Result<Vec<Outcome>, Reject>
where
    F: Fn(usize, &CueLeg) -> bool + Sync,
    G: Fn(usize, &CueLeg) -> Delivery + Sync,
{
    if !(2..=8).contains(&legs.len()) {
        return Err(Reject::Size);
    }
    if !legs.iter().enumerate().all(|(i, l)| authorize(i, l)) {
        return Err(Reject::Denied);
    }
    let unit = Resources {
        work_units: 1,
        buffered_bytes: 4096,
        expensive_ops: 0,
    };
    let demand = WorkDemand {
        local: unit,
        hub: unit,
        class: WorkClass {
            id: PRODUCTION_CLASS,
            mode: WorkMode::Exclusive,
        },
    };
    let bindings: Vec<_> = legs.iter().map(|l| l.binding.clone()).collect();
    let mut slots: Vec<_> = reserve(host, &bindings, demand)?
        .into_iter()
        .map(Some)
        .collect();
    let start = (Mutex::new(None), Condvar::new());
    let (start, authorize, send) = (&start, &authorize, &send);
    let mut result = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(legs.len());
        for (i, (slot, leg)) in slots.iter_mut().zip(legs).enumerate() {
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                let ready = start.0.lock().unwrap();
                let go = start.1.wait_while(ready, |v| v.is_none()).unwrap();
                if *go != Some(true) {
                    return Outcome::NotStarted;
                }
                drop(go);
                execute(
                    host,
                    slot.take().expect("one reservation per worker"),
                    leg.binding(),
                    demand,
                    || authorize(i, leg),
                    || send(i, leg),
                )
            });
            match worker {
                Ok(handle) => handles.push(handle),
                Err(_) => break,
            }
        }
        *start.0.lock().unwrap() = Some(handles.len() == legs.len());
        start.1.notify_all();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(Outcome::Uncertain))
            .collect::<Vec<_>>()
    });
    result.resize_with(legs.len(), || Outcome::NotStarted);
    for (slot, status) in slots.into_iter().zip(&mut result) {
        if let Some(grant) = slot {
            if grant
                .settle(Settlement::NotStarted, Instant::now())
                .is_err()
            {
                *status = Outcome::AccountingError
            }
        }
    }
    Ok(result)
}

// Reserved across the host, including restored uncertain entries. Dedicated
// recovery reads retain their existing separate, bounded settlement path.
const PRODUCTION_CLASS: u16 = 0x5052;
pub(super) fn exclusive(class: WorkClass) -> bool {
    class.id == PRODUCTION_CLASS && class.mode == WorkMode::Exclusive
}

fn reserve(
    host: &Arc<HostAdmission>,
    legs: &[WorkBinding],
    demand: WorkDemand,
) -> Result<Vec<AdmissionGrant>, Reject> {
    if !(2..=8).contains(&legs.len()) {
        return Err(Reject::Size);
    }

    for (index, leg) in legs.iter().enumerate() {
        if legs[..index]
            .iter()
            .any(|earlier| earlier.target.physical_device == leg.target.physical_device)
        {
            return Err(Reject::RepeatedDevice);
        }
    }

    host.validate_demand(&demand).map_err(Reject::Admission)?;
    let mut state = host
        .state
        .lock()
        .map_err(|_| Reject::Admission(AdmissionError::StateUnavailable))?;
    #[cfg(unix)]
    if state.pending_scopes.is_some() {
        return Err(Reject::Admission(AdmissionError::StateUnavailable));
    }
    let now = Instant::now();
    HostAdmission::expire_evidence(&mut state, now);
    HostAdmission::purge_expired_settled(&mut state, now);
    let before = state.entries.len();
    let mut tickets = Vec::with_capacity(legs.len());
    for leg in legs {
        let rejection = match host.reserve_locked(&mut state, leg, demand, now) {
            Ok(Reservation::New(ticket)) => {
                tickets.push(ticket);
                continue;
            }
            Ok(Reservation::Duplicate(_)) => Reject::Duplicate,
            Err(e) => Reject::Admission(e),
        };
        // No grant has escaped this lock. Preserve all older originals.
        state.entries.truncate(before);
        return Err(rejection);
    }
    drop(state);
    Ok(tickets
        .into_iter()
        .zip(legs)
        .map(|(ticket, leg)| host.grant(ticket, leg.clone()))
        .collect())
}

fn execute(
    host: &HostAdmission,
    mut grant: AdmissionGrant,
    leg: &WorkBinding,
    demand: WorkDemand,
    allowed: impl FnOnce() -> bool,
    send: impl FnOnce() -> Delivery,
) -> Outcome {
    if !allowed() {
        return match grant.settle(Settlement::NotStarted, Instant::now()) {
            Ok(()) => Outcome::NotStarted,
            Err(_) => Outcome::AccountingError,
        };
    }

    if let Err(reason) = host.begin_bound_effect(&mut grant, leg, demand, Instant::now()) {
        return match grant.settle(Settlement::NotStarted, Instant::now()) {
            Ok(()) => Outcome::Blocked(reason),
            Err(_) => Outcome::AccountingError,
        };
    }

    match send() {
        Delivery::Confirmed => match grant.settle(Settlement::Completed, Instant::now()) {
            Ok(()) => Outcome::Confirmed,
            Err(_) => Outcome::AccountingError,
        },
        Delivery::NoEffect => match grant.settle(Settlement::NoEffect, Instant::now()) {
            Ok(()) => Outcome::NoEffect,
            Err(_) => Outcome::AccountingError,
        },
        Delivery::Unknown => match grant.retain_uncertain() {
            Ok(_) => Outcome::Uncertain,
            Err(_) => Outcome::AccountingError,
        },
    }
}

use super::*;
use rdc_connect_core::connection_manager::persistent::{
    scheduled::{ReconnectPoll, ScheduledConnectionManager},
    AnchorError, ClaimAnchor, PersistentConnectionManager, PersistentError,
};
use rdc_connect_core::connection_manager::ManagerStatus;
use rdc_connect_core::outbound_claims::ClaimCheckpoint;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    None,
    Reject,
    CommitThenError,
    CommitThenPanic,
    StaleReadback,
}

// Separate in-memory fixture models the trusted boundary; no claim of
// operating-system persistence or rollback independence is made here.
#[derive(Clone)]
struct Anchor {
    checkpoint: Rc<Cell<ClaimCheckpoint>>,
    fault: Rc<Cell<Fault>>,
    previous: Rc<Cell<Option<ClaimCheckpoint>>>,
}
impl Anchor {
    fn new() -> Self {
        Self {
            checkpoint: Rc::new(Cell::new(ClaimCheckpoint::empty(A))),
            fault: Rc::new(Cell::new(Fault::None)),
            previous: Rc::new(Cell::new(None)),
        }
    }
}
impl ClaimAnchor for Anchor {
    fn load(&mut self, local: PeerId) -> Result<ClaimCheckpoint, AnchorError> {
        assert_eq!(local, A);
        if self.fault.get() == Fault::StaleReadback {
            if let Some(previous) = self.previous.get() {
                return Ok(previous);
            }
        }
        Ok(self.checkpoint.get())
    }
    fn compare_and_advance(
        &mut self,
        local: PeerId,
        expected: ClaimCheckpoint,
        next: ClaimCheckpoint,
    ) -> Result<(), AnchorError> {
        assert_eq!(local, A);
        assert_eq!(expected.count.checked_add(1), Some(next.count));
        if self.checkpoint.get() != expected {
            return Err(AnchorError::Conflict);
        }
        if self.fault.get() == Fault::Reject {
            return Err(AnchorError::Unavailable);
        }
        self.previous.set(Some(expected));
        self.checkpoint.set(next);
        match self.fault.get() {
            Fault::CommitThenError => Err(AnchorError::Uncertain),
            Fault::CommitThenPanic => panic!("lost acknowledgement after publication"),
            _ => Ok(()),
        }
    }
}

#[test]
fn anchored_owner_advances_before_native_connect_and_read() {
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 14001, deadline);
        for _ in 0..2 {
            stream
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = Anchor::new();
    let observed = anchor.clone();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 14001, deadline);
    owner
        .connect(
            &mut ledger,
            selected,
            settings,
            |permit, token, spec, limit| {
                assert_eq!(observed.checkpoint.get().count, 1);
                manager_connector(permit, token, spec, limit)
            },
        )
        .unwrap();
    owner.bind_read_admission(B, managed_tls_resource_host(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    assert_eq!(owner.read(B, 14002).unwrap(), Outcome::Value(0));
    assert_eq!(observed.checkpoint.get(), owner.checkpoint().unwrap());
    assert_eq!(observed.checkpoint.get().count, 2);
    assert!(matches!(
        owner.read(B, 14002),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert_eq!(observed.checkpoint.get().count, 2);
    owner.shutdown();
    drop(owner);
    worker.join().unwrap();
    let mut reopened = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, 14001, Instant::now() + BUDGET);
    assert!(matches!(
        reopened.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "replay"
        )),
        Err(PersistentError::DuplicateOriginal)
    ));
}

#[test]
fn anchored_owner_refuses_dispatch_after_rejection_uncertainty_or_bad_readback() {
    for fault in [Fault::Reject, Fault::CommitThenError, Fault::StaleReadback] {
        let a = Temp::new();
        let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = listener.local_addr().unwrap();
        let mut anchor = Anchor::new();
        let observed = anchor.clone();
        let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
            &mut local,
            A,
            1,
            8,
            4,
            &mut anchor,
        )
        .unwrap();
        observed.fault.set(fault);
        let (mut ledger, selected, settings) =
            managed_selection(endpoint, 14101, Instant::now() + BUDGET);
        assert!(matches!(
            owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
                "unconfirmed anchor dispatched"
            )),
            Err(PersistentError::Anchor(_))
        ));
        assert_eq!(owner.checkpoint().unwrap().count, 1);
        observed.fault.set(Fault::None);
        let (mut ledger, selected, settings) =
            managed_selection(endpoint, 14102, Instant::now() + BUDGET);
        assert!(owner
            .connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
                "blocked owner dispatched"
            ))
            .is_err());
        assert_eq!(owner.checkpoint().unwrap().count, 1);
        drop(owner);
        assert_eq!(local.outbound_claims().unwrap().len(), 1);
        assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        let reopened = PersistentConnectionManager::<TlsTransport>::new_anchored(
            &mut local,
            A,
            1,
            8,
            4,
            &mut anchor,
        );
        if fault == Fault::Reject {
            assert!(matches!(reopened, Err(PersistentError::Anchor(_))));
        } else {
            let mut reopened = reopened.unwrap();
            let (mut ledger, selected, settings) =
                managed_selection(endpoint, 14101, Instant::now() + BUDGET);
            assert!(matches!(
                reopened.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
                    "confirmed claim replay"
                )),
                Err(PersistentError::DuplicateOriginal)
            ));
        }
    }
}

#[test]
fn anchored_owner_panicking_backend_blocks_even_after_acknowledgement_recovery() {
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let mut anchor = Anchor::new();
    let observed = anchor.clone();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    observed.fault.set(Fault::CommitThenPanic);
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, 14201, Instant::now() + BUDGET);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            panic!("connector must not be entered")
        });
    }))
    .is_err());
    observed.fault.set(Fault::None);
    assert_eq!(observed.checkpoint.get().count, 1);
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, 14202, Instant::now() + BUDGET);
    assert!(owner
        .connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "poisoned owner"
        ))
        .is_err());
    assert_eq!(owner.checkpoint().unwrap().count, 1);
}

#[test]
fn anchored_owner_requires_exact_independent_checkpoint_before_admission() {
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut anchor = Anchor::new();
    let observed = anchor.clone();
    observed.checkpoint.set(ClaimCheckpoint {
        count: 1,
        digest: [9; 32],
    });
    assert!(matches!(
        PersistentConnectionManager::<TlsTransport>::new_anchored(
            &mut local,
            A,
            1,
            8,
            4,
            &mut anchor
        ),
        Err(PersistentError::Anchor(_))
    ));
    observed.checkpoint.set(ClaimCheckpoint::empty(A));
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    observed.checkpoint.set(ClaimCheckpoint {
        count: 0,
        digest: [9; 32],
    });
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (mut ledger, selected, settings) = managed_selection(
        listener.local_addr().unwrap(),
        14301,
        Instant::now() + BUDGET,
    );
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "stale anchor"
        )),
        Err(PersistentError::Anchor(_))
    ));
    assert_eq!(owner.checkpoint().unwrap(), ClaimCheckpoint::empty(A));
}

#[test]
fn anchored_scheduled_owner_advances_before_fresh_reconnect() {
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ep1 = first.local_addr().unwrap();
    let ep2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(first, &mut remote, 14401, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut stream = managed_tls_server(second, &mut remote, 14402, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = Anchor::new();
    let observed = anchor.clone();
    let owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let mut scheduled =
        ScheduledConnectionManager::new(owner, Duration::from_millis(10), Duration::ZERO).unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 14401, deadline);
    scheduled
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    assert_eq!(scheduled.route_changed(B), ManagerStatus::RouteChanged);
    let due = scheduled
        .arm(B, Instant::now() + Duration::from_secs(4))
        .unwrap();
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    assert_eq!(
        scheduled
            .poll_reconnect(
                B,
                &mut ledger,
                |ledger, limit| {
                    let (new, selected, settings) = managed_selection(ep2, 14402, limit);
                    *ledger = new;
                    Ok((selected, settings))
                },
                |permit, token, spec, limit| {
                    assert_eq!(observed.checkpoint.get().count, 2);
                    manager_connector(permit, token, spec, limit)
                }
            )
            .unwrap(),
        ReconnectPoll::Connected
    );
    assert_eq!(scheduled.checkpoint().unwrap(), observed.checkpoint.get());
    scheduled.shutdown();
    drop(scheduled);
    worker.join().unwrap();
}

#[test]
fn anchored_owner_failed_read_closes_connection_without_transmitting() {
    let a = Temp::new();
    let b = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut stream = managed_tls_server(listener, &mut remote, 14501, deadline);
        stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        // No second application request reaches the peer.
        assert!(stream
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = Anchor::new();
    let observed = anchor.clone();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 14501, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    observed.fault.set(Fault::Reject);
    assert!(matches!(
        owner.read(B, 14502),
        Err(PersistentError::Anchor(_))
    ));
    assert_ne!(owner.status(B), ManagerStatus::LocallyReady);
    assert!(owner.session_id(B).is_err());
    observed.fault.set(Fault::None);
    assert!(owner.read(B, 14503).is_err());
    assert_eq!(owner.checkpoint().unwrap().count, 2);
    assert_eq!(observed.checkpoint.get().count, 1);
    drop(owner);
    worker.join().unwrap();
}

#[test]
fn anchored_owner_reopen_refuses_older_valid_snapshot() {
    let a = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let older = a.snapshot();
    let mut anchor = Anchor::new();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) =
        managed_selection(endpoint, 14601, Instant::now() + BUDGET);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| {
            Err(ConnectorError::Io(io::ErrorKind::ConnectionRefused))
        }),
        Err(PersistentError::Manager(_))
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 1);
    drop(owner);
    drop(local);
    // Valid older snapshot deliberately restored in the disposable fixture.
    fs::write(a.0.join("state"), older).unwrap();
    let mut reopened = DurableCore::open(&a.0, A).unwrap();
    assert_eq!(reopened.outbound_checkpoint().unwrap().count, 0);
    assert!(matches!(
        PersistentConnectionManager::<TlsTransport>::new_anchored(
            &mut reopened,
            A,
            1,
            8,
            4,
            &mut anchor,
        ),
        Err(PersistentError::Anchor(AnchorError::Conflict))
    ));
}

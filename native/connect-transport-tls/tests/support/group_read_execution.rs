use super::*;
use rdc_connect_core::connection_manager::persistent::{
    ClaimAnchor, GroupRead, GroupReadOutcome, PersistentConnectionManager, PersistentError,
};
use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
use std::sync::atomic::AtomicBool;

#[test]
fn group_read_exact_order_skips_cancelled_and_expired_and_retains_claims() {
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let digest = local
        .pairing_state(B)
        .unwrap()
        .unwrap()
        .active_record()
        .unwrap()
        .digest();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 16001, deadline);
        for _ in 0..4 {
            s.serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        16,
        8,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 16001, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let session = owner.session_id(B).unwrap();
    let live = AtomicBool::new(false);
    let cancelled = AtomicBool::new(true);
    let now = Instant::now();
    let requests = [
        GroupRead {
            original: 16003,
            deadline,
            cancelled: &live,
        },
        GroupRead {
            original: 16002,
            deadline,
            cancelled: &cancelled,
        },
        GroupRead {
            original: 16004,
            deadline: now,
            cancelled: &live,
        },
        GroupRead {
            original: 16005,
            deadline,
            cancelled: &live,
        },
        GroupRead {
            original: 16006,
            deadline,
            cancelled: &live,
        },
    ];
    let report = owner.read_group(B, session, digest, &requests).unwrap();
    assert!(report.reservation_error.is_none());
    let report = report.results;
    assert_eq!(report.len(), requests.len());
    assert_eq!(
        report.iter().map(|r| r.original).collect::<Vec<_>>(),
        vec![16003, 16002, 16004, 16005, 16006]
    );
    assert!(matches!(
        report[0].outcome,
        GroupReadOutcome::Completed(Outcome::Value(0))
    ));
    assert!(matches!(
        report[1].outcome,
        GroupReadOutcome::CancelledBeforeReservation
    ));
    assert!(matches!(
        report[2].outcome,
        GroupReadOutcome::ExpiredBeforeReservation
    ));
    assert!(matches!(
        report[3].outcome,
        GroupReadOutcome::Completed(Outcome::Value(0))
    ));
    assert!(matches!(
        report[4].outcome,
        GroupReadOutcome::Completed(Outcome::Value(0))
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 4);
    assert!(matches!(
        owner.read(B, 16003),
        Err(PersistentError::DuplicateOriginal)
    ));
    owner.shutdown();
    drop(owner);
    assert_eq!(
        anchor.load(A).unwrap(),
        local.outbound_checkpoint().unwrap()
    );
    assert_eq!(
        local
            .outbound_claims()
            .unwrap()
            .iter()
            .map(|c| c.original_id)
            .collect::<Vec<_>>(),
        vec![16001, 16003, 16005, 16006]
    );
    worker.join().unwrap();
}

#[test]
fn group_read_stalled_peer_obeys_individual_deadline_and_consumes_remainder() {
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let digest = local
        .pairing_state(B)
        .unwrap()
        .unwrap()
        .active_record()
        .unwrap()
        .digest();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let session_deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 16101, session_deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        thread::sleep(Duration::from_millis(650));
        // Deliberately withheld response; no second group original served.
        s.close();
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        16,
        8,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 16101, session_deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let session = owner.session_id(B).unwrap();
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let requests = [
        GroupRead {
            original: 16102,
            deadline: start + Duration::from_millis(220),
            cancelled: &cancel,
        },
        GroupRead {
            original: 16103,
            deadline: session_deadline,
            cancelled: &cancel,
        },
    ];
    let report = owner.read_group(B, session, digest, &requests).unwrap();
    assert!(report.reservation_error.is_none());
    let report = report.results;
    assert!(matches!(
        report[0].outcome,
        GroupReadOutcome::Indeterminate(_)
    ));
    assert!(matches!(report[1].outcome, GroupReadOutcome::NotDispatched));
    assert!(start.elapsed() < Duration::from_millis(600));
    assert_eq!(owner.checkpoint().unwrap().count, 3);
    assert!(matches!(
        owner.read(B, 16103),
        Err(PersistentError::DuplicateOriginal)
    ));
    drop(owner);
    worker.join().unwrap();
}

// The wrapper changes cancellation only after the real file CAS is durable;
// the alternative simulates a lost acknowledgement after that same CAS.
struct ObservedAnchor<'a> {
    file: FileClaimAnchor,
    cancel: &'a AtomicBool,
    lose_ack: bool,
}
impl ClaimAnchor for ObservedAnchor<'_> {
    fn load(
        &mut self,
        local: PeerId,
    ) -> Result<
        rdc_connect_core::outbound_claims::ClaimCheckpoint,
        rdc_connect_core::connection_manager::persistent::AnchorError,
    > {
        self.file.load(local)
    }
    fn compare_and_advance(
        &mut self,
        local: PeerId,
        expected: rdc_connect_core::outbound_claims::ClaimCheckpoint,
        next: rdc_connect_core::outbound_claims::ClaimCheckpoint,
    ) -> Result<(), rdc_connect_core::connection_manager::persistent::AnchorError> {
        self.file.compare_and_advance(local, expected, next)
    }
    fn group_advance(
        &mut self,
        additional: u32,
    ) -> Option<&mut dyn rdc_connect_core::connection_manager::persistent::GroupClaimAnchor> {
        if (2..=16).contains(&additional) {
            Some(self)
        } else {
            None
        }
    }
}
impl rdc_connect_core::connection_manager::persistent::GroupClaimAnchor for ObservedAnchor<'_> {
    fn compare_and_advance_group(
        &mut self,
        local: PeerId,
        expected: rdc_connect_core::outbound_claims::ClaimCheckpoint,
        next: rdc_connect_core::outbound_claims::ClaimCheckpoint,
        additional: u32,
    ) -> Result<(), rdc_connect_core::connection_manager::persistent::AnchorError> {
        use rdc_connect_core::connection_manager::persistent::AnchorError;
        self.file
            .compare_and_advance_group(local, expected, next, additional)?;
        self.cancel.store(true, Ordering::Release);
        if self.lose_ack {
            Err(AnchorError::Uncertain)
        } else {
            Ok(())
        }
    }
}

#[test]
fn group_read_postreservation_cancellation_and_lost_ack_are_accounted() {
    for lose_ack in [false, true] {
        let a = Temp::new();
        let b = Temp::new();
        let ext = Temp::new();
        let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
        let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
        let digest = local
            .pairing_state(B)
            .unwrap()
            .unwrap()
            .active_record()
            .unwrap()
            .digest();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = listener.local_addr().unwrap();
        let deadline = Instant::now() + BUDGET;
        let worker = thread::spawn(move || {
            let mut s = managed_tls_server(listener, &mut remote, 16201, deadline);
            s.serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
            if !lose_ack {
                s.serve_one_paired(&mut remote, Generation(7), pin(A))
                    .unwrap();
            }
            assert!(s
                .serve_one_paired(&mut remote, Generation(7), pin(A))
                .is_err());
        });
        let cancel = AtomicBool::new(false);
        let live = AtomicBool::new(false);
        let mut anchor = ObservedAnchor {
            file: FileClaimAnchor::provision_empty(&local, &ext.0).unwrap(),
            cancel: &cancel,
            lose_ack,
        };
        let mut owner = PersistentConnectionManager::<TlsTransport>::new_anchored(
            &mut local,
            A,
            1,
            16,
            8,
            &mut anchor,
        )
        .unwrap();
        let (mut ledger, selected, settings) = managed_selection(endpoint, 16201, deadline);
        owner
            .connect(&mut ledger, selected, settings, manager_connector)
            .unwrap();
        let resource_host = managed_tls_resource_host();
        owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
        let session = owner.session_id(B).unwrap();
        let requests = [
            GroupRead {
                original: 16202,
                deadline,
                cancelled: &cancel,
            },
            GroupRead {
                original: 16203,
                deadline,
                cancelled: &live,
            },
        ];
        let report = owner.read_group(B, session, digest, &requests).unwrap();
        assert_eq!(report.results.len(), 2);
        if lose_ack {
            assert!(report.reservation_error.is_some());
            assert!(report
                .results
                .iter()
                .all(|r| matches!(r.outcome, GroupReadOutcome::ReservationUnconfirmed)));
            assert!(owner.read(B, 16204).is_err());
        } else {
            assert!(report.reservation_error.is_none());
            assert!(matches!(
                report.results[0].outcome,
                GroupReadOutcome::CancelledAfterReservation
            ));
            assert!(matches!(
                report.results[1].outcome,
                GroupReadOutcome::Completed(Outcome::Value(0))
            ));
            assert!(matches!(
                owner.read(B, 16202),
                Err(PersistentError::DuplicateOriginal)
            ));
        }
        assert_eq!(owner.checkpoint().unwrap().count, 3);
        owner.shutdown();
        drop(owner);
        assert_eq!(
            anchor.load(A).unwrap(),
            local.outbound_checkpoint().unwrap()
        );
        assert_eq!(local.outbound_claims().unwrap().len(), 3);
        worker.join().unwrap();
    }
}

#[test]
fn group_read_rejects_wrong_session_duplicates_and_capacity_before_reservation() {
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let digest = local
        .pairing_state(B)
        .unwrap()
        .unwrap()
        .active_record()
        .unwrap()
        .digest();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 16301, deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        // Only the explicitly admitted singleton follows the Ready probe.
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        16,
        2,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 16301, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let session = owner.session_id(B).unwrap();
    let live = AtomicBool::new(false);
    let cancelled = AtomicBool::new(true);
    let make = |original| GroupRead {
        original,
        deadline,
        cancelled: &live,
    };
    let cancelled_request = GroupRead {
        original: 16302,
        deadline,
        cancelled: &cancelled,
    };
    let wrong = [make(16302), make(16303)];
    let mut wrong_session = session;
    wrong_session[0] ^= 1;
    assert!(owner.read_group(B, wrong_session, digest, &wrong).is_err());
    assert!(owner.read_group(B, session, digest, &wrong).is_err());
    assert!(matches!(
        owner.read_group(B, session, digest, &[cancelled_request, make(16302)]),
        Err(PersistentError::DuplicateOriginal)
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 1);
    let report = owner
        .read_group(
            B,
            session,
            digest,
            &[GroupRead {
                original: 16303,
                deadline,
                cancelled: &cancelled,
            }],
        )
        .unwrap();
    assert!(matches!(
        report.results[0].outcome,
        GroupReadOutcome::CancelledBeforeReservation
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 1);
    let report = owner
        .read_group(B, session, digest, &[make(16302)])
        .unwrap();
    assert!(matches!(
        report.results[0].outcome,
        GroupReadOutcome::Completed(Outcome::Value(0))
    ));
    assert_eq!(owner.checkpoint().unwrap().count, 2);
    assert!(matches!(
        owner.read(B, 16302),
        Err(PersistentError::DuplicateOriginal)
    ));
    owner.shutdown();
    drop(owner);
    worker.join().unwrap();
}

use super::*;
use rdc_connect_core::connection_manager::{
    persistent::{
        scheduled::{QueuedConnectionManager, QueuedReadBatch, ReadQueueConfig},
        ClaimAnchor, GroupReadOutcome, PersistentConnectionManager,
    },
    read_admission::DiscardReason,
};
use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;

fn config() -> ReadQueueConfig {
    ReadQueueConfig {
        pending: 8,
        per_target: 6,
        history: 32,
        group: 4,
    }
}

#[test]
fn queued_owner_polls_only_live_bound_reads_and_reports_pending_cancellation() {
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 17001, deadline);
        for _ in 0..3 {
            s.serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        32,
        8,
        &mut anchor,
    )
    .unwrap();
    let mut q =
        QueuedConnectionManager::new(owner, Duration::from_millis(10), Duration::ZERO, config())
            .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 17001, deadline);
    q.connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    q.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    q.enqueue(B, 17003, deadline).unwrap();
    let cancelled = q.enqueue(B, 17002, deadline).unwrap();
    q.enqueue(B, 17004, deadline).unwrap();
    cancelled.cancel();
    assert!(q.enqueue(B, 17002, deadline).is_err());
    assert!(q.enqueue(B, 17001, deadline).is_err());
    let report = q.poll_reads();
    assert!(report.queue_error.is_none());
    assert_eq!(report.discarded.len(), 1);
    assert_eq!(
        (report.discarded[0].original, report.discarded[0].reason),
        (17002, DiscardReason::Cancelled)
    );
    let Some(QueuedReadBatch::Executed(batch)) = report.batch else {
        panic!("expected executed batch")
    };
    assert!(batch.reservation_error.is_none());
    assert_eq!(
        batch.results.iter().map(|r| r.original).collect::<Vec<_>>(),
        vec![17003, 17004]
    );
    assert!(batch
        .results
        .iter()
        .all(|r| matches!(r.outcome, GroupReadOutcome::Completed(Outcome::Value(0)))));
    assert_eq!(q.checkpoint().unwrap().count, 3);
    assert!(q.enqueue(B, 17003, deadline).is_err());
    assert_eq!(q.pending_count(), 0);
    assert!(q.poll_reads().batch.is_none());
    assert!(q.shutdown().is_empty());
    drop(q);
    assert_eq!(
        anchor.load(A).unwrap(),
        local.outbound_checkpoint().unwrap()
    );
    worker.join().unwrap();
}

#[test]
fn queued_owner_route_change_invalidates_old_reads_and_reconnect_uses_fresh_originals() {
    use rdc_connect_core::connection_manager::{
        persistent::scheduled::ReconnectPoll, ManagerStatus,
    };
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ep1 = first.local_addr().unwrap();
    let ep2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(first, &mut remote, 17101, deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut s = managed_tls_server(second, &mut remote, 17104, deadline);
        for _ in 0..2 {
            s.serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        32,
        8,
        &mut anchor,
    )
    .unwrap();
    let mut q =
        QueuedConnectionManager::new(owner, Duration::from_millis(10), Duration::ZERO, config())
            .unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 17101, deadline);
    q.connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    q.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    q.enqueue(B, 17102, deadline).unwrap();
    q.enqueue(B, 17103, deadline).unwrap();
    let event = q.route_changed(B).unwrap();
    assert_eq!(event.status, ManagerStatus::RouteChanged);
    assert_eq!(
        event
            .discarded
            .iter()
            .map(|d| d.original)
            .collect::<Vec<_>>(),
        vec![17102, 17103]
    );
    assert!(event
        .discarded
        .iter()
        .all(|d| d.reason == DiscardReason::ContextChanged));
    assert_eq!(q.pending_count(), 0);
    assert_eq!(q.checkpoint().unwrap().count, 1);
    let due = q.arm(B, Instant::now() + Duration::from_secs(4)).unwrap();
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    let (result, discarded) = q
        .poll_reconnect(
            B,
            &mut ledger,
            |ledger, limit| {
                let (fresh, selected, settings) = managed_selection(ep2, 17104, limit);
                *ledger = fresh;
                Ok((selected, settings))
            },
            manager_connector,
        )
        .unwrap();
    assert_eq!(result, ReconnectPoll::Connected);
    q.bind_read_admission(B, resource_host.clone(), [22;32], [44;32], 2, managed_tls_resource_demand()).unwrap();
    assert!(discarded.is_empty());
    assert!(q.enqueue(B, 17102, deadline).is_err());
    q.enqueue(B, 17105, deadline).unwrap();
    let result = q.poll_reads();
    let Some(QueuedReadBatch::Executed(batch)) = result.batch else {
        panic!("expected fresh read")
    };
    assert!(matches!(
        batch.results[0].outcome,
        GroupReadOutcome::Completed(Outcome::Value(0))
    ));
    q.enqueue(B, 17106, deadline).unwrap();
    let event = q.close(B).unwrap();
    assert_eq!(event.discarded.len(), 1);
    assert_eq!(event.discarded[0].original, 17106);
    assert_eq!(q.checkpoint().unwrap().count, 3);
    assert!(q.shutdown().is_empty());
    drop(q);
    worker.join().unwrap();
    assert_eq!(
        local
            .outbound_claims()
            .unwrap()
            .iter()
            .map(|c| c.original_id)
            .collect::<Vec<_>>(),
        vec![17101, 17104, 17105]
    );
}

#[test]
fn queued_owner_does_not_repurpose_cancelled_read_id_for_reconnect() {
    use rdc_connect_core::connection_manager::persistent::scheduled::ReconnectPoll;
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 17201, deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        32,
        8,
        &mut anchor,
    )
    .unwrap();
    let mut q =
        QueuedConnectionManager::new(owner, Duration::from_millis(10), Duration::ZERO, config())
            .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 17201, deadline);
    q.connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    q.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let handle = q.enqueue(B, 17202, deadline).unwrap();
    handle.cancel();
    let poll = q.poll_reads();
    assert_eq!(poll.discarded.len(), 1);
    assert!(poll.batch.is_none());
    assert!(q.route_changed(B).unwrap().discarded.is_empty());
    let due = q.arm(B, Instant::now() + Duration::from_secs(4)).unwrap();
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    assert!(q
        .poll_reconnect::<_, _, _>(
            B,
            &mut ledger,
            |ledger, limit| {
                let (fresh, selected, settings) = managed_selection(endpoint, 17202, limit);
                *ledger = fresh;
                Ok((selected, settings))
            },
            |_, _, _, _| panic!("cancelled read ID dispatched as reconnect")
        )
        .is_err());
    let (next, discarded) = q
        .poll_reconnect::<Inert, _, _>(
            B,
            &mut ledger,
            |_, _| panic!("consumed reconnect ticket replayed"),
            manager_connector,
        )
        .unwrap();
    assert_eq!(next, ReconnectPoll::Idle);
    assert!(discarded.is_empty());
    assert_eq!(q.checkpoint().unwrap().count, 1);
    q.shutdown();
    drop(q);
    worker.join().unwrap();
}

#[test]
fn queued_owner_anchor_failure_accounts_selected_and_pending_reads() {
    let a = Temp::new();
    let b = Temp::new();
    let ext = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 17301, deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &ext.0).unwrap();
    let owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        32,
        8,
        &mut anchor,
    )
    .unwrap();
    let mut q = QueuedConnectionManager::new(
        owner,
        Duration::from_millis(10),
        Duration::ZERO,
        ReadQueueConfig {
            group: 2,
            ..config()
        },
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 17301, deadline);
    q.connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    q.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    for id in 17302..=17304 {
        q.enqueue(B, id, deadline).unwrap();
    }
    let mut bytes = ext.snapshot();
    bytes[50] ^= 1;
    fs::write(ext.0.join("state"), bytes).unwrap();
    let report = q.poll_reads();
    let Some(QueuedReadBatch::Executed(batch)) = report.batch else {
        panic!("expected reservation failure report")
    };
    assert!(batch.reservation_error.is_some());
    assert_eq!(
        batch.results.iter().map(|r| r.original).collect::<Vec<_>>(),
        vec![17302, 17303]
    );
    assert!(batch
        .results
        .iter()
        .all(|r| matches!(r.outcome, GroupReadOutcome::ReservationUnconfirmed)));
    assert_eq!(report.discarded.len(), 1);
    assert_eq!(
        (report.discarded[0].original, report.discarded[0].reason),
        (17304, DiscardReason::Stopped)
    );
    assert_eq!(q.pending_count(), 0);
    assert!(q.shutdown().is_empty());
    assert!(q.poll_reads().discarded.is_empty());
    drop(q);
    worker.join().unwrap();
}

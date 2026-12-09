use super::*;
use rdc_connect_core::connection_manager::persistent::{
    scheduled::{ReconnectPoll, ScheduledConnectionManager},
    AnchorError, ClaimAnchor, PersistentConnectionManager, PersistentError,
};
use rdc_connect_core::connection_manager::ManagerStatus;
use rdc_connect_core::durable::claim_anchor::FileClaimAnchor;
use rdc_connect_core::outbound_claims::ClaimCheckpoint;

#[test]
fn file_anchor_native_owner_restarts_and_rejects_rollback() {
    let a = Temp::new();
    let b = Temp::new();
    let external = Temp::new();
    let spare = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let older = a.snapshot();
    let mut anchor = FileClaimAnchor::provision_empty(&local, &external.0).unwrap();
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ep1 = first.local_addr().unwrap();
    let ep2 = second.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(first, &mut remote, 15001, deadline);
        for _ in 0..2 {
            s.serve_one_paired(&mut remote, Generation(7), pin(A))
                .unwrap();
        }
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
        let mut s = managed_tls_server(second, &mut remote, 15003, deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let mut owner =
        ScheduledConnectionManager::new(owner, Duration::from_millis(10), Duration::ZERO).unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 15001, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let id1 = owner.session_id(B).unwrap();
    assert_eq!(owner.read(B, 15002).unwrap(), Outcome::Value(0));
    assert_eq!(owner.route_changed(B), ManagerStatus::RouteChanged);
    let due = owner
        .arm(B, Instant::now() + Duration::from_secs(4))
        .unwrap();
    thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
    assert_eq!(
        owner
            .poll_reconnect(
                B,
                &mut ledger,
                |ledger, limit| {
                    let (fresh, selected, settings) = managed_selection(ep2, 15003, limit);
                    *ledger = fresh;
                    Ok((selected, settings))
                },
                manager_connector
            )
            .unwrap(),
        ReconnectPoll::Connected
    );
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [44;32], 2, managed_tls_resource_demand()).unwrap();
    assert_ne!(owner.session_id(B).unwrap(), id1);
    let checkpoint = owner.checkpoint().unwrap();
    assert_eq!(checkpoint.count, 3);
    owner.shutdown();
    drop(owner);
    assert_eq!(anchor.load(A).unwrap(), checkpoint);
    drop(anchor);
    worker.join().unwrap();
    assert!(FileClaimAnchor::provision_empty(&local, &spare.0).is_err());
    drop(local);
    let mut local = DurableCore::open(&a.0, A).unwrap();
    local
        .resume_pairing(
            CLOCK,
            &std::collections::BTreeMap::from([(B, Generation(3))]),
        )
        .unwrap()
        .unwrap();
    let mut anchor = FileClaimAnchor::open(&local, &external.0).unwrap();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(ep1, 15001, Instant::now() + BUDGET);
    assert!(matches!(
        owner.connect(&mut ledger, selected, settings, |_, _, _, _| panic!(
            "replayed original"
        )),
        Err(PersistentError::DuplicateOriginal)
    ));
    drop(owner);
    drop(anchor);
    drop(local);
    fs::write(a.0.join("state"), older).unwrap();
    let mut local = DurableCore::open(&a.0, A).unwrap();
    assert_eq!(
        local.outbound_checkpoint().unwrap(),
        ClaimCheckpoint::empty(A)
    );
    let mut anchor = FileClaimAnchor::open(&local, &external.0).unwrap();
    assert!(matches!(
        PersistentConnectionManager::<TlsTransport>::new_file_anchored(
            &mut local,
            A,
            1,
            8,
            4,
            &mut anchor
        ),
        Err(PersistentError::Anchor(AnchorError::Conflict))
    ));
}

#[test]
fn file_anchor_tamper_blocks_live_read_and_new_dispatch() {
    let a = Temp::new();
    let b = Temp::new();
    let external = Temp::new();
    let mut local = paired_store(&a, A, B, PairingCapability::WriteFixture, Generation(3));
    let mut remote = paired_store(&b, B, A, PairingCapability::ReadFixture, Generation(7));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = listener.local_addr().unwrap();
    let deadline = Instant::now() + BUDGET;
    let worker = thread::spawn(move || {
        let mut s = managed_tls_server(listener, &mut remote, 15101, deadline);
        s.serve_one_paired(&mut remote, Generation(7), pin(A))
            .unwrap();
        assert!(s
            .serve_one_paired(&mut remote, Generation(7), pin(A))
            .is_err());
    });
    let mut anchor = FileClaimAnchor::provision_empty(&local, &external.0).unwrap();
    let mut owner = PersistentConnectionManager::<TlsTransport>::new_file_anchored(
        &mut local,
        A,
        1,
        8,
        4,
        &mut anchor,
    )
    .unwrap();
    let (mut ledger, selected, settings) = managed_selection(endpoint, 15101, deadline);
    owner
        .connect(&mut ledger, selected, settings, manager_connector)
        .unwrap();
    let resource_host = managed_tls_resource_host();
    owner.bind_read_admission(B, resource_host.clone(), [22;32], [43;32], 1, managed_tls_resource_demand()).unwrap();
    let before = external.snapshot();
    let mut corrupt = before.clone();
    corrupt[50] ^= 1;
    fs::write(external.0.join("state"), corrupt).unwrap();
    assert!(matches!(
        owner.read(B, 15102),
        Err(PersistentError::Anchor(_))
    ));
    assert_ne!(owner.status(B), ManagerStatus::LocallyReady);
    fs::write(external.0.join("state"), before).unwrap();
    assert!(owner.read(B, 15103).is_err());
    assert_eq!(owner.checkpoint().unwrap().count, 1);
    drop(owner);
    worker.join().unwrap();
}

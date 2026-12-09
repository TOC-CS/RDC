#![cfg(unix)]
use rdc_connect_core::connection_manager::reconnect_policy::{
    Poll, ReconnectPolicy, ScheduleError,
};
use rdc_connect_core::connection_manager::ManagerStatus;
use rdc_connect_core::managed_connection::Retirement;
use rdc_connect_core::pairing::AuthorityRecordDigest;
use std::time::{Duration, Instant};

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const DIGEST: AuthorityRecordDigest = AuthorityRecordDigest([3; 32]);
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn policy(capacity: usize) -> ReconnectPolicy {
    ReconnectPolicy::new(capacity, ms(20), ms(5)).unwrap()
}

#[test]
fn bounded_delay_and_consumed_ticket() {
    let mut p = policy(2);
    let now = Instant::now();
    let end = now + ms(100);
    let due = p
        .schedule(A, 1, DIGEST, ManagerStatus::RouteChanged, now, end)
        .unwrap();
    assert!(due >= now + ms(20) && due <= now + ms(25));
    assert_eq!(p.poll(A, now).unwrap(), Poll::Waiting { due_at: due });
    let Poll::Dispatch(ticket) = p.poll(A, due).unwrap() else {
        panic!("due ticket")
    };
    assert_eq!(
        (
            ticket.target(),
            ticket.event(),
            ticket.authority(),
            ticket.deadline()
        ),
        (A, 1, DIGEST, end)
    );
    assert_eq!(p.poll(A, due).unwrap(), Poll::Idle);
    assert_eq!(
        p.schedule(A, 1, DIGEST, ManagerStatus::RouteChanged, due, end),
        Err(ScheduleError::StaleEvent)
    );
}

#[test]
fn cancellation_expiry_and_watermarks() {
    let mut p = policy(1);
    let now = Instant::now();
    let end = now + ms(100);
    p.schedule(A, 2, DIGEST, ManagerStatus::RouteChanged, now, end)
        .unwrap();
    assert_eq!(
        p.schedule(A, 3, DIGEST, ManagerStatus::RouteChanged, now, end),
        Err(ScheduleError::Occupied)
    );
    assert!(p.cancel(A));
    assert!(!p.cancel(A));
    assert_eq!(
        p.schedule(A, 2, DIGEST, ManagerStatus::RouteChanged, now, end),
        Err(ScheduleError::StaleEvent)
    );
    p.schedule(A, 3, DIGEST, ManagerStatus::RouteChanged, now, end)
        .unwrap();
    assert_eq!(p.poll(A, end).unwrap(), Poll::Expired);
    assert_eq!(p.poll(A, end).unwrap(), Poll::Idle);
    assert_eq!(
        p.schedule(
            B,
            1,
            DIGEST,
            ManagerStatus::RouteChanged,
            end,
            end + ms(100)
        ),
        Err(ScheduleError::Capacity)
    );
    assert_eq!(
        p.schedule(
            A,
            3,
            DIGEST,
            ManagerStatus::RouteChanged,
            end,
            end + ms(100)
        ),
        Err(ScheduleError::StaleEvent)
    );
}
#[test]
fn denied_closed_and_uncertain_never_schedule() {
    let now = Instant::now();
    for status in [
        ManagerStatus::Unknown,
        ManagerStatus::Opening,
        ManagerStatus::Failed,
        ManagerStatus::LocallyReady,
        ManagerStatus::Retired(Retirement::Closed),
        ManagerStatus::Retired(Retirement::AuthorityChanged),
        ManagerStatus::Retired(Retirement::StoreUnavailable),
        ManagerStatus::Retired(Retirement::RemoteDenied),
        ManagerStatus::Retired(Retirement::RemoteUncertain),
        ManagerStatus::Retired(Retirement::RemoteRejected),
    ] {
        let mut p = policy(1);
        assert_eq!(
            p.schedule(A, 1, DIGEST, status, now, now + ms(100)),
            Err(ScheduleError::Ineligible)
        );
        assert_eq!(p.poll(A, now).unwrap(), Poll::Idle);
    }
    for reason in [Retirement::Expired, Retirement::TransportFailed] {
        assert!(policy(1)
            .schedule(
                A,
                1,
                DIGEST,
                ManagerStatus::Retired(reason),
                now,
                now + ms(100)
            )
            .is_ok());
    }
}
#[test]
fn invalid_parameters_and_deadline_fail_closed() {
    let now = Instant::now();
    for (capacity, delay, jitter) in [
        (0, ms(20), ms(1)),
        (65, ms(20), ms(1)),
        (1, ms(0), ms(0)),
        (1, ms(2001), ms(0)),
        (1, ms(1800), ms(300)),
        (1, ms(1), ms(1001)),
    ] {
        assert!(matches!(
            ReconnectPolicy::new(capacity, delay, jitter),
            Err(ScheduleError::InvalidConfig)
        ));
    }
    let mut p = policy(1);
    for (target, event, digest) in [
        ([0; 32], 1, DIGEST),
        (A, 0, DIGEST),
        (A, 1, AuthorityRecordDigest([0; 32])),
    ] {
        assert_eq!(
            p.schedule(
                target,
                event,
                digest,
                ManagerStatus::RouteChanged,
                now,
                now + ms(100)
            ),
            Err(ScheduleError::InvalidEvent)
        );
    }
    assert_eq!(
        p.schedule(A, 1, DIGEST, ManagerStatus::RouteChanged, now, now),
        Err(ScheduleError::InvalidEvent)
    );
    assert!(p
        .schedule(A, 1, DIGEST, ManagerStatus::RouteChanged, now, now + ms(19))
        .is_err());
    assert_eq!(p.poll(A, now).unwrap(), Poll::Idle);
}
#[test]
fn clock_regression_and_shutdown_never_dispatch() {
    let now = Instant::now();
    let mut p = policy(2);
    p.schedule(
        A,
        1,
        DIGEST,
        ManagerStatus::RouteChanged,
        now,
        now + ms(100),
    )
    .unwrap();
    assert_eq!(p.poll(B, now + ms(10)).unwrap(), Poll::Idle);
    assert_eq!(p.poll(A, now), Err(ScheduleError::ClockRegression));
    p.cancel_all();
    assert_eq!(p.poll(A, now + ms(100)), Err(ScheduleError::Exhausted));
    assert_eq!(
        p.schedule(
            B,
            2,
            DIGEST,
            ManagerStatus::RouteChanged,
            now + ms(100),
            now + ms(200)
        ),
        Err(ScheduleError::Exhausted)
    );
}

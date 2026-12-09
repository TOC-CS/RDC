//! Independent queue contract tests. No I/O or authenticated grants.
use rdc_connect_core::connection_manager::read_admission::*;
use rdc_connect_core::pairing::{AuthorityRecordDigest, Generation};
use std::time::{Duration, Instant};

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const C: [u8; 32] = [3; 32];
fn context(target: [u8; 32]) -> ReadContext {
    ReadContext {
        local: A,
        target,
        generation: Generation(7),
        authority: AuthorityRecordDigest([9; 32]),
        route_generation: 4,
        session: [5; 32],
    }
}
fn at(base: Instant, ms: u64) -> Instant {
    base + Duration::from_millis(ms)
}
fn intent(original: u128, context: ReadContext, deadline: Instant) -> ReadIntent {
    ReadIntent {
        original,
        context,
        deadline,
    }
}
fn queue() -> ReadAdmissionQueue {
    ReadAdmissionQueue::new(A, 8, 4, 12, 3).unwrap()
}
fn ids(batch: &ReadBatch) -> Vec<u128> {
    batch.intents().iter().map(|i| i.original).collect()
}
fn discarded(original: u128, reason: DiscardReason) -> DiscardedRead {
    DiscardedRead { original, reason }
}

#[test]
fn immediate_oldest_compatible_group_and_bounded_cross_peer_fairness() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    let mut q = queue();
    for (i, ctx) in [(1, b), (2, c), (3, b), (4, c), (5, b), (6, b)] {
        q.enqueue(intent(i, ctx, at(t, 100)), t).unwrap();
    }
    let result = q.poll(t, &[b, c]).unwrap();
    assert!(result.discarded.is_empty());
    let first = result.batch.unwrap();
    assert_eq!(first.context(), b);
    assert_eq!(ids(&first), vec![1, 3, 5]);
    assert_eq!(first.issued_at(), t);
    assert_eq!(first.deadline(), at(t, 100));
    assert_eq!(q.take_batch(first, t, b).unwrap().unwrap().len(), 3);
    let second = q.poll(t, &[b, c]).unwrap().batch.unwrap();
    assert_eq!(ids(&second), vec![2, 4]);
    assert_eq!(q.take_batch(second, t, c).unwrap().unwrap().len(), 2);
    let third = q.poll(t, &[b, c]).unwrap().batch.unwrap();
    assert_eq!(ids(&third), vec![6]);
    assert_eq!(q.take_batch(third, t, b).unwrap().unwrap().len(), 1);
    assert!(q.poll(t, &[b, c]).unwrap().batch.is_none());
    assert_eq!(q.pending_count(), 0);
    assert_eq!(q.seen_count(), 6);
    assert_eq!(
        q.enqueue(intent(3, c, at(t, 200)), t),
        Err(QueueError::Duplicate)
    );
}

#[test]
fn backpressure_and_history_never_refund_accepted_originals() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    let mut q = ReadAdmissionQueue::new(A, 3, 2, 4, 2).unwrap();
    q.enqueue(intent(1, b, at(t, 50)), t).unwrap();
    q.enqueue(intent(2, b, at(t, 50)), t).unwrap();
    assert_eq!(
        q.enqueue(intent(3, b, at(t, 50)), t),
        Err(QueueError::TargetFull)
    );
    q.enqueue(intent(3, c, at(t, 50)), t).unwrap();
    assert_eq!(
        q.enqueue(intent(4, c, at(t, 50)), t),
        Err(QueueError::QueueFull)
    );
    assert_eq!(
        q.cancel(2, t).unwrap(),
        vec![discarded(2, DiscardReason::Cancelled)]
    );
    assert!(q.cancel(2, t).unwrap().is_empty());
    assert_eq!(
        q.enqueue(intent(2, c, at(t, 50)), t),
        Err(QueueError::Duplicate)
    );
    q.enqueue(intent(4, c, at(t, 50)), t).unwrap();
    assert_eq!(
        q.invalidate_target(C, t).unwrap(),
        vec![
            discarded(3, DiscardReason::ContextChanged),
            discarded(4, DiscardReason::ContextChanged)
        ]
    );
    assert_eq!(q.pending_count(), 1);
    assert_eq!(q.seen_count(), 4);
    assert_eq!(
        q.enqueue(intent(5, b, at(t, 50)), t),
        Err(QueueError::HistoryFull)
    );
    assert_eq!(q.stop(), vec![discarded(1, DiscardReason::Stopped)]);
    assert!(q.stop().is_empty());
    assert_eq!(q.poll(t, &[b]).unwrap_err(), QueueError::Stopped);
}

#[test]
fn exact_context_and_deadline_pruning_reports_every_original() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    let mut q = queue();
    q.enqueue(intent(10, b, at(t, 5)), t).unwrap();
    q.enqueue(intent(11, b, at(t, 100)), t).unwrap();
    q.enqueue(intent(12, c, at(t, 100)), t).unwrap();
    let changed = ReadContext {
        route_generation: 5,
        ..b
    };
    q.enqueue(intent(13, changed, at(t, 99)), t).unwrap();
    let result = q.poll(at(t, 5), &[changed]).unwrap();
    assert_eq!(
        result.discarded,
        vec![
            discarded(10, DiscardReason::Expired),
            discarded(11, DiscardReason::ContextChanged),
            discarded(12, DiscardReason::ContextChanged)
        ]
    );
    let batch = result.batch.unwrap();
    assert_eq!(ids(&batch), vec![13]);
    let wrong = ReadContext {
        session: [7; 32],
        ..changed
    };
    assert_eq!(
        q.take_batch(batch, at(t, 6), wrong).unwrap(),
        Err(vec![discarded(13, DiscardReason::ContextChanged)])
    );
    assert_eq!(q.seen_count(), 4);
}

#[test]
fn malformed_observations_do_not_mutate_pending_work() {
    let t = Instant::now();
    let b = context(B);
    let mut q = queue();
    q.enqueue(intent(1, b, at(t, 100)), t).unwrap();
    let bad = ReadContext {
        authority: AuthorityRecordDigest([0; 32]),
        ..b
    };
    for obs in [vec![b, b], vec![bad], vec![b; 65]] {
        assert_eq!(q.poll(t, &obs).unwrap_err(), QueueError::InvalidObservation);
        assert_eq!(q.pending_count(), 1);
        assert_eq!(q.seen_count(), 1);
    }
    assert_eq!(ids(&q.poll(t, &[b]).unwrap().batch.unwrap()), vec![1]);
}

#[test]
fn all_binding_dimensions_are_exact_and_expired_batches_never_partially_pass() {
    let t = Instant::now();
    let b = context(B);
    for changed in [
        ReadContext {
            local: [6; 32],
            ..b
        },
        ReadContext { target: C, ..b },
        ReadContext {
            generation: Generation(8),
            ..b
        },
        ReadContext {
            authority: AuthorityRecordDigest([8; 32]),
            ..b
        },
        ReadContext {
            route_generation: 5,
            ..b
        },
        ReadContext {
            session: [6; 32],
            ..b
        },
    ] {
        let mut q = queue();
        q.enqueue(intent(1, b, at(t, 10)), t).unwrap();
        q.enqueue(intent(2, b, at(t, 20)), t).unwrap();
        let batch = q.poll(t, &[b]).unwrap().batch.unwrap();
        assert_eq!(
            q.take_batch(batch, t, changed).unwrap(),
            Err(vec![
                discarded(1, DiscardReason::ContextChanged),
                discarded(2, DiscardReason::ContextChanged)
            ])
        );
    }
    let mut q = queue();
    q.enqueue(intent(7, b, at(t, 10)), t).unwrap();
    q.enqueue(intent(8, b, at(t, 20)), t).unwrap();
    let batch = q.poll(t, &[b]).unwrap().batch.unwrap();
    assert_eq!(batch.deadline(), at(t, 10));
    assert_eq!(
        q.take_batch(batch, at(t, 10), b).unwrap(),
        Err(vec![
            discarded(7, DiscardReason::Expired),
            discarded(8, DiscardReason::Expired)
        ])
    );
    assert_eq!(q.pending_count(), 0);
    assert_eq!(
        q.enqueue(intent(8, b, at(t, 30)), at(t, 10)),
        Err(QueueError::Duplicate)
    );
}

#[test]
fn invalid_input_and_limits_do_not_consume_ids() {
    let t = Instant::now();
    let b = context(B);
    let mut q = queue();
    for config in [
        ([0; 32], 8, 4, 12, 3),
        (A, 0, 1, 1, 1),
        (A, 257, 4, 4096, 3),
        (A, 8, 9, 12, 3),
        (A, 8, 4, 7, 3),
        (A, 8, 4, 4097, 3),
        (A, 32, 32, 40, 17),
        (A, 8, 2, 12, 3),
    ] {
        assert!(matches!(
            ReadAdmissionQueue::new(config.0, config.1, config.2, config.3, config.4),
            Err(QueueError::InvalidConfig)
        ));
    }
    for ctx in [
        ReadContext { local: C, ..b },
        ReadContext {
            target: [0; 32],
            ..b
        },
        ReadContext { target: A, ..b },
        ReadContext {
            generation: Generation(0),
            ..b
        },
        ReadContext {
            authority: AuthorityRecordDigest([0; 32]),
            ..b
        },
        ReadContext {
            route_generation: 0,
            ..b
        },
        ReadContext {
            session: [0; 32],
            ..b
        },
    ] {
        assert_eq!(
            q.enqueue(intent(9, ctx, at(t, 100)), t),
            Err(QueueError::InvalidIntent)
        );
    }
    assert_eq!(
        q.enqueue(intent(0, b, at(t, 100)), t),
        Err(QueueError::InvalidIntent)
    );
    assert_eq!(q.enqueue(intent(9, b, t), t), Err(QueueError::Expired));
    assert_eq!(q.pending_count(), 0);
    assert_eq!(q.seen_count(), 0);
    q.enqueue(intent(9, b, at(t, 100)), t).unwrap();
    let batch = q.poll(t, &[b]).unwrap().batch.unwrap();
    assert_eq!(
        q.take_batch(batch, at(t, 1), b).unwrap().unwrap(),
        vec![intent(9, b, at(t, 100))]
    );
}

#[test]
fn every_timed_entry_point_rejects_clock_regression_and_drains_once() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    for method in 0..4 {
        let mut q = queue();
        q.enqueue(intent(1, b, at(t, 100)), at(t, 10)).unwrap();
        q.enqueue(intent(2, c, at(t, 100)), at(t, 10)).unwrap();
        let error = match method {
            0 => q.enqueue(intent(3, b, at(t, 100)), t).unwrap_err(),
            1 => q.poll(t, &[b, c]).unwrap_err(),
            2 => q.cancel(1, t).unwrap_err(),
            _ => q.invalidate_target(B, t).unwrap_err(),
        };
        assert_eq!(
            error,
            QueueError::ClockRegression(vec![
                discarded(1, DiscardReason::ClockRegression),
                discarded(2, DiscardReason::ClockRegression)
            ])
        );
        assert_eq!(q.pending_count(), 0);
        assert_eq!(q.seen_count(), 2);
        assert!(q.stop().is_empty());
        assert_eq!(q.poll(at(t, 11), &[b, c]).unwrap_err(), QueueError::Stopped);
    }
    let mut q = queue();
    q.enqueue(intent(1, b, at(t, 100)), at(t, 10)).unwrap();
    let batch = q.poll(at(t, 10), &[b]).unwrap().batch.unwrap();
    assert_eq!(
        q.take_batch(batch, t, b).unwrap_err(),
        QueueError::ClockRegression(vec![discarded(1, DiscardReason::ClockRegression)])
    );
}

#[test]
fn sixteen_item_group_bound_and_independent_fifo_order() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    let mut q = ReadAdmissionQueue::new(A, 40, 32, 64, 16).unwrap();
    for i in 1..=32 {
        q.enqueue(intent(i, b, at(t, 100)), t).unwrap();
        if i <= 8 {
            q.enqueue(intent(100 + i, c, at(t, 100)), t).unwrap();
        }
    }
    for (expected, ctx) in [
        ((1..=16).collect::<Vec<_>>(), b),
        ((101..=108).collect::<Vec<_>>(), c),
        ((17..=32).collect::<Vec<_>>(), b),
    ] {
        let batch = q.poll(t, &[b, c]).unwrap().batch.unwrap();
        assert_eq!(ids(&batch), expected);
        assert_eq!(
            q.take_batch(batch, t, ctx).unwrap().unwrap().len(),
            expected.len()
        );
    }
    assert_eq!(q.seen_count(), 40);
    assert_eq!(q.pending_count(), 0);
}

#[test]
fn issued_batch_cancel_must_prevent_detached_reservation() {
    let t = Instant::now();
    let b = context(B);
    let mut q = queue();
    for id in [1, 2] {
        q.enqueue(intent(id, b, at(t, 100)), t).unwrap();
    }
    let batch = q.poll(t, &[b]).unwrap().batch.unwrap();
    assert_eq!(
        q.cancel(1, t).unwrap(),
        vec![
            discarded(1, DiscardReason::Cancelled),
            discarded(2, DiscardReason::Cancelled)
        ]
    );
    assert_eq!(
        q.take_batch(batch, t, b).unwrap_err(),
        QueueError::InvalidBatch
    );
    assert!(q.cancel(2, t).unwrap().is_empty());
    assert_eq!(q.issued_count(), 0);
    assert_eq!(
        q.enqueue(intent(2, b, at(t, 100)), t),
        Err(QueueError::Duplicate)
    );
}

#[test]
fn outstanding_batch_holds_capacity_and_blocks_second_selection() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    let mut q = ReadAdmissionQueue::new(A, 3, 2, 8, 2).unwrap();
    for id in [1, 2] {
        q.enqueue(intent(id, b, at(t, 100)), t).unwrap();
    }
    let batch = q.poll(t, &[b, c]).unwrap().batch.unwrap();
    assert_eq!(q.issued_count(), 2);
    assert_eq!(
        q.enqueue(intent(3, b, at(t, 100)), t),
        Err(QueueError::TargetFull)
    );
    q.enqueue(intent(3, c, at(t, 100)), t).unwrap();
    assert_eq!(
        q.enqueue(intent(4, c, at(t, 100)), t),
        Err(QueueError::QueueFull)
    );
    assert!(q.poll(t, &[b, c]).unwrap().batch.is_none());
    assert_eq!(q.take_batch(batch, t, b).unwrap().unwrap().len(), 2);
    assert_eq!(q.issued_count(), 0);
    q.enqueue(intent(4, c, at(t, 100)), t).unwrap();
    let batch = q.poll(t, &[b, c]).unwrap().batch.unwrap();
    assert_eq!(ids(&batch), vec![3, 4]);
}

#[test]
fn stale_or_foreign_batch_does_not_consume_current_group() {
    let t = Instant::now();
    let b = context(B);
    let mut a = queue();
    let mut foreign = queue();
    a.enqueue(intent(1, b, at(t, 100)), t).unwrap();
    foreign.enqueue(intent(1, b, at(t, 100)), t).unwrap();
    let old = a.poll(t, &[b]).unwrap().batch.unwrap();
    let other = foreign.poll(t, &[b]).unwrap().batch.unwrap();
    assert_eq!(
        a.take_batch(other, t, b).unwrap_err(),
        QueueError::InvalidBatch
    );
    assert_eq!(a.issued_count(), 1);
    assert_eq!(
        a.invalidate_target(B, t).unwrap(),
        vec![discarded(1, DiscardReason::ContextChanged)]
    );
    a.enqueue(intent(2, b, at(t, 100)), t).unwrap();
    let next = a.poll(t, &[b]).unwrap().batch.unwrap();
    assert_eq!(
        a.take_batch(old, t, b).unwrap_err(),
        QueueError::InvalidBatch
    );
    assert_eq!(a.take_batch(next, t, b).unwrap().unwrap()[0].original, 2);
    assert_eq!(foreign.stop(), vec![discarded(1, DiscardReason::Stopped)]);
}

#[test]
fn stop_and_clock_regression_account_issued_and_pending_once() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    for regression in [false, true] {
        let mut q = queue();
        q.enqueue(intent(1, b, at(t, 100)), at(t, 10)).unwrap();
        q.enqueue(intent(2, c, at(t, 100)), at(t, 10)).unwrap();
        let batch = q.poll(at(t, 10), &[b, c]).unwrap().batch.unwrap();
        let reason = if regression {
            DiscardReason::ClockRegression
        } else {
            DiscardReason::Stopped
        };
        let expected = vec![discarded(1, reason), discarded(2, reason)];
        if regression {
            assert_eq!(
                q.poll(t, &[b, c]).unwrap_err(),
                QueueError::ClockRegression(expected)
            );
        } else {
            assert_eq!(q.stop(), expected);
        }
        assert_eq!(
            q.take_batch(batch, at(t, 11), b).unwrap_err(),
            QueueError::Stopped
        );
        assert!(q.stop().is_empty());
        assert_eq!(q.issued_count() + q.pending_count(), 0);
    }
}

#[test]
fn poll_retires_changed_or_expired_issued_group_before_fresh_selection() {
    let t = Instant::now();
    let b = context(B);
    let c = context(C);
    for expire in [false, true] {
        let mut q = queue();
        q.enqueue(intent(1, b, at(t, 10)), t).unwrap();
        q.enqueue(intent(2, b, at(t, 20)), t).unwrap();
        q.enqueue(intent(3, c, at(t, 100)), t).unwrap();
        let old = q.poll(t, &[b, c]).unwrap().batch.unwrap();
        let now = if expire { at(t, 10) } else { t };
        let observations = if expire { vec![b, c] } else { vec![c] };
        let report = q.poll(now, &observations).unwrap();
        let reason = if expire {
            DiscardReason::Expired
        } else {
            DiscardReason::ContextChanged
        };
        assert_eq!(
            report.discarded,
            vec![discarded(1, reason), discarded(2, reason)]
        );
        let next = report.batch.unwrap();
        assert_eq!(
            q.take_batch(old, now, b).unwrap_err(),
            QueueError::InvalidBatch
        );
        assert_eq!(q.take_batch(next, now, c).unwrap().unwrap()[0].original, 3);
        assert_eq!(q.seen_count(), 3);
    }
}

#[test]
fn dropped_batch_releases_capacity_without_replaying_originals() {
    let t = Instant::now();
    let (b, c) = (context(B), context(C));
    let mut q = ReadAdmissionQueue::new(A, 3, 2, 8, 2).unwrap();
    for (id, ctx) in [(1, b), (2, b), (3, c)] {
        q.enqueue(intent(id, ctx, at(t, 100)), t).unwrap();
    }
    drop(q.poll(t, &[b, c]).unwrap().batch.unwrap());
    let poll = q.poll(t, &[b, c]).unwrap();
    assert_eq!(
        poll.discarded,
        vec![
            discarded(1, DiscardReason::Cancelled),
            discarded(2, DiscardReason::Cancelled)
        ]
    );
    let next = poll.batch.unwrap();
    assert_eq!(ids(&next), vec![3]);
    assert_eq!(q.take_batch(next, t, c).unwrap().unwrap().len(), 1);
    assert_eq!(
        q.enqueue(intent(1, b, at(t, 100)), t),
        Err(QueueError::Duplicate)
    );
    q.enqueue(intent(4, b, at(t, 100)), t).unwrap();
    assert!(q.poll(t, &[b, c]).unwrap().discarded.is_empty());
}

#[test]
fn dropped_batch_preserves_expiry_and_context_change_reasons() {
    let t = Instant::now();
    let b = context(B);
    for (now, observed, reason) in [
        (at(t, 10), vec![b], DiscardReason::Expired),
        (t, vec![], DiscardReason::ContextChanged),
    ] {
        let mut q = queue();
        q.enqueue(intent(1, b, at(t, 10)), t).unwrap();
        drop(q.poll(t, &[b]).unwrap().batch.unwrap());
        assert_eq!(
            q.poll(now, &observed).unwrap().discarded,
            vec![discarded(1, reason)]
        );
        assert!(q.stop().is_empty());
    }
}

#[test]
fn independent_maximum_queue_configuration_preserves_all_originals_and_capacity() {
    let now = Instant::now();
    let deadline = at(now, 1000);
    let contexts: Vec<_> = (2u8..=65).map(|n| context([n; 32])).collect();
    let mut q = ReadAdmissionQueue::new(A, 256, 4, 512, 4).unwrap();
    for round in 0..4u128 {
        for (index, ctx) in contexts.iter().enumerate() {
            q.enqueue(intent(round * 64 + index as u128 + 1, *ctx, deadline), now)
                .unwrap();
        }
    }
    assert_eq!(q.pending_count(), 256);
    assert_eq!(q.seen_count(), 256);
    let first = q.poll(now, &contexts).unwrap().batch.unwrap();
    assert_eq!(ids(&first), vec![1, 65, 129, 193]);
    assert_eq!(q.pending_count() + q.issued_count(), 256);
    assert_eq!(
        q.enqueue(intent(257, contexts[0], deadline), now),
        Err(QueueError::QueueFull)
    );
    let mut observed = std::collections::BTreeSet::new();
    for item in q.take_batch(first, now, contexts[0]).unwrap().unwrap() {
        assert!(observed.insert(item.original));
    }
    q.enqueue(intent(257, contexts[0], deadline), now).unwrap();
    for (index, ctx) in contexts.iter().enumerate().skip(1) {
        let result = q.poll(now, &contexts).unwrap();
        assert!(result.discarded.is_empty());
        let batch = result.batch.unwrap();
        assert_eq!(batch.context(), *ctx);
        assert_eq!(
            ids(&batch),
            (0..4u128)
                .map(|r| r * 64 + index as u128 + 1)
                .collect::<Vec<_>>()
        );
        for item in q.take_batch(batch, now, *ctx).unwrap().unwrap() {
            assert!(observed.insert(item.original));
        }
    }
    let last = q.poll(now, &contexts).unwrap().batch.unwrap();
    assert_eq!(ids(&last), vec![257]);
    for item in q.take_batch(last, now, contexts[0]).unwrap().unwrap() {
        assert!(observed.insert(item.original));
    }
    assert_eq!(observed, (1..=257).collect());
    assert_eq!(q.pending_count(), 0);
    assert_eq!(q.issued_count(), 0);
    assert_eq!(q.seen_count(), 257);
    assert!(q.poll(now, &contexts).unwrap().batch.is_none());
}

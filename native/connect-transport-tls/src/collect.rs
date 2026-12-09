use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Condvar, Mutex, PoisonError};
use std::thread::{self, Builder};

#[derive(Clone, Copy, Eq, PartialEq)]
enum LatchState {
    Waiting,
    Go,
    Cancel,
}

struct StartLatch {
    state: Mutex<LatchState>,
    changed: Condvar,
}

impl StartLatch {
    fn new() -> Self {
        Self {
            state: Mutex::new(LatchState::Waiting),
            changed: Condvar::new(),
        }
    }

    fn wait(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while *state == LatchState::Waiting {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *state == LatchState::Go
    }

    fn release(&self, next: LatchState) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *state = next;
        self.changed.notify_all();
    }
}

pub(super) fn collect<T: Sync, R: Send>(
    items: &[T],
    fetch: impl Fn(&T) -> Result<R, &'static str> + Sync,
) -> Result<Vec<Result<R, &'static str>>, &'static str> {
    if !(2..=4).contains(&items.len()) {
        return Err("collect requires 2..=4 items");
    }

    let latch = StartLatch::new();

    thread::scope(|scope| {
        let mut workers = Vec::with_capacity(items.len());

        for item in items {
            let start = &latch;
            let fetch_ref = &fetch;
            let spawned = Builder::new().spawn_scoped(scope, move || {
                if !start.wait() {
                    return None;
                }

                let result = match catch_unwind(AssertUnwindSafe(|| fetch_ref(item))) {
                    Ok(result) => result,
                    Err(_) => Err("callback panicked"),
                };
                Some(result)
            });

            match spawned {
                Ok(worker) => workers.push(worker),
                Err(_) => {
                    latch.release(LatchState::Cancel);
                    for worker in workers {
                        let _ = worker.join();
                    }
                    return Err("failed to spawn collector thread");
                }
            }
        }

        latch.release(LatchState::Go);

        let mut results = Vec::with_capacity(workers.len());
        for worker in workers {
            results.push(match worker.join() {
                Ok(Some(result)) => result,
                Ok(None) => Err("collection cancelled"),
                Err(_) => Err("collector thread panicked"),
            });
        }
        Ok(results)
    })
}

#[cfg(test)]
mod tests {
    use super::collect;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Barrier};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn rejects_out_of_bounds_without_fetching() {
        let calls = AtomicUsize::new(0);

        for len in [0, 1, 5] {
            let items = vec![0_u8; len];
            let result = collect(&items, |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), &'static str>(())
            });
            assert!(result.is_err());
        }

        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn callbacks_overlap_within_timeout() {
        let barrier = Barrier::new(4);
        let (tx, rx) = mpsc::channel();

        let worker = thread::spawn(move || {
            let items = [0_u8; 4];
            let result = collect(&items, |_| {
                barrier.wait();
                Ok::<(), &'static str>(())
            });
            let _ = tx.send(result);
        });

        let results = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("callbacks did not overlap")
            .expect("collection failed");

        assert_eq!(results.len(), 4);
        worker.join().unwrap();
    }

    #[test]
    fn preserves_order_and_partial_failures() {
        let items = ["a", "bb", "ccc", "dddd"];
        let results = collect(&items, |item| {
            if *item == "bb" {
                Err("missing")
            } else {
                if *item == "ccc" {
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(item.len())
            }
        })
        .unwrap();

        assert_eq!(results, vec![Ok(1), Err("missing"), Ok(3), Ok(4)]);
    }

    #[test]
    fn callback_panic_is_an_item_error() {
        let results = collect(&[1_u8, 2], |item| {
            if *item == 1 {
                panic!("test callback panic");
            }
            Ok::<_, &'static str>(*item)
        })
        .unwrap();

        assert_eq!(results, vec![Err("callback panicked"), Ok(2)]);
    }
}

//! Work that several threads do ahead of the one that needs its results, which
//! come in the order of the work.

use crate::R;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

struct Queue<I, T> {
    /// Work that nobody has begun, with its number.
    waiting: VecDeque<(usize, I)>,
    done: BTreeMap<usize, T>,
    /// Nobody needs more results, or a thread has panicked.
    closed: bool,
}

struct Shared<I, T> {
    queue: Mutex<Queue<I, T>>,
    changed: Condvar,
}

impl<I, T> Shared<I, T> {
    fn lock(&self) -> MutexGuard<'_, Queue<I, T>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, queue: MutexGuard<'a, Queue<I, T>>) -> MutexGuard<'a, Queue<I, T>> {
        self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner)
    }

    /// What a helper does until the queue is closed.
    fn help(&self, job: &impl Fn(I) -> T) {
        let _closing = Closing { shared: self, only_after_panic: true };
        let mut queue = self.lock();
        while !queue.closed {
            queue = match queue.waiting.pop_front() {
                Some(next) => self.run(queue, next, job),
                None => self.wait(queue),
            };
        }
    }

    fn run<'a>(&'a self, queue: MutexGuard<'a, Queue<I, T>>, next: (usize, I), job: &impl Fn(I) -> T) -> MutexGuard<'a, Queue<I, T>> {
        drop(queue);
        let result = job(next.1);
        let mut queue = self.lock();
        queue.done.insert(next.0, result);
        self.changed.notify_all();
        queue
    }

    /// The result with this number. The calling thread does work itself while
    /// there is some that nobody has begun.
    fn result(&self, number: usize, job: &impl Fn(I) -> T) -> T {
        let mut queue = self.lock();
        loop {
            if let Some(result) = queue.done.remove(&number) {
                return result;
            }
            queue = match queue.waiting.pop_front() {
                Some(next) => self.run(queue, next, job),
                None if queue.closed => panic!("a helper thread has panicked"),
                None => self.wait(queue),
            };
        }
    }
}

/// Closes the queue at the end, so that nobody waits for a thread that has
/// panicked, or for work that does not come any more.
struct Closing<'a, I, T> {
    shared: &'a Shared<I, T>,
    only_after_panic: bool,
}

impl<I, T> Drop for Closing<'_, I, T> {
    fn drop(&mut self) {
        if !self.only_after_panic || std::thread::panicking() {
            self.shared.lock().closed = true;
            self.shared.changed.notify_all();
        }
    }
}

/// How many threads can work at the same time.
pub fn processors() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// So many bytes can be in the pieces that are ahead of the results, or as many
/// as one piece has.
const AHEAD: usize = 1 << 20;

/// Do pieces of work on up to `workers` threads, the calling thread included.
/// `feed` hands them one after the other to the function it gets, and says how
/// many bytes each of them has. `sink` gets their results in the same order, on
/// the calling thread. Only a few pieces are ahead of it at any time, and only
/// one if they are large.
///
/// The first error of `sink` ends everything. An error of `feed` counts after
/// the results of all that it has handed over. The number of threads therefore
/// changes nothing but the time. A thread that cannot be started is not an
/// error: the others do its work.
pub fn in_order<I: Send, T: Send, F>(
    workers: usize,
    job: impl Fn(I) -> T + Sync,
    mut sink: impl FnMut(T) -> R<()>,
    feed: impl FnOnce(&mut dyn FnMut(I, usize) -> R<()>) -> R<F>,
) -> R<F> {
    let queue = Queue { waiting: VecDeque::new(), done: BTreeMap::new(), closed: false };
    let shared = Shared { queue: Mutex::new(queue), changed: Condvar::new() };
    let (shared, job) = (&shared, &job);
    std::thread::scope(|scope| {
        let _closing = Closing { shared, only_after_panic: false };
        let (mut pushed, mut taken, mut has_failed) = (0, 0, false);
        // The sizes of the pieces whose results have not been taken.
        let mut ahead = VecDeque::new();
        let fed = feed(&mut |input, bytes| {
            // Two more than are being worked on.
            while ahead.len() >= workers + 2 || !ahead.is_empty() && ahead.iter().sum::<usize>() + bytes > AHEAD {
                let result = shared.result(taken, job);
                taken += 1;
                ahead.pop_front();
                sink(result).inspect_err(|_| has_failed = true)?;
            }
            ahead.push_back(bytes);
            shared.lock().waiting.push_back((pushed, input));
            shared.changed.notify_all();
            pushed += 1;
            // One piece alone needs no helper.
            if pushed > 1 && pushed <= workers {
                // The stack size a main thread usually has.
                let helper = std::thread::Builder::new().stack_size(8 << 20);
                let _ = helper.spawn_scoped(scope, move || shared.help(job));
            }
            Ok(())
        });
        while taken < pushed && !has_failed {
            sink(shared.result(taken, job))?;
            taken += 1;
        }
        fed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PErr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn error(code: &str) -> PErr {
        PErr::new("io_error", code, String::new())
    }

    /// Hand over the numbers below `count`, and fail behind them if `fails`.
    /// Returns the results and the code of the error, if there is one.
    fn squares(workers: usize, count: usize, fails: bool, last: usize) -> (Vec<usize>, String) {
        let mut results = Vec::new();
        // The work takes longer for some numbers than for others.
        let job = |n: usize| (0..n * 7919 % 5000).fold(n * n, |a, b| std::hint::black_box(a ^ b) ^ b);
        let sink = |square| match results.len() == last {
            true => Err(error("sink")),
            false => Ok(results.push(square)),
        };
        let end = in_order(workers, job, sink, |push| {
            (0..count).try_for_each(|n| push(n, 1))?;
            if fails { Err(error("feed")) } else { Ok(()) }
        });
        (results, end.map_or_else(|e| e.code, |()| String::new()))
    }

    #[test]
    fn results_come_in_order_whatever_the_number_of_threads() {
        for workers in [1, 2, 3, 8] {
            for count in [0, 1, 2, 3, 50] {
                let expected: Vec<usize> = (0..count).map(|n| n * n).collect();
                assert_eq!(squares(workers, count, false, 99), (expected.clone(), String::new()));
                // An error of `feed` counts after all results, one of `sink` at once.
                assert_eq!(squares(workers, count, true, 99), (expected.clone(), "feed".to_string()));
                for last in [0, 1, 20].into_iter().filter(|&last| last < count) {
                    assert_eq!(squares(workers, count, true, last), (expected[..last].to_vec(), "sink".to_string()));
                }
            }
        }
    }

    #[test]
    fn only_a_few_pieces_are_ahead() {
        // Small pieces, some that fill the space together, and larger ones.
        for (bytes, most) in [(0, 6), (AHEAD / 6, 6), (AHEAD / 6 + 1, 5), (AHEAD / 2, 2), (AHEAD / 2 + 1, 1), (3 * AHEAD, 1)] {
            let (taken, ahead) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let sink = |_| {
                taken.fetch_add(1, Ordering::SeqCst);
                Ok(())
            };
            let end = in_order(4, |n: usize| n, sink, |push| {
                (0..200).try_for_each(|n| {
                    push(n, bytes)?;
                    ahead.fetch_max(n + 1 - taken.load(Ordering::SeqCst), Ordering::SeqCst);
                    Ok(())
                })
            });
            assert!(end.is_ok() && taken.into_inner() == 200);
            assert_eq!(ahead.into_inner(), most, "{bytes} bytes");
        }
        // Pieces of different sizes: together they never have more than the
        // limit, unless there is only one.
        let sizes: Vec<usize> = (0..200).map(|n| n * 7919 * 4099 % (AHEAD + AHEAD / 4)).collect();
        let taken = AtomicUsize::new(0);
        let sink = |_| {
            taken.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let end = in_order(4, |n: usize| n, sink, |push| {
            (0..200).try_for_each(|n| {
                push(n, sizes[n])?;
                let ahead = &sizes[taken.load(Ordering::SeqCst)..=n];
                assert!(ahead.len() == 1 || ahead.iter().sum::<usize>() <= AHEAD, "{ahead:?}");
                Ok(())
            })
        });
        assert!(end.is_ok());
    }

    #[test]
    fn a_panic_ends_the_work() {
        for workers in [1, 4] {
            for bad in [0, 5, 39] {
                let job = |n: usize| assert!(n != bad, "piece {n}");
                let run = || in_order(workers, job, |_| Ok(()), |push| (0..40).try_for_each(|n| push(n, 1)));
                assert!(std::panic::catch_unwind(run).is_err());
            }
        }
    }
}

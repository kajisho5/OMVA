//! Work that several threads do ahead of the one that needs its results, which
//! come in the order of the work.

use crate::R;
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{Scope, ScopedJoinHandle};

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

/// Threads that can be started beside the calling one. Works that go on at the
/// same time share them. Each one takes what is free, and gives it back at its
/// end.
pub struct Helpers {
    free: AtomicIsize,
    count: usize,
}

impl Helpers {
    pub fn new(count: usize) -> Helpers {
        Helpers { free: AtomicIsize::new(count as isize), count }
    }

    /// How many threads can be started now. Threads that end give themselves back,
    /// so whoever starts one after the other has to ask for the number first.
    pub fn free(&self) -> usize {
        self.free.load(Ordering::Relaxed).max(0) as usize
    }

    /// Starts a thread, if one is free and the system lets it start.
    pub fn start<'s, T: Send + 's>(
        &'s self,
        scope: &'s Scope<'s, '_>,
        work: impl FnOnce() -> T + Send + 's,
    ) -> Option<ScopedJoinHandle<'s, T>> {
        let was_free = self.free.fetch_sub(1, Ordering::Relaxed) > 0;
        let back = Back(self);
        if !was_free {
            return None;
        }
        // The stack size a main thread usually has, so that a helper can do
        // whatever the calling thread can.
        let builder = std::thread::Builder::new().stack_size(8 << 20);
        let work = move || {
            let _back = back;
            work()
        };
        builder.spawn_scoped(scope, work).ok()
    }

    /// Lets others use the calling thread while it only waits.
    pub fn while_waiting<T>(&self, wait: impl FnOnce() -> T) -> T {
        self.free.fetch_add(1, Ordering::Relaxed);
        let result = wait();
        self.free.fetch_sub(1, Ordering::Relaxed);
        result
    }
}

/// Gives a thread back at its end.
struct Back<'a>(&'a Helpers);

impl Drop for Back<'_> {
    fn drop(&mut self) {
        self.0.free.fetch_add(1, Ordering::Relaxed);
    }
}

/// So many bytes can be in the pieces that are ahead of the results, or as many
/// as one piece has.
const AHEAD: usize = 1 << 20;

/// Do pieces of work on the calling thread and on those that are free among
/// `helpers`. `feed` hands them one after the other to the first function it
/// gets, and says how many bytes each of them has. The second one says whether
/// other threads take part. `sink` gets the results in the same order, on the
/// calling thread. Only a few pieces are ahead of it at any time, and only one if
/// they are large or if no other thread helps.
///
/// The first error of `sink` ends everything. An error of `feed` counts after
/// the results of all that it has handed over. The number of threads therefore
/// changes nothing but the time. A thread that cannot be started is not an
/// error: the others do its work.
pub fn in_order<I: Send, T: Send, F>(
    helpers: &Helpers,
    job: impl Fn(I) -> T + Sync,
    mut sink: impl FnMut(T) -> R<()>,
    feed: impl FnOnce(&mut dyn FnMut(I, usize) -> R<()>, &dyn Fn() -> bool) -> R<F>,
) -> R<F> {
    let queue = Queue { waiting: VecDeque::new(), done: BTreeMap::new(), closed: false };
    let shared = Shared { queue: Mutex::new(queue), changed: Condvar::new() };
    let (shared, job) = (&shared, &job);
    std::thread::scope(|scope| {
        let _closing = Closing { shared, only_after_panic: false };
        let (mut pushed, mut taken, mut has_failed) = (0, 0, false);
        // The sizes of the pieces whose results have not been taken.
        let mut ahead = VecDeque::new();
        // The threads that work on the pieces.
        let threads = Cell::new(1);
        let mut push = |input, bytes| {
            // Two more than are being worked on, or none if no other thread helps.
            let is_shared = threads.get() > 1 || helpers.free() > 0;
            while ahead.len() >= (if is_shared { threads.get() + 2 } else { 1 }) || !ahead.is_empty() && ahead.iter().sum::<usize>() + bytes > AHEAD {
                let result = shared.result(taken, job);
                taken += 1;
                ahead.pop_front();
                sink(result).inspect_err(|_| has_failed = true)?;
            }
            ahead.push_back(bytes);
            shared.lock().waiting.push_back((pushed, input));
            shared.changed.notify_all();
            pushed += 1;
            // One piece alone needs no helper. Threads that wait for the results of others are
            // free for other work, but not for more pieces, which would wait as well.
            if pushed > 1 && threads.get() <= helpers.count && helpers.start(scope, move || shared.help(job)).is_some() {
                threads.set(threads.get() + 1);
            }
            Ok(())
        };
        let fed = feed(&mut push, &|| threads.get() > 1 || helpers.free() > 0);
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
    use std::sync::atomic::AtomicUsize;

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
        let end = in_order(&Helpers::new(workers - 1), job, sink, |push, _| {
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
    fn pieces_that_wait_for_others_do_not_bring_more_threads() {
        use std::sync::atomic::AtomicBool;
        let (helpers, taken, most) = (Helpers::new(3), AtomicUsize::new(0), AtomicUsize::new(0));
        let is_done: Vec<AtomicBool> = (0..200).map(|_| AtomicBool::new(false)).collect();
        // Each one needs the result of the one in front of it.
        let job = |n: usize| {
            if n > 0 {
                helpers.while_waiting(|| while !is_done[n - 1].load(Ordering::SeqCst) { std::thread::yield_now() });
            }
            std::thread::sleep(std::time::Duration::from_micros(50));
            is_done[n].store(true, Ordering::SeqCst);
        };
        let sink = |()| {
            taken.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let end = in_order(&helpers, job, sink, |push, _| {
            (0..200).try_for_each(|n| {
                most.fetch_max(n - taken.load(Ordering::SeqCst), Ordering::SeqCst);
                push(n, 0)
            })
        });
        assert!(end.is_ok() && taken.load(Ordering::SeqCst) == 200);
        assert!(most.load(Ordering::SeqCst) <= 6, "{most:?}");
    }

    #[test]
    fn only_a_few_pieces_are_ahead() {
        // Small pieces, some that fill the space together, and larger ones.
        // Nothing is ahead if no other thread can help.
        let sizes = [(0, 6), (AHEAD / 6, 6), (AHEAD / 6 + 1, 5), (AHEAD / 2, 2), (AHEAD / 2 + 1, 1), (3 * AHEAD, 1)];
        for (helpers, bytes, most) in sizes.map(|(bytes, most)| (3, bytes, most)).into_iter().chain([(0, 0, 1)]) {
            let (taken, ahead) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let sink = |_| {
                taken.fetch_add(1, Ordering::SeqCst);
                Ok(())
            };
            let end = in_order(&Helpers::new(helpers), |n: usize| n, sink, |push, _| {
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
        let end = in_order(&Helpers::new(3), |n: usize| n, sink, |push, _| {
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
                let helpers = Helpers::new(workers - 1);
                let run = || in_order(&helpers, job, |_| Ok(()), |push, _| (0..40).try_for_each(|n| push(n, 1)));
                assert!(std::panic::catch_unwind(run).is_err());
                assert_eq!(helpers.free.into_inner(), workers as isize - 1);
            }
        }
    }

    /// Several works at the same time never have more threads than there are, and
    /// one that ends leaves its threads to the others.
    #[test]
    fn works_share_the_helpers() {
        let helpers = Helpers::new(3);
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let job = |n: usize| {
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_micros(200));
            running.fetch_sub(1, Ordering::SeqCst);
            n
        };
        let work = |count: usize| {
            let (mut sum, mut was_shared) = (0, false);
            let sink = |n| Ok(sum += n);
            let end = in_order(&helpers, job, sink, |push, is_shared| {
                (0..count).try_for_each(|n| {
                    was_shared |= is_shared();
                    push(n, 1)
                })
            });
            assert!(end.is_ok() && sum == count * (count - 1) / 2);
            was_shared
        };
        std::thread::scope(|scope| {
            let short = helpers.start(scope, || work(10));
            assert!(work(400), "the other thread is free at the end");
            helpers.while_waiting(|| {
                assert!(short.is_some_and(|short| short.join().is_ok()));
                assert_eq!(helpers.free(), 4, "the waiting thread can be used as well");
            });
        });
        assert!((2..=4).contains(&most.into_inner()));
        assert_eq!(helpers.free.into_inner(), 3);
        assert!(!in_order(&Helpers::new(0), |n: usize| n, |_| Ok(()), |_, is_shared| Ok(is_shared())).ok().unwrap());
    }
}

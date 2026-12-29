//! The operating system as the game sees it: files, clocks and the process's
//! folder. On native these are std's own; in the browser, where std has no
//! filesystem and its clocks panic, they are a virtual filesystem (backed by
//! files fetched from the page's origin) and the browser's clocks, with the
//! same API so call sites read the same on both.
// The browser heap's per-thread caches (alloc.rs): the web build is on nightly.
#![cfg_attr(horizon_browser, feature(thread_local, stdarch_wasm_atomic_wait))]

#[cfg(horizon_browser)]
pub mod alloc;
pub mod env;
#[cfg(horizon_browser)]
pub mod fibers;
pub mod fs;
#[cfg(horizon_browser)]
pub mod helpers;
#[cfg(horizon_browser)]
pub mod net;
mod size_classes;
#[cfg(horizon_browser)]
pub mod web;
#[cfg(horizon_browser)]
pub mod workers;

/// Waits for `future`. On native, as long as it takes; on the web, where the
/// page's only thread can't wait for the browser, `None` unless the future is
/// ready on its first poll.
pub fn block_on<F: std::future::Future>(future: F) -> Option<F::Output> {
    #[cfg(not(horizon_browser))]
    {
        Some(pollster::block_on(future))
    }
    #[cfg(horizon_browser)]
    {
        use std::task::{Context, Poll, Waker};
        let mut future = std::pin::pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        }
    }
}

/// std's clocks on native; the browser's `performance.now()` and `Date.now()`
/// on the web, where `std::time::Instant::now()` panics.
pub mod time {
    pub use std::time::Duration;
    #[cfg(not(horizon_browser))]
    pub use std::time::{Instant, SystemTime, SystemTimeError, UNIX_EPOCH};
    #[cfg(horizon_browser)]
    pub use web_time::{Instant, SystemTime, SystemTimeError, UNIX_EPOCH};

    /// The same moment as std's `SystemTime`, for libraries that take std's
    /// (chrono): the identity on native.
    pub fn to_std(t: SystemTime) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + t.duration_since(UNIX_EPOCH).unwrap_or_default()
    }

    /// std's `SystemTime` (from chrono) as this clock's: the identity on native.
    pub fn from_std(t: std::time::SystemTime) -> SystemTime {
        #[cfg(not(horizon_browser))]
        {
            t
        }
        #[cfg(horizon_browser)]
        match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => UNIX_EPOCH + after,
            Err(before) => UNIX_EPOCH - before.duration(),
        }
    }
}

/// std's threads. On the page, scoped threads run one after another on the
/// caller's and sleeping on the page's thread returns at once (it may not
/// block). Other threads start as Web Workers ([`crate::workers`]), or, on a
/// page that can't share its memory, as green threads or not at all
/// ([`crate::fibers`]).
pub mod thread {
    pub use std::thread::*;

    #[cfg(horizon_browser)]
    pub use crate::workers::{
        Builder, JoinHandle, Thread, available_parallelism, park_timeout, sleep, spawn,
    };
    #[cfg(horizon_browser)]
    pub use sequential::{Scope, ScopedJoinHandle, scope};

    #[cfg(horizon_browser)]
    mod sequential {
        use std::marker::PhantomData;

        pub struct Scope<'scope, 'env: 'scope> {
            _scope: PhantomData<&'scope mut &'scope ()>,
            _env: PhantomData<&'env mut &'env ()>,
        }

        pub struct ScopedJoinHandle<'scope, T> {
            result: T,
            _scope: PhantomData<&'scope ()>,
        }

        impl<'scope, 'env> Scope<'scope, 'env> {
            /// Runs `f` now and keeps what it returns for `join`.
            pub fn spawn<F, T>(&'scope self, f: F) -> ScopedJoinHandle<'scope, T>
            where
                F: FnOnce() -> T + Send + 'scope,
                T: Send + 'scope,
            {
                ScopedJoinHandle {
                    result: f(),
                    _scope: PhantomData,
                }
            }
        }

        impl<T> ScopedJoinHandle<'_, T> {
            pub fn join(self) -> std::thread::Result<T> {
                Ok(self.result)
            }
            pub fn is_finished(&self) -> bool {
                true
            }
        }

        pub fn scope<'env, F, T>(f: F) -> T
        where
            F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T,
        {
            f(&Scope {
                _scope: PhantomData,
                _env: PhantomData,
            })
        }
    }
}

/// std's timed waits that read std's clock, which panics on the web: there
/// they time themselves with the browser's. Never on the page's own thread,
/// which may not wait: it only checks once.
pub mod sync {
    use crate::time::Duration;
    use std::sync::{
        Condvar, LockResult, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard,
        mpsc::{Receiver, RecvError, RecvTimeoutError},
    };

    /// `mutex.lock()`. The page's thread, which may not wait (the browser
    /// traps it), spins until the lock is free instead: use it for locks the
    /// page shares with workers, which hold them only briefly.
    pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> LockResult<MutexGuard<'_, T>> {
        #[cfg(horizon_browser)]
        if !crate::workers::in_worker() {
            loop {
                match mutex.try_lock() {
                    Ok(guard) => return Ok(guard),
                    Err(std::sync::TryLockError::Poisoned(e)) => return Err(e),
                    Err(std::sync::TryLockError::WouldBlock) => held(),
                }
            }
        }
        mutex.lock()
    }

    /// `lock.write()`, spinning on the page's thread as [`lock`] does.
    pub fn write<T: ?Sized>(lock: &RwLock<T>) -> LockResult<RwLockWriteGuard<'_, T>> {
        #[cfg(horizon_browser)]
        if !crate::workers::in_worker() {
            loop {
                match lock.try_write() {
                    Ok(guard) => return Ok(guard),
                    Err(std::sync::TryLockError::Poisoned(e)) => return Err(e),
                    Err(std::sync::TryLockError::WouldBlock) => held(),
                }
            }
        }
        lock.write()
    }

    /// `lock.read()`, spinning on the page's thread as [`lock`] does.
    pub fn read<T: ?Sized>(lock: &RwLock<T>) -> LockResult<RwLockReadGuard<'_, T>> {
        #[cfg(horizon_browser)]
        if !crate::workers::in_worker() {
            loop {
                match lock.try_read() {
                    Ok(guard) => return Ok(guard),
                    Err(std::sync::TryLockError::Poisoned(e)) => return Err(e),
                    Err(std::sync::TryLockError::WouldBlock) => held(),
                }
            }
        }
        lock.read()
    }

    /// A lock is held elsewhere, and this thread is the page's or a green
    /// thread's: let its holder go on.
    #[cfg(horizon_browser)]
    fn held() {
        if crate::fibers::in_fiber() {
            crate::fibers::pause(1.0);
        } else if crate::workers::shares_memory() {
            std::hint::spin_loop();
        } else {
            // Its holder is a green thread, which runs only once the page is
            // back in the browser: spinning would hold the page forever.
            panic!("a green thread waits while it holds a lock the page needs");
        }
    }

    /// `rx.recv()`.
    pub fn recv<T>(rx: &Receiver<T>) -> Result<T, RecvError> {
        #[cfg(horizon_browser)]
        while crate::fibers::in_fiber() {
            use std::sync::mpsc::TryRecvError;
            match rx.try_recv() {
                Ok(v) => return Ok(v),
                Err(TryRecvError::Disconnected) => return Err(RecvError),
                Err(TryRecvError::Empty) => crate::fibers::pause(4.0),
            }
        }
        rx.recv()
    }

    /// `condvar.wait(guard)` on `mutex`'s guard. It may return with nothing
    /// changed (as std's may): call it in a loop that looks.
    pub fn wait<'a, T>(
        mutex: &'a Mutex<T>,
        condvar: &Condvar,
        guard: MutexGuard<'a, T>,
    ) -> LockResult<MutexGuard<'a, T>> {
        #[cfg(horizon_browser)]
        if crate::fibers::in_fiber() {
            drop(guard);
            crate::fibers::pause(4.0);
            return lock(mutex);
        }
        let _ = mutex;
        condvar.wait(guard)
    }

    /// `rx.recv_timeout(timeout)`.
    pub fn recv_timeout<T>(rx: &Receiver<T>, timeout: Duration) -> Result<T, RecvTimeoutError> {
        #[cfg(not(horizon_browser))]
        {
            rx.recv_timeout(timeout)
        }
        #[cfg(horizon_browser)]
        {
            use std::sync::mpsc::TryRecvError;
            let deadline = crate::time::Instant::now() + timeout;
            loop {
                match rx.try_recv() {
                    Ok(v) => return Ok(v),
                    Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                    Err(TryRecvError::Empty) => {}
                }
                if !can_wait() || crate::time::Instant::now() >= deadline {
                    return Err(RecvTimeoutError::Timeout);
                }
                // A channel can't be waited on with a deadline here: look again shortly.
                if crate::fibers::in_fiber() {
                    crate::fibers::pause(1.0);
                } else {
                    crate::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    /// `rx.recv_timeout(timeout)` for a reply that a thread already running
    /// sends shortly. The page's thread, which may not wait, looks again
    /// until the deadline instead of giving up at once.
    pub fn recv_reply<T>(rx: &Receiver<T>, timeout: Duration) -> Result<T, RecvTimeoutError> {
        #[cfg(not(horizon_browser))]
        {
            rx.recv_timeout(timeout)
        }
        #[cfg(horizon_browser)]
        {
            // Without threads, whoever replies runs only once the page is back in the browser.
            if can_wait() || !crate::workers::shares_memory() {
                return recv_timeout(rx, timeout);
            }
            use std::sync::mpsc::TryRecvError;
            let deadline = crate::time::Instant::now() + timeout;
            loop {
                match rx.try_recv() {
                    Ok(v) => return Ok(v),
                    Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                    Err(TryRecvError::Empty) if crate::time::Instant::now() >= deadline => {
                        return Err(RecvTimeoutError::Timeout);
                    }
                    Err(TryRecvError::Empty) => std::hint::spin_loop(),
                }
            }
        }
    }

    /// `condvar.wait_while(guard, condition)` on `mutex`'s guard, without the
    /// poisoning.
    pub fn wait_while<'a, T, F>(
        mutex: &'a Mutex<T>,
        condvar: &Condvar,
        guard: MutexGuard<'a, T>,
        condition: F,
    ) -> MutexGuard<'a, T>
    where
        F: FnMut(&mut T) -> bool,
    {
        #[cfg(horizon_browser)]
        if crate::fibers::in_fiber() {
            let (mut guard, mut condition) = (guard, condition);
            while condition(&mut *guard) {
                guard = wait(mutex, condvar, guard).unwrap_or_else(|e| e.into_inner());
            }
            return guard;
        }
        let _ = mutex;
        condvar
            .wait_while(guard, condition)
            .unwrap_or_else(|e| e.into_inner())
    }

    /// `condvar.wait_timeout_while(guard, timeout, condition)` on `mutex`'s
    /// guard, without the poisoning: the guard, and whether it timed out.
    pub fn wait_timeout_while<'a, T, F>(
        mutex: &'a Mutex<T>,
        condvar: &Condvar,
        guard: MutexGuard<'a, T>,
        timeout: Duration,
        condition: F,
    ) -> (MutexGuard<'a, T>, bool)
    where
        F: FnMut(&mut T) -> bool,
    {
        #[cfg(not(horizon_browser))]
        {
            let _ = mutex;
            let (guard, result) = condvar
                .wait_timeout_while(guard, timeout, condition)
                .unwrap_or_else(|e| e.into_inner());
            (guard, result.timed_out())
        }
        #[cfg(horizon_browser)]
        {
            let (mut guard, mut condition) = (guard, condition);
            let deadline = crate::time::Instant::now() + timeout;
            while condition(&mut *guard) {
                let left = deadline.saturating_duration_since(crate::time::Instant::now());
                if !can_wait() || left.is_zero() {
                    return (guard, true);
                }
                if crate::fibers::in_fiber() {
                    drop(guard);
                    crate::fibers::pause((left.as_secs_f64() * 1000.0).clamp(1.0, 4.0));
                    guard = lock(mutex).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                // std's plain timed wait needs no clock.
                guard = condvar
                    .wait_timeout(guard, left)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            (guard, false)
        }
    }

    #[cfg(horizon_browser)]
    fn can_wait() -> bool {
        crate::workers::can_wait()
    }
}

/// The process. The page has one game and no process id: 1.
pub mod process {
    #[cfg(not(horizon_browser))]
    pub use std::process::id;

    #[cfg(horizon_browser)]
    pub fn id() -> u32 {
        1
    }
}

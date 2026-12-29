//! Threads on the page's shared-memory build (`+atomics`): each thread is a
//! Web Worker that instantiates the same module on the same memory, then runs
//! the closure it was handed. Workers always start from the page: a worker's
//! own JS stays busy running its thread, so it asks the page to start one.
//!
//! Where the page can't share its memory ([`shares_memory`]), a thread is a
//! green thread on the page's own or fails to start (fibers.rs).
//!
//! The page's thread itself may never wait (browsers trap
//! `memory.atomic.wait32` there): `sleep` returns at once, `join` on the page
//! spins instead of parking, and so do std's own locks (`horizon_page_spins`).

use std::{
    cell::Cell,
    io,
    num::NonZeroUsize,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};
use wasm_bindgen::prelude::*;

pub use std::thread::Result;

#[wasm_bindgen(inline_js = r#"
let pageModule, pageMemory;
function start(ptr, name, stack) {
    // The page names the script by this build's hashes (main.js), so a cache
    // can't hand a worker another build's glue.
    const worker = new Worker(new URL(globalThis.horizonWorkerScript ?? "worker.js", location.href), { type: "module", name });
    // A thread this worker starts: the page starts it. Its sockets live on
    // the page too (net.rs).
    worker.onmessage = ({ data }) =>
        data.socket ? globalThis.horizonSocket(data) : start(data.ptr, data.name, data.stack);
    worker.onerror = (e) => console.error(`Horizon: thread ${name} failed: ${e.message ?? e}`);
    worker.postMessage({ module: pageModule, memory: pageMemory, ptr, name, stack });
}
export function horizon_spawn_worker(module, memory, ptr, name, stack) {
    if (typeof window === "undefined") {
        self.postMessage({ ptr, name, stack });
    } else {
        pageModule = module;
        pageMemory = memory;
        start(ptr, name, stack);
    }
}
export function horizon_private() {
    return !!globalThis.horizonPrivate;
}
export function horizon_hardware_concurrency() {
    return navigator.hardwareConcurrency || 1;
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    fn horizon_spawn_worker(
        module: JsValue,
        memory: JsValue,
        ptr: u32,
        name: &str,
        stack: u32,
    ) -> std::result::Result<(), JsValue>;
    fn horizon_hardware_concurrency() -> u32;
    fn horizon_private() -> bool;
}

thread_local! {
    static IN_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Whether this code runs on a worker (true) or on the page's own thread.
pub fn in_worker() -> bool {
    IN_WORKER.with(Cell::get)
}

/// Whether the page shares its memory with its workers. False on a page that
/// isn't cross-origin isolated (`globalThis.horizonPrivate`, set by the page's
/// loader before the module loads): there each worker has a memory of its own
/// ([`crate::helpers`]) and no thread runs beside the page's.
pub fn shares_memory() -> bool {
    static PRIVATE: OnceLock<bool> = OnceLock::new();
    !*PRIVATE.get_or_init(horizon_private)
}

/// Whether this code may wait through horizon-os: on a worker or a green
/// thread, not on the page's own thread.
pub fn can_wait() -> bool {
    in_worker() || crate::fibers::in_fiber()
}

/// Whether a wait inside std must spin: on the page's thread, which may not
/// wait, while the lock's holder runs beside it on a worker. `web/patch_std.py`
/// has std ask before it waits. A page without shared memory has no such holder
/// (a green thread can't go on while the page spins), so the trap stays there.
#[unsafe(no_mangle)]
extern "C" fn horizon_page_spins() -> bool {
    // Not `shares_memory`: its `OnceLock` may be what waits.
    static SHARES: AtomicU8 = AtomicU8::new(0);
    if in_worker() {
        return false;
    }
    if SHARES.load(Ordering::Relaxed) == 0 {
        SHARES.store(1 + u8::from(!horizon_private()), Ordering::Relaxed);
    }
    SHARES.load(Ordering::Relaxed) == 2
}

/// Marks this worker, which has a memory of its own, as one that may wait.
pub(crate) fn enter_helper() {
    IN_WORKER.with(|w| w.set(true));
    crate::alloc::this_thread_may_wait();
}

type Main = Box<dyn FnOnce() + Send>;

/// Run by `worker.js` once the module is instantiated on the shared memory.
#[wasm_bindgen]
pub fn horizon_worker_entry(ptr: u32) {
    IN_WORKER.with(|w| w.set(true));
    crate::alloc::this_thread_may_wait();
    // SAFETY: `ptr` is the `Box<Main>` that `Builder::spawn` leaked for this worker.
    let main = unsafe { Box::from_raw(ptr as *mut Main) };
    main();
    // The worker closes once this returns: the blocks it kept go back to the heap.
    crate::alloc::release_thread_cache();
}

/// A spawned thread, usable before its worker has started (which needs the
/// page to get back to the browser first): an unpark sent early is kept and
/// delivered when it starts.
#[derive(Clone, Debug)]
pub struct Thread {
    started: Arc<Started>,
}

#[derive(Debug, Default)]
struct Started {
    thread: OnceLock<std::thread::Thread>,
    unparked: AtomicBool,
}

impl Thread {
    pub fn unpark(&self) {
        match self.started.thread.get() {
            Some(t) => t.unpark(),
            None => {
                self.started.unparked.store(true, Ordering::Release);
                // Started meanwhile: it may have missed the flag.
                if let Some(t) = self.started.thread.get() {
                    t.unpark();
                }
            }
        }
    }
    pub fn name(&self) -> Option<&str> {
        self.started.thread.get().and_then(|t| t.name())
    }
    /// std's id of the thread, once its worker has started (none before).
    pub fn id(&self) -> Option<std::thread::ThreadId> {
        self.started.thread.get().map(std::thread::Thread::id)
    }
}

struct Packet<T> {
    result: Mutex<Option<T>>,
    done: Condvar,
    thread: Thread,
}

pub struct JoinHandle<T> {
    packet: Arc<Packet<T>>,
}

impl<T> JoinHandle<T> {
    /// The thread's result. A thread that panicked aborted its worker, so this
    /// never returns `Err`; it waits forever for it instead.
    pub fn join(self) -> Result<T> {
        if in_worker() {
            let mut result = self.packet.result.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(r) = result.take() {
                    return Ok(r);
                }
                result = self
                    .packet
                    .done
                    .wait(result)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
        loop {
            if let Ok(mut result) = self.packet.result.try_lock()
                && let Some(r) = result.take()
            {
                return Ok(r);
            }
            if crate::fibers::in_fiber() {
                crate::fibers::pause(1.0);
            } else if !shares_memory() {
                // It runs only once the page is back in the browser.
                crate::web::console(1, "Horizon: the page can't wait for a green thread");
                return Err(Box::new("still running"));
            }
            std::hint::spin_loop();
        }
    }
    pub fn is_finished(&self) -> bool {
        self.packet
            .result
            .try_lock()
            .is_ok_and(|result| result.is_some())
    }
    pub fn thread(&self) -> &Thread {
        &self.packet.thread
    }
}

#[derive(Debug, Default)]
pub struct Builder {
    name: Option<String>,
    stack_size: Option<usize>,
}

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn name(mut self, name: String) -> Self {
        self.name = Some(name);
        self
    }
    pub fn stack_size(mut self, size: usize) -> Self {
        self.stack_size = Some(size);
        self
    }
    /// `std::thread::Builder::spawn_scoped`: the page's scopes run in sequence
    /// ([`crate::thread::scope`]), so `f` runs now.
    pub fn spawn_scoped<'scope, 'env, F, T>(
        self,
        scope: &'scope crate::thread::Scope<'scope, 'env>,
        f: F,
    ) -> io::Result<crate::thread::ScopedJoinHandle<'scope, T>>
    where
        F: FnOnce() -> T + Send + 'scope,
        T: Send + 'scope,
    {
        Ok(scope.spawn(f))
    }
    pub fn spawn<F, T>(self, f: F) -> io::Result<JoinHandle<T>>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let packet = Arc::new(Packet {
            result: Mutex::new(None),
            done: Condvar::new(),
            thread: Thread {
                started: Arc::default(),
            },
        });
        let theirs = packet.clone();
        let main: Main = Box::new(move || {
            let started = &theirs.thread.started;
            let _ = started.thread.set(std::thread::current());
            if started.unparked.load(Ordering::Acquire) {
                std::thread::current().unpark();
            }
            let r = f();
            *theirs.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            theirs.done.notify_all();
        });
        // std's default for a spawned thread.
        let stack = self.stack_size.unwrap_or(2 << 20);
        let name = self.name.as_deref().unwrap_or("thread");
        if !shares_memory() {
            if in_worker() {
                return Err(io::Error::other(format!(
                    "a helper starts no thread ({name})"
                )));
            }
            crate::fibers::spawn(name, stack, main)?;
            return Ok(JoinHandle { packet });
        }
        let ptr = Box::into_raw(Box::new(main));
        if let Err(e) = horizon_spawn_worker(
            wasm_bindgen::module(),
            wasm_bindgen::memory(),
            ptr as u32,
            name,
            stack as u32,
        ) {
            // SAFETY: the worker never started, so the box is still ours.
            drop(unsafe { Box::from_raw(ptr) });
            return Err(io::Error::other(format!("no worker for {name}: {e:?}")));
        }
        Ok(JoinHandle { packet })
    }
}

pub fn spawn<F, T>(f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let mut builder = Builder::new();
    if !shares_memory() {
        builder = builder.name(crate::fibers::UNNAMED.into());
    }
    builder.spawn(f).expect("failed to spawn thread")
}

/// std's on a worker, the page's timer on a green thread; at once on the page,
/// whose thread may not wait.
pub fn sleep(dur: std::time::Duration) {
    if in_worker() {
        std::thread::sleep(dur);
    } else if crate::fibers::in_fiber() {
        crate::fibers::sleep(dur);
    }
}

/// std's on a worker. A green thread looks again after `dur` (an unpark doesn't
/// cut its wait short, as std allows); the page's thread may not wait.
pub fn park_timeout(dur: std::time::Duration) {
    if in_worker() {
        std::thread::park_timeout(dur);
    } else {
        sleep(dur);
    }
}

/// The processor's cores as the browser tells them, whether or not threads can use them.
pub(crate) fn cores() -> usize {
    horizon_hardware_concurrency() as usize
}

/// The browser's `navigator.hardwareConcurrency` (std has no answer on the web),
/// or 1 where no thread runs beside the page's.
pub fn available_parallelism() -> io::Result<NonZeroUsize> {
    if !shares_memory() {
        return Ok(NonZeroUsize::MIN);
    }
    Ok(NonZeroUsize::new(horizon_hardware_concurrency() as usize).unwrap_or(NonZeroUsize::MIN))
}

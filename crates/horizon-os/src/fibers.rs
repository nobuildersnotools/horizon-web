//! Threads on a page that can't share its memory (one that isn't cross-origin
//! isolated: the single-file page opened from disk). A Web Worker can't reach
//! the page's memory there, so a thread that spends its time waiting (for a
//! socket, for the player) is a green thread on the page's own: it runs on a
//! stack of its own and gives the page back whenever it waits, through
//! WebAssembly stack switching (JSPI). Its wasm stack is suspended until a
//! timer or a socket's event resumes it. The page's thread itself never waits
//! for one: a green thread runs only once the page is back in the browser.
//!
//! Rust keeps part of each stack in linear memory (`__stack_pointer`, exported
//! by web/build.sh): each green thread gets its own region there, switched in
//! when it runs and out when it waits.
//!
//! Work that computes instead of waiting goes to [`crate::helpers`].

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io,
    time::Duration,
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
// The page's own stack pointer, kept whenever no green thread runs, and the
// green threads' while they wait.
let sp, base, entry;
const saved = new Map();
let running = 0;
// What each green thread is doing, for the console: globalThis.horizonFibers.
const fibers = (globalThis.horizonFibers = new Map());
// How to resume each that waits for something, not only for time.
const waiting = new Map();

// The glue wraps `horizon_fiber_suspend` in a JS function, which can't suspend
// wasm: it is replaced as the module is instantiated. Only on a page that has
// green threads; the others keep the browser's own functions.
function suspending(imports) {
    if (!globalThis.horizonPrivate || typeof WebAssembly.Suspending !== "function") return imports;
    const suspend_ = new WebAssembly.Suspending(suspend);
    for (const space of Object.values(imports ?? {})) {
        for (const name of Object.keys(space)) {
            if (name.startsWith("__wbg_horizon_fiber_suspend_")) space[name] = suspend_;
        }
    }
    return imports;
}
if (globalThis.horizonPrivate) {
    const instantiate = WebAssembly.instantiate;
    WebAssembly.instantiate = (module, imports) => instantiate(module, suspending(imports));
    const instantiateStreaming = WebAssembly.instantiateStreaming;
    if (instantiateStreaming) {
        WebAssembly.instantiateStreaming = (source, imports) => instantiateStreaming(source, suspending(imports));
    }
}

// A task after the browser's own work, without timers' 4 ms floor.
const channel = new MessageChannel();
const queued = [];
channel.port1.onmessage = () => queued.shift()();
function soon(f) {
    queued.push(f);
    channel.port2.postMessage(0);
}

async function suspend(ms, wakes) {
    const id = running;
    const fiber = fibers.get(id);
    fiber.waits += 1;
    fiber.waiting = ms;
    saved.set(id, sp.value);
    sp.value = base;
    running = 0;
    await new Promise((resolve) => {
        if (ms <= 0) return soon(resolve);
        const timer = setTimeout(resolve, ms);
        if (wakes) waiting.set(id, () => { clearTimeout(timer); soon(resolve); });
    });
    waiting.delete(id);
    sp.value = saved.get(id);
    saved.delete(id);
    running = id;
    fiber.waiting = null;
}

export function horizon_fiber_suspend(ms, wakes) {
    throw new Error("this browser can't switch WebAssembly stacks");
}

// Something a green thread may wait for happened: those that wait look again
// now. (A hidden page's timers run once a second at most; events don't wait.)
export function horizon_fiber_wake() {
    for (const [id, resume] of waiting) {
        waiting.delete(id);
        resume();
    }
}
// A helper's message came (helpers.rs).
globalThis.horizonFiberWake = horizon_fiber_wake;

export function horizon_fiber_supported() {
    return typeof WebAssembly.Suspending === "function" && typeof WebAssembly.promising === "function";
}

export function horizon_fiber_start(exports, id, top, name) {
    fibers.set(id, { name, waits: 0, waiting: null });
    sp ??= exports.__stack_pointer;
    entry ??= WebAssembly.promising(exports.horizon_fiber_entry);
    soon(() => {
        // Nothing of the page's runs now: its stack pointer is at rest.
        base = sp.value;
        sp.value = top;
        running = id;
        const ended = (e) => {
            sp.value = base;
            running = 0;
            fibers.delete(id);
            if (e === undefined) return;
            console.error(`Horizon: green thread ${name} failed: ${e?.stack ?? e}`);
            globalThis.horizonProgramFailed?.(`${name}: ${e}`);
        };
        // Its promise settles in a task of its own, when the page's stack is at rest.
        entry(id).then(() => ended(), ended);
        if (running === id) running = 0;
        sp.value = base;
    });
}
"#)]
extern "C" {
    fn horizon_fiber_supported() -> bool;
    fn horizon_fiber_start(exports: JsValue, id: u32, top: u32, name: &str);
    fn horizon_fiber_suspend(ms: f64, wakes: bool);
    fn horizon_fiber_wake();
}

pub(crate) type Main = Box<dyn FnOnce() + Send>;

/// A thread started without a name (a world's backup): whoever starts one so counts on it, and
/// panics when it fails.
pub(crate) const UNNAMED: &str = "unnamed thread";

/// The threads that run as green threads, by the start of their name: those
/// whose waits all go through horizon-os, which gives the page back. std's
/// own waits (`recv()`, `Condvar::wait`, `park`) can't: the browser traps
/// them on the page's thread. Other threads fail to start, as std's do, and
/// the game does their work on the page instead.
const GREEN: &[&str] = &[
    // The client's connection: its reader, its writer and its attempts to connect.
    "horizon-net",
    "horizon-connect",
    // The game's resources, read behind the loading screen, and read again
    // when the packs change.
    "resource-loader",
    "pack-reload",
    // What Create New World describes, when packs change it.
    "world-creation",
    "Worldgen loader",
    "horizon-advancements",
    // Decodes one sound at a time, on the page.
    "sound",
    "skin-download",
    // Encodes a screenshot or a world's icon.
    "Screenshot writer",
    // Written for the next start, which then skips the game's largest table.
    "block-facts-snapshot",
    // Each server's status in the multiplayer list.
    "horizon-ping",
    // What release a server speaks, asked while its login connects, and kept for the next join.
    "horizon-version-ping",
    "horizon-version-save",
    UNNAMED,
    // Carries what the world's server says, in a helper of its own.
    "horizon-server-bridge",
    // A mod's own connection, waiting only through horizon-os as they do.
    "mod-net",
];

/// The threads of a program in a helper of its own (`crate::helpers`), besides [`GREEN`]:
/// the world's server of single player, whose threads wait the same way.
const PROGRAM: &[&str] = &[
    "program",
    "Server thread",
    // What the server's own player says, and its answers.
    "horizon-local-conn",
    // The world shared: who joins, each of them, and the limit on their joining.
    "horizon-lan-accept",
    "horizon-lan-conn",
    "horizon-configuration-watch",
    // Opens the world while the server's own game is built, and what it reads.
    "World initialization",
    "Loot preload",
    "Server data preload",
    // Write the world's chunks, and its dragon fight.
    "horizon-region-writer",
    "horizon-fight-writer",
];

struct Fiber {
    main: Option<Main>,
    /// Its part of linear memory for Rust's stack.
    _stack: Vec<u128>,
}

thread_local! {
    static FIBERS: RefCell<BTreeMap<u32, Fiber>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u32> = const { Cell::new(1) };
    /// Green threads that returned: their stacks are freed by the next spawn,
    /// not while they still run on them.
    static DONE: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// The green thread running now, 0 on the page's own.
    static CURRENT: Cell<u32> = const { Cell::new(0) };
}

/// Whether this code runs on a green thread, which may wait through horizon-os.
pub fn in_fiber() -> bool {
    CURRENT.with(Cell::get) != 0
}

fn suspend(ms: f64, wakes: bool) {
    // The page and the other green threads run meanwhile, as themselves.
    let id = CURRENT.with(|c| c.replace(0));
    horizon_fiber_suspend(ms, wakes);
    CURRENT.with(|c| c.set(id));
}

/// Gives the page back for about `ms`, or until [`wake`]: for a caller that
/// looks again whether what it waits for has come. On a green thread only.
pub fn pause(ms: f64) {
    suspend(ms, true);
}

/// Has the green threads that wait look again now.
pub fn wake() {
    horizon_fiber_wake();
}

/// Lets the page and the other green threads run a while; at once elsewhere.
pub fn yield_now() {
    if in_fiber() {
        suspend(0.0, false);
    }
}

pub(crate) fn sleep(dur: Duration) {
    suspend(dur.as_secs_f64() * 1000.0, false);
}

/// Run by the page's scheduler, on the green thread's own stack.
#[wasm_bindgen]
pub fn horizon_fiber_entry(id: u32) {
    CURRENT.with(|c| c.set(id));
    let main = FIBERS.with(|f| f.borrow_mut().get_mut(&id).and_then(|f| f.main.take()));
    if let Some(main) = main {
        main();
    }
    CURRENT.with(|c| c.set(0));
    DONE.with(|d| d.borrow_mut().push(id));
}

/// Starts `main` as a green thread, if `name` is one that can be.
pub(crate) fn spawn(name: &str, stack: usize, main: Main) -> io::Result<()> {
    let starts = |names: &[&str]| names.iter().any(|green| name.starts_with(green));
    if !starts(GREEN) && !(crate::helpers::in_program() && starts(PROGRAM)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("this page has no thread for {name}: it can't share memory"),
        ));
    }
    if !horizon_fiber_supported() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("no thread for {name}: this browser can't switch WebAssembly stacks (JSPI)"),
        ));
    }
    for id in DONE.with(|d| std::mem::take(&mut *d.borrow_mut())) {
        FIBERS.with(|f| f.borrow_mut().remove(&id));
    }
    // Twice std's default for a spawned thread: nothing guards its end.
    let size = stack.max(4 << 20);
    let stack = vec![0u128; size / 16];
    // Rust's stack grows down from the end, 16-byte aligned.
    let top = stack.as_ptr_range().end as u32;
    let id = NEXT.with(|n| n.replace(n.get() + 1));
    let fiber = Fiber {
        main: Some(main),
        _stack: stack,
    };
    FIBERS.with(|f| f.borrow_mut().insert(id, fiber));
    horizon_fiber_start(wasm_bindgen::exports(), id, top, name);
    Ok(())
}

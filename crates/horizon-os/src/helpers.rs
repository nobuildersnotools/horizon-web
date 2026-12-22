//! Helpers: workers with a memory of their own, for a page that can't share
//! its memory ([`crate::workers::shares_memory`]). Each runs this same module
//! as a second, separate program: it is handed files and a setup once, builds
//! what it needs from them, then answers jobs. A job and its answer are flat
//! bytes, moved between the page and the helper, not shared.
//!
//! The page starts one with [`Helper::start`] and looks for its answers with
//! [`Helper::take`]. What a helper does is registered by `main` with
//! [`on_start`], before the page or a helper runs anything.
//!
//! A helper can also run a program that never ends by itself
//! ([`Helper::start_program`], [`on_program`]): the world's server of single
//! player. Its threads are green threads of its worker (fibers.rs), it and the
//! page send each other messages when they like ([`post`], [`received`]), and
//! what it writes to its files goes to the page, which keeps them.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    io,
    sync::Mutex,
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const helpers = new Map();
let next = 1;
export function horizon_helper_start(module, name, setup, files, root, prefixes, except, program) {
    const id = next++;
    // The page's held resources under these folders, copied: the helper reads
    // them once, and drops them. In one buffer: thousands of small ones took
    // the page's thread a tenth of a second to hand over.
    const all = files.map(([path, bytes]) => [path, bytes, bytes.length]);
    for (const [path, { bytes, size }] of globalThis.horizonHeld ?? []) {
        if (prefixes.some((p) => path.startsWith(p)) && !except.some((p) => path.startsWith(p))) {
            // A saved file goes by its whole path, a resource by the one in its folder.
            all.push([path.startsWith("/") ? path : `${root}/${path}`, bytes, size]);
        }
    }
    const held = new Uint8Array(all.reduce((sum, [, bytes]) => sum + bytes.length, 0));
    let at = 0;
    const index = all.map(([path, bytes, size]) => {
        held.set(bytes, at);
        at += bytes.length;
        return [path, bytes.length, size];
    });
    const inbox = [];
    const worker = new Worker(globalThis.horizonHelperScript, { name });
    worker.onmessage = ({ data }) => {
        // Files the program wrote: the page's to keep (main.js).
        if (data.saved) return globalThis.horizonProgramSaved?.(data.saved);
        // What it asks of its sockets, which the page has (net.rs).
        if (data.socket) return globalThis.horizonProgramSocket(worker, data);
        if (Array.isArray(data)) inbox.push(...data);
        else inbox.push(data);
        globalThis.horizonFiberWake?.();
    };
    worker.onerror = (e) => inbox.push({ failed: String(e.message ?? e) });
    helpers.set(id, { worker, inbox });
    worker.postMessage({ module, name, setup, held, index, program, glue: globalThis.horizonHelperGlue,
        helper: globalThis.horizonHelperText },
        [setup.buffer, held.buffer]);
    return id;
}
export function horizon_helper_send(id, jobs) {
    // A copy outside the module's memory, which can't be moved.
    const copy = jobs.slice();
    helpers.get(id).worker.postMessage(copy, [copy.buffer]);
}
export function horizon_helper_take(id) {
    return helpers.get(id).inbox.shift();
}
export function horizon_helper_stop(id) {
    const { worker } = helpers.get(id);
    worker.terminate();
    globalThis.horizonProgramSocketsEnd?.(worker);
    helpers.delete(id);
}
export function horizon_helper_can_start() {
    return !!globalThis.horizonHelperScript;
}
export function horizon_program_post(bytes) {
    const copy = bytes.slice();
    self.postMessage([copy], [copy.buffer]);
}
export function horizon_program_save() {
    globalThis.horizonProgramSave?.();
}
"#)]
extern "C" {
    fn horizon_helper_start(
        module: JsValue,
        name: &str,
        setup: js_sys::Uint8Array,
        files: &js_sys::Array,
        root: &str,
        prefixes: &js_sys::Array,
        except: &js_sys::Array,
        program: bool,
    ) -> u32;
    fn horizon_helper_send(id: u32, jobs: &[u8]);
    fn horizon_helper_take(id: u32) -> JsValue;
    fn horizon_helper_stop(id: u32);
    fn horizon_helper_can_start() -> bool;
    fn horizon_program_post(bytes: &[u8]);
    fn horizon_program_save();
}

/// Answers a helper's jobs.
pub type Answer = Box<dyn FnMut(&[u8]) -> Vec<u8>>;
/// Builds what a helper named so needs from its setup, or says why it can't.
pub type Start = fn(name: &str, setup: &[u8]) -> Result<Answer, String>;

static START: Mutex<Option<Start>> = Mutex::new(None);

/// What a helper runs. Called from `main`, in the page and in each helper.
pub fn on_start(start: Start) {
    *START.lock().unwrap_or_else(|e| e.into_inner()) = Some(start);
}

/// Runs the program named so with its setup, on a green thread of its helper.
pub type Program = fn(name: &str, setup: Vec<u8>);

static PROGRAM: Mutex<Option<Program>> = Mutex::new(None);

/// What a helper started with [`Helper::start_program`] runs. Called from `main`.
pub fn on_program(program: Program) {
    *PROGRAM.lock().unwrap_or_else(|e| e.into_inner()) = Some(program);
}

thread_local! {
    static IS_PROGRAM: Cell<bool> = const { Cell::new(false) };
    static RECEIVED: RefCell<VecDeque<Vec<u8>>> = const { RefCell::new(VecDeque::new()) };
}

/// Whether this code runs in a program's helper: no page, no window, and green threads.
pub fn in_program() -> bool {
    IS_PROGRAM.with(Cell::get)
}

/// In a program: sends the page a message ([`Event::Answer`] there).
pub fn post(bytes: &[u8]) {
    horizon_program_post(bytes);
}

/// In a program: the next message the page sent, if one came.
pub fn received() -> Option<Vec<u8>> {
    RECEIVED.with(|r| r.borrow_mut().pop_front())
}

/// In a program: hands the page the files written so far now, before the next [`post`],
/// instead of within two seconds.
pub fn save_files() {
    horizon_program_save();
}

/// How many cores the machine has, to tell how many helpers it can keep busy.
pub fn cores() -> usize {
    crate::workers::cores()
}

/// Whether this page can start helpers: it has their script, and no shared memory.
pub fn available() -> bool {
    !crate::workers::shares_memory() && !crate::workers::in_worker() && horizon_helper_can_start()
}

/// What a helper sent.
pub enum Event {
    /// It built what it needs: its memory's size, in bytes.
    Ready(u64),
    /// It answered a job, in the order they were sent.
    Answer(Vec<u8>),
    /// It stopped, and answers nothing more.
    Failed(String),
}

/// Jobs to send at once: a message costs the page about as much as a job.
#[derive(Default)]
pub struct Jobs(Vec<u8>);

impl Jobs {
    /// Adds the job `write` appends.
    pub fn push(&mut self, write: impl FnOnce(&mut Vec<u8>)) {
        // Each after its length, which helper.js cuts them by.
        let start = self.0.len();
        self.0.extend([0; 4]);
        write(&mut self.0);
        let len = (self.0.len() - start - 4) as u32;
        self.0[start..start + 4].copy_from_slice(&len.to_le_bytes());
    }

    /// Forgets them, and keeps their room.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// A running helper; dropping it ends its worker.
pub struct Helper {
    id: u32,
}

impl Helper {
    /// Starts a helper with `setup`, the `files` (path and bytes), and the
    /// page's resources whose path in their folder starts with one of
    /// `prefixes` and none of `except`.
    pub fn start(
        name: &str,
        setup: &[u8],
        files: &[(String, Vec<u8>)],
        prefixes: &[&str],
        except: &[&str],
    ) -> io::Result<Self> {
        Self::open(name, setup, files, prefixes, except, false)
    }

    /// Starts a helper that runs a program ([`on_program`]). Files are as for [`Helper::start`],
    /// and a saved file the page holds goes by its whole path in `prefixes`. It keeps them all.
    pub fn start_program(
        name: &str,
        setup: &[u8],
        files: &[(String, Vec<u8>)],
        prefixes: &[&str],
        except: &[&str],
    ) -> io::Result<Self> {
        Self::open(name, setup, files, prefixes, except, true)
    }

    fn open(
        name: &str,
        setup: &[u8],
        files: &[(String, Vec<u8>)],
        prefixes: &[&str],
        except: &[&str],
        program: bool,
    ) -> io::Result<Self> {
        if !available() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let list = js_sys::Array::new();
        for (path, bytes) in files {
            list.push(&js_sys::Array::of2(
                &JsValue::from_str(path),
                &js_sys::Uint8Array::from(&bytes[..]),
            ));
        }
        let strings = |list: &[&str]| -> js_sys::Array {
            list.iter().map(|p| JsValue::from_str(p)).collect()
        };
        let id = horizon_helper_start(
            wasm_bindgen::module(),
            name,
            js_sys::Uint8Array::from(setup),
            &list,
            &crate::fs::held_root(),
            &strings(prefixes),
            &strings(except),
            program,
        );
        Ok(Self { id })
    }

    /// Hands it jobs ([`Jobs`]), which it answers in order, after those sent before.
    pub fn send(&self, jobs: &Jobs) {
        if !jobs.0.is_empty() {
            horizon_helper_send(self.id, &jobs.0);
        }
    }

    /// The next thing it sent, if anything came.
    pub fn take(&self) -> Option<Event> {
        let data = horizon_helper_take(self.id);
        if data.is_undefined() {
            return None;
        }
        if let Some(bytes) = data.dyn_ref::<js_sys::Uint8Array>() {
            return Some(Event::Answer(bytes.to_vec()));
        }
        let field = |name: &str| js_sys::Reflect::get(&data, &JsValue::from_str(name)).ok();
        if let Some(memory) = field("ready").and_then(|v| v.as_f64()) {
            return Some(Event::Ready(memory as u64));
        }
        let why = field("failed").and_then(|v| v.as_string());
        Some(Event::Failed(
            why.unwrap_or_else(|| "it sent nonsense".into()),
        ))
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        horizon_helper_stop(self.id);
    }
}

thread_local! {
    static ANSWER: RefCell<Option<Answer>> = const { RefCell::new(None) };
}

/// Run by web/helper.js in a helper, once the module is up and its files are held.
#[wasm_bindgen]
pub fn horizon_helper_begin(name: &str, setup: &[u8]) -> Result<(), JsValue> {
    crate::workers::enter_helper();
    crate::web::report_panics();
    let start = START.lock().unwrap_or_else(|e| e.into_inner()).take();
    let start = start.ok_or_else(|| JsValue::from_str("this build has no helper"))?;
    let answer = start(name, setup).map_err(|e| JsValue::from_str(&e))?;
    ANSWER.with(|a| *a.borrow_mut() = Some(answer));
    Ok(())
}

/// Run by web/helper.js in a program's helper, once the module is up and its files are held.
#[wasm_bindgen]
pub fn horizon_program_begin(name: String, setup: Vec<u8>) -> Result<(), JsValue> {
    IS_PROGRAM.with(|p| p.set(true));
    crate::web::report_panics();
    crate::net::install();
    let program = *PROGRAM.lock().unwrap_or_else(|e| e.into_inner());
    let program = program.ok_or_else(|| JsValue::from_str("this build has no such program"))?;
    // The stack its server's nested functions may need, as the shared build gives them.
    crate::fibers::spawn("program", 64 << 20, Box::new(move || program(&name, setup)))
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Run by web/helper.js in a program's helper for each message of the page's.
#[wasm_bindgen]
pub fn horizon_program_message(message: Vec<u8>) {
    RECEIVED.with(|r| r.borrow_mut().push_back(message));
    crate::fibers::wake();
}

/// Run by web/helper.js for each job.
#[wasm_bindgen]
pub fn horizon_helper_answer(job: &[u8]) -> Vec<u8> {
    ANSWER.with(|a| match &mut *a.borrow_mut() {
        Some(answer) => answer(job),
        None => Vec::new(),
    })
}

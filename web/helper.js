// A worker with a memory of its own (horizon-os's `helpers`), for a page that
// can't share its memory: a second instance of the game's module, which builds
// what it needs from the files the page handed it, then answers jobs.
// A classic script: browsers refuse module workers to a page opened from disk.
let glue = null;
const early = [];

async function begin({ module, name, setup, held: files, index, glue: source }) {
    // Before the glue loads: its snippets ask (fibers.rs, workers.rs, fs.rs).
    globalThis.horizonPrivate = true;
    const held = new Map();
    let at = 0;
    for (const [path, length, size] of index) {
        held.set(path, { bytes: files.subarray(at, at + length), size });
        at += length;
    }
    globalThis.horizonHeld = held;
    // The glue's text when the page holds it, else its address.
    const url = source.text === undefined ? source.url
        : URL.createObjectURL(new Blob([source.text], { type: "text/javascript" }));
    const loaded = await import(url);
    const wasm = await loaded.default({ module_or_path: module });
    loaded.horizon_install_held();
    loaded.horizon_helper_begin(name, setup);
    // Read and built: what the helper keeps is in its own memory.
    globalThis.horizonHeld = null;
    held.clear();
    loaded.horizon_drop_held();
    glue = loaded;
    self.postMessage({ ready: (wasm.memory ?? loaded.horizon_memory()).buffer.byteLength });
    for (const jobs of early.splice(0)) answer(jobs);
}

// Each job after its length. The answers go back a few milliseconds' worth at
// a time: a message each cost the page more, all at once kept it waiting.
function answer(jobs) {
    const lengths = new DataView(jobs.buffer, jobs.byteOffset, jobs.byteLength);
    let answers = [];
    let since = performance.now();
    const post = () => {
        if (answers.length) self.postMessage(answers, answers.map((bytes) => bytes.buffer));
        answers = [];
        since = performance.now();
    };
    for (let at = 0; at < jobs.length; ) {
        const length = lengths.getUint32(at, true);
        // Out of the module's memory already: moved, not copied again.
        answers.push(glue.horizon_helper_answer(jobs.subarray(at + 4, at + 4 + length)));
        at += 4 + length;
        if (performance.now() - since >= 3) post();
    }
    post();
}

self.onmessage = ({ data }) => {
    if (data instanceof Uint8Array) {
        if (glue) answer(data);
        else early.push(data);
        return;
    }
    begin(data).catch((e) => {
        self.postMessage({ failed: String(e?.stack ?? e) });
        self.close();
    });
};

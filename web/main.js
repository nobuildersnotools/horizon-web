// Loads the game, installs the prepared resources and the player's saved
// files in its virtual filesystem, then starts it and keeps saving the
// player's files in the browser's storage (OPFS). A service worker (sw.js)
// keeps the large files for later visits.
import "./audio.js"; // before the game's glue, which keeps the AudioContext it finds

const ROOT = ".local/horizon-client/26.4.1";
const status = document.getElementById("status");

// Whether this browser can draw the game; says why not on the page.
async function webgpu() {
    if (!navigator.gpu) {
        status.textContent = `Horizon needs WebGPU, which this browser doesn't offer.`;
        return false;
    }
    if (!(await navigator.gpu.requestAdapter().catch(() => null))) {
        status.textContent = "Horizon needs WebGPU, and this browser offers it but found no GPU to use " +
            `(it may be switched off, or the graphics driver not supported).`;
        return false;
    }
    return true;
}

// Starts the service worker and, on a first visit, waits briefly for it to
// take over the page, so the large files it fetches are kept.
// A host that sends no isolation headers (a static host) gets them from the
// service worker: once it is active, a reload through it makes the page
// isolated. That also covers a first install slower than the wait and a hard
// reload, which skips the worker (it never takes over that page).
async function cacheWorker() {
    const workers = navigator.serviceWorker;
    if (!workers) return;
    const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
    let active = false;
    try {
        await workers.register("sw.js");
        if (!workers.controller) {
            await Promise.race([
                new Promise((resolve) => workers.addEventListener("controllerchange", resolve, { once: true })),
                wait(3000),
            ]);
        }
        active = !!workers.controller ||
            (!window.crossOriginIsolated && !!(await Promise.race([workers.ready, wait(30000)]))?.active);
    } catch (e) {
        console.warn(`Horizon: no service worker, files won't be kept for later visits: ${e}`);
        return;
    }
    if (!window.crossOriginIsolated && active && !sessionStorage.getItem("horizon-isolating")) {
        sessionStorage.setItem("horizon-isolating", "1");
        location.reload();
        await new Promise(() => {});
    }
    sessionStorage.removeItem("horizon-isolating");
}

// The large files' and the page's scripts' addresses with their content hash
// (build.json), which the service worker keeps them by. Every file that must
// match the WebAssembly is asked for by its hash, so a browser or CDN cache
// that kept an older one (only the wasm's address changed) can't pair it with
// this build's module.
async function versioned() {
    const files = await fetch("build.json", { cache: "no-store" })
        .then((r) => (r.ok ? r.json() : {}))
        .catch(() => ({}));
    const at = (path) => (files[path] ? `${path}?v=${files[path]}` : path);
    // The workers load the same glue as the page (horizon-os's workers.rs).
    const glue = files["pkg/horizon-client.js"];
    globalThis.horizonWorkerScript = glue ? `worker.js?v=${files["worker.js"] ?? ""}&glue=${glue}` : "worker.js";
    return { wasm: at("pkg/horizon-client_bg.wasm"), boot: at("fs/boot.tar.gz"), glue: `./${at("pkg/horizon-client.js")}`,
        manifest: at("fs/manifest.txt") };
}

async function download(url, label) {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`${url}: ${response.status} ${response.statusText}`);
    const total = Number(response.headers.get("Content-Length")) || 0;
    let received = 0;
    const counted = response.body.pipeThrough(new TransformStream({
        transform(chunk, controller) {
            received += chunk.length;
            if (total) status.textContent = `${label} ${Math.round((received / total) * 100)}%`;
            controller.enqueue(chunk);
        },
    }));
    return counted;
}

// The player's files (options, saves) live under this folder of the
// origin's private file system, laid out as in the virtual filesystem. Where
// that is refused, in IndexedDB instead, one record per path.
async function savedRoot() {
    try {
        return await (await navigator.storage.getDirectory()).getDirectoryHandle("horizon", { create: true });
    } catch (e) {
        try {
            return await idbOpen();
        } catch (e2) {
            console.warn(`Horizon: no browser storage, nothing will be saved: ${e}; ${e2}`);
            return null;
        }
    }
}

function idbRequest(request) {
    return new Promise((resolve, reject) => {
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
}

function idbOpen() {
    const request = indexedDB.open("horizon", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("files");
    return idbRequest(request);
}

// A path's record: { data, modified } for a file, { data: null } for a folder.
// On a page without shared memory the page holds the worlds itself, outside the
// module's memory, for the server's worker and to list them (hold).
async function idbLoad(glue, db) {
    const files = db.transaction("files").objectStore("files");
    const [paths, records] = await Promise.all([idbRequest(files.getAllKeys()), idbRequest(files.getAll())]);
    // In key order: a folder before what it holds.
    paths.forEach((path, i) => {
        const { data, modified } = records[i];
        if (data && holds(path)) hold(glue, path, data, modified);
        else if (data) glue.horizon_install_saved_file(path, data, modified);
        else glue.horizon_install_saved_dir(path);
    });
    return records.filter((r) => r.data).length;
}

// Whether a saved file stays in the page's own memory: a world's.
const holds = (path) => !!globalThis.horizonPrivate && path.startsWith("/saves/");
function hold(glue, path, data, modified) {
    globalThis.horizonHeld.set(path, { bytes: data, size: data.length });
    glue.horizon_put_held(path, data.length, modified);
}

async function idbApply(db, path, kind, data) {
    const transaction = db.transaction("files", "readwrite");
    const files = transaction.objectStore("files");
    if (kind !== "dir") files.delete(IDBKeyRange.bound(`${path}/`, `${path}/\uffff`));
    if (kind === "gone") files.delete(path);
    else files.put(kind === "file" ? { data, modified: Date.now() } : { data: null }, path);
    await new Promise((resolve, reject) => {
        transaction.oncomplete = resolve;
        transaction.onerror = transaction.onabort = () => reject(transaction.error);
    });
}

async function loadSaved(glue, dir, path) {
    if (dir instanceof IDBDatabase) return idbLoad(glue, dir);
    let files = 0;
    for await (const [name, handle] of dir.entries()) {
        const at = `${path}/${name}`;
        if (handle.kind === "directory") {
            glue.horizon_install_saved_dir(at);
            files += await loadSaved(glue, handle, at);
        } else {
            const file = await handle.getFile();
            const data = new Uint8Array(await file.arrayBuffer());
            if (holds(at)) hold(glue, at, data, file.lastModified);
            else glue.horizon_install_saved_file(at, data, file.lastModified);
            files += 1;
        }
    }
    return files;
}

// The folder holding `parts`, made when `create`; null when it's missing.
async function folder(root, parts, create) {
    let dir = root;
    for (const part of parts) {
        try {
            dir = await dir.getDirectoryHandle(part, { create });
        } catch (e) {
            if (create && e.name === "TypeMismatchError") {
                // A file where a folder goes now.
                await dir.removeEntry(part);
                dir = await dir.getDirectoryHandle(part, { create });
            } else if (e.name === "NotFoundError") {
                return null;
            } else {
                throw e;
            }
        }
    }
    return dir;
}

// The files the world's server wrote in its worker (helper.js): held here at
// once, so the world is as it left it when it opens again, then stored.
function programSaves(glue, root) {
    globalThis.horizonProgramSaved = (changes) => {
        for (const [path, kind, data] of changes) {
            if (kind === "file") hold(glue, path, data, Date.now());
            else glue.horizon_put_change(path, kind);
        }
        if (!root) return;
        written.push(...changes);
        saveChanges(glue, root);
    };
}

async function apply(root, path, kind, data) {
    if (root instanceof IDBDatabase) return idbApply(root, path, kind, data);
    const parts = path.split("/").filter(Boolean);
    if (kind === "gone") {
        const dir = await folder(root, parts.slice(0, -1), false);
        await dir?.removeEntry(parts.at(-1), { recursive: true }).catch((e) => {
            if (e.name !== "NotFoundError") throw e;
        });
    } else if (kind === "file") {
        const dir = await folder(root, parts.slice(0, -1), true);
        const name = parts.at(-1);
        let handle;
        try {
            handle = await dir.getFileHandle(name, { create: true });
        } catch (e) {
            if (e.name !== "TypeMismatchError") throw e;
            // A folder where a file goes now.
            await dir.removeEntry(name, { recursive: true });
            handle = await dir.getFileHandle(name, { create: true });
        }
        // Written to a scratch file and swapped in on close: never half a file.
        const writable = await handle.createWritable();
        await writable.write(data);
        await writable.close();
    } else {
        if (kind === "cleardir") {
            const dir = await folder(root, parts.slice(0, -1), false);
            await dir?.removeEntry(parts.at(-1), { recursive: true }).catch(() => {});
        }
        await folder(root, parts, true);
    }
}

// Saves what the game changed since the last time, one batch at a time.
let saving = null;
const written = []; // by a program in a helper, already in place here
function saveChanges(glue, root) {
    saving ??= (async () => {
        for (const [path, kind, data] of [...written.splice(0), ...glue.horizon_take_changes()]) {
            try {
                await apply(root, path, kind, data);
            } catch (e) {
                console.error(`Horizon: could not save ${path}: ${e}`);
            }
        }
    })().finally(() => {
        saving = null;
    });
    return saving;
}

// The game's glue, its module and the resources, from the server.
async function served() {
    await cacheWorker();
    // The game's threads share memory, which browsers allow only on a
    // cross-origin isolated page.
    if (!window.crossOriginIsolated) throw new Error("the page can't share memory with the game's threads");
    const files = await versioned();
    status.textContent = "Loading the game…";
    // The resources download and unpack while the module downloads and
    // compiles (a first visit waited for one, then the other).
    const tar = download(files.boot, "Downloading resources")
        .then((gz) => new Response(gz.pipeThrough(new DecompressionStream("gzip"))).arrayBuffer());
    const manifest = fetch(files.manifest).then((r) => r.text());
    // A failure while the module loads leaves these unread: not unhandled.
    tar.catch(() => {});
    manifest.catch(() => {});
    const glue = await import(files.glue);
    globalThis.horizon = glue; // horizon.horizon_status() and the like, from the console
    // Runs the game's main, which only registers the game to start.
    await glue.default({ module_or_path: files.wasm });
    return { glue, tar: new Uint8Array(await tar), manifest: await manifest, base: "fs/res/" };
}

// The files of a tar archive, by path. The bytes stay here, outside the
// module's memory, which never shrinks: the game reads a file from here when
// it needs it (horizon-os's fs.rs).
function untar(tar) {
    const files = new Map();
    const text = new TextDecoder();
    const field = (at, length) => {
        const bytes = tar.subarray(at, at + length);
        const end = bytes.indexOf(0);
        return text.decode(end < 0 ? bytes : bytes.subarray(0, end));
    };
    let long = null; // a GNU long name, for the entry after it
    for (let at = 0; at + 512 <= tar.length && tar[at]; ) {
        const length = parseInt(field(at + 124, 12).trim() || "0", 8);
        const kind = String.fromCharCode(tar[at + 156]);
        const data = tar.subarray(at + 512, at + 512 + length);
        if (kind === "L") {
            long = field(at + 512, length);
        } else {
            if (kind === "0" || kind === "\0") files.set(long ?? field(at, 100), { bytes: data, size: length });
            long = null;
        }
        at += 512 + Math.ceil(length / 512) * 512;
    }
    return files;
}

// The files the one file holds (package.py), by path: a list of their paths,
// sizes and packed sizes, then each one's bytes, deflated where that is
// shorter. They stay packed until the game reads them: most of 120 MB is
// tables it reads once.
function unpack(all) {
    const length = new DataView(all.buffer, all.byteOffset, 4).getUint32(0, true);
    let at = 4 + length;
    const files = new Map();
    for (const line of new TextDecoder().decode(all.subarray(4, at)).split("\n")) {
        const [path, size, packed] = line.split("\t");
        files.set(path, { bytes: all.subarray(at, at + Number(packed)), size: Number(size) });
        at += Number(packed);
    }
    return files;
}

// A page opened from disk can't share memory with workers. The game then runs
// on this page, and hands what can be cut in pieces to helpers, workers with a
// memory of their own (horizon-os's helpers.rs, helper.js).
// `horizonOffline` holds what the one file has inside it (package.py): the
// module, the glue's and the helper's text, and the resources.
async function offline(files) {
    if (!WebAssembly.Suspending) {
        throw new Error("this file needs a newer browser (Chrome or Edge 137, or one built on them)");
    }
    // Before the glue loads: its snippets ask.
    globalThis.horizonPrivate = true;
    const script = (text) => URL.createObjectURL(new Blob([text], { type: "text/javascript" }));
    globalThis.horizonHelperGlue = { text: files.glue };
    globalThis.horizonHelperText = files.helper;
    globalThis.horizonHelperScript = script(files.helper);
    status.textContent = "Loading the game…";
    const boot = files.boot().then((b) => new Uint8Array(b));
    const glue = await import(script(files.glue));
    globalThis.horizon = glue;
    await glue.default({ module_or_path: await files.module() });
    const held = globalThis.horizonOffline ? unpack(await boot) : untar(await boot);
    // Made on the machine that prepared the resources, whose folder it names: never used here.
    held.delete("horizon-data.bin");
    // A page that opened this one in its place may have files of its own to add, as `unpack` gives them.
    for (const [path, file] of globalThis.horizonExtraFiles ?? []) held.set(path, file);
    globalThis.horizonExtraFiles = undefined;
    globalThis.horizonHeld = held;
    return { glue, install: () => glue.horizon_install_held(ROOT) };
}

// `offline`'s files from the server, to try it without packing: ?private
async function unpacked() {
    const get = (path) => fetch(path, { cache: "no-store" });
    const glue = (await (await get("pkg/horizon-client.js")).text())
        .replace(/(\bfrom\s*)(['"])\.\/snippets\//g, `$1$2${new URL("pkg/snippets/", location.href)}`);
    return offline({
        glue,
        helper: await (await get("helper.js")).text(),
        module: () => WebAssembly.compileStreaming(get("pkg/horizon-client_bg.wasm")),
        boot: async () => new Response((await get("fs/boot.tar.gz")).body
            .pipeThrough(new DecompressionStream("gzip"))).arrayBuffer(),
    });
}

async function installServed() {
    const { glue, tar, manifest, base } = await served();
    return { glue, install: () => {
        const installed = glue.horizon_install_tar(ROOT, tar);
        glue.horizon_install_manifest(ROOT, base, manifest);
        return installed;
    } };
}

// The benchmark's progress and result (web_bench.rs), over the game.
let benchPanel = null;
globalThis.horizonBenchSaid = (text, done) => {
    if (!benchPanel) {
        benchPanel = document.createElement("pre");
        benchPanel.style.cssText = "position:fixed;left:8px;top:8px;margin:0;padding:10px 12px;z-index:9;" +
            "background:#000c;color:#eee;font:13px/1.5 ui-monospace,monospace;user-select:text;pointer-events:none";
        document.body.append(benchPanel);
    }
    const r = done ? JSON.parse(text) : null;
    benchPanel.replaceChildren(done ? benchReport(r) : `Benchmark: ${text}`);
    if (!done) return;
    globalThis.horizonBenchResult = r;
    console.log(benchPanel.textContent);
    const button = (label, act) => {
        const b = document.createElement("button");
        b.textContent = label;
        b.style.cssText = "margin:8px 8px 0 0;font:inherit;pointer-events:auto";
        b.onclick = act;
        return b;
    };
    const report = benchPanel.textContent;
    benchPanel.append("\n",
        button("Copy", () => navigator.clipboard.writeText(report)),
        button("Run again", () => globalThis.horizon.horizon_bench(!r.ground)),
        button("Close", () => { benchPanel.remove(); benchPanel = null; }));
    // The game holds the pointer.
    document.exitPointerLock();
};

function benchReport(r) {
    const n = (v, digits = 1) => (v == null ? "-" : v.toFixed(digits));
    const row = (cells) => cells.map((c, i) => (i ? String(c).padStart(9) : c.padEnd(14))).join("");
    const turn = (name, t) =>
        row([name, n(t.avg_fps, 0), n(t.low_1pct_fps, 0), n(t.p50_ms), n(t.p99_ms), n(t.cpu?.avg_ms), n(t.gpu?.avg_ms)]);
    const { size, render_distance: distance, chunks } = r.setup;
    return [
        `Horizon benchmark: ${globalThis.horizonPrivate ? "one page with helpers" : "shared memory"}, ` +
            `${size?.join("x") ?? "?"}, ${distance} chunks (${chunks} loaded), ${navigator.hardwareConcurrency} threads`,
        ...(r.loaded ? [] : ["The world was still loading: the figures are too low."]),
        "",
        ...(r.ground ? [
            row(["", "FPS", "1% low", "p50 ms", "p99 ms", "CPU ms", "GPU ms"]),
            turn("On the ground", r.ground),
            turn("From above", r.above),
            "",
        ] : []),
        `Meshing the view again: ${r.mesh.done ? "" : "over "}${n(r.mesh.mesh_seconds, 2)} s ` +
            `(${r.mesh.sections} sections), ` +
            `longest frame ${n(r.mesh.max_ms, 0)} ms`,
    ].join("\n");
}

async function main() {
    if (!(await webgpu())) return;
    const asked = new URLSearchParams(location.search).has("private");
    const { glue, install } = globalThis.horizonOffline ? await offline(globalThis.horizonOffline)
        : asked ? await unpacked() : await installServed();
    status.textContent = "Installing resources…";
    const t0 = performance.now();
    const installed = install();
    console.log(`Horizon: ${installed} files installed in ${Math.round(performance.now() - t0)} ms`);

    const root = await savedRoot();
    programSaves(glue, root);
    if (root) {
        const t1 = performance.now();
        const saved = await loadSaved(glue, root, "");
        console.log(`Horizon: ${saved} saved files loaded in ${Math.round(performance.now() - t1)} ms`);
        setInterval(() => saveChanges(glue, root), 2000);
        document.addEventListener("visibilitychange", () => {
            if (document.hidden) saveChanges(glue, root);
        });
        addEventListener("pagehide", () => saveChanges(glue, root));
    }

    status.textContent = "Loading resources…";
    // Let the status paint before the game blocks the page while it loads.
    await new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve, 0)));
    status.textContent = "";
    // The game's command-line arguments, from the address: ?args=--world%20T
    const args = (new URLSearchParams(location.search).get("args") ?? "").split(" ").filter(Boolean);
    const bench = new URLSearchParams(location.search).get("bench");
    if (bench !== null) glue.horizon_bench(bench === "mesh");
    try {
        glue.horizon_start(args);
    } catch (e) {
        // winit leaves Rust's stack by throwing once its event loop is set up.
        if (!String(e).includes("Using exceptions for control flow")) throw e;
    }
}

main().catch((e) => {
    console.error(e);
    // The game's workers share memory, which browsers allow only on a
    // cross-origin isolated page.
    const isolation = window.crossOriginIsolated || globalThis.horizonPrivate ? "" :
        "\n\nThe page isn't cross-origin isolated: its server must send " +
        "Cross-Origin-Opener-Policy: same-origin and Cross-Origin-Embedder-Policy: require-corp.";
    status.textContent = `Horizon could not start:\n${e}${isolation}`;
});

#!/usr/bin/env bash
# Builds Horizon for the browser into web/dist: the game as WebAssembly, the
# page, and the prepared resources packed for download.
#
#   web/build.sh            the release build: LTO, then wasm-opt (binaryen) when installed
#   PROFILE=fast web/build.sh  optimized, no LTO or wasm-opt: quick to rebuild while working
#   WASM_OPT=0 web/build.sh skip wasm-opt
#   DIST=<folder> web/build.sh  build into another folder
#   BUNDLE=0 web/build.sh   only the game and the page, not the resources
#
# Threads are Web Workers on shared memory, which std only supports when it is
# rebuilt with atomics: that build needs the latest stable Rust with its
# rust-src (rustup component add rust-src --toolchain stable).
# Needs: rustup target add wasm32-unknown-unknown, and the wasm-bindgen CLI of
# the version in Cargo.lock (cargo install wasm-bindgen-cli --version <it>); for
# the release build, wasm-opt (binaryen's package, e.g. pacman -S binaryen).
set -euo pipefail
cd "$(dirname "$0")/.."

profile="${PROFILE:-release}"
resources="${HORIZON_RESOURCES:-.local/horizon-client/26.4.1}"
dist="${DIST:-web/dist}"

toolchain=stable
# Rebuilding std (-Z build-std) is an unstable option, which stable's cargo takes only with this.
export RUSTC_BOOTSTRAP=1
# Replaces .cargo/config.toml's flags for the target, so it repeats them.
# The linker flags give the module a shared memory the page hands each
# worker, and the thread-local storage symbols wasm-bindgen sets up per thread.
flags=(
    '--cfg getrandom_backend="wasm_js"'
    # simd128: 128-bit vectors (glam's maths, autovectorized loops in noise,
    # meshing and copies). Every browser with WebGPU has it.
    -C target-feature=+atomics,+bulk-memory,+mutable-globals,+simd128
    -C link-arg=--shared-memory -C link-arg=--import-memory
    -C link-arg=--max-memory=4294967296
    # The page's own stack (workers get theirs from horizon_os): rustc's 1 MiB
    # overflowed into the heap when the loading screen's future grew, and the
    # page died with "memory access out of bounds" before the title screen.
    -C link-arg=-zstack-size=8388608
    -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size
    -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base
    # A page that can't share its memory switches stacks itself (horizon-os's fibers).
    -C link-arg=--export=__stack_pointer
)
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${flags[*]}"
cargo=(cargo "+$toolchain" -Z build-std=std,panic_abort)

# std's locks, `OnceLock`s and the like wait in one function, and a browser
# traps that wait on the page's thread: the page would die whenever a worker
# held one of them. So std is built from a copy where the page looks again
# instead (horizon-os's `horizon_page_spins`). Cargo has no public setting for
# std's source; this one is what its own tests use. The copy is kept per compiler
# version, so an updated stable gets its own; patch_std.py stops if std's wait changed.
__CARGO_TESTS_ONLY_SRC_ROOT="$(python3 web/patch_std.py "$(rustc "+$toolchain" --print sysroot)" \
    "${CARGO_TARGET_DIR:-target}/web-std/$(rustc "+$toolchain" --version | cut -d' ' -f2)")"
export __CARGO_TESTS_ONLY_SRC_ROOT
"${cargo[@]}" build --target wasm32-unknown-unknown --profile "$profile" \
    -p horizon-game --bin horizon-client --no-default-features --features audio,controllers

target_dir="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
mkdir -p "$dist/pkg"
bindgen=(wasm-bindgen --target web --no-typescript --out-dir "$dist/pkg")
# Function names (5 MB) only make stack traces readable: the release build drops them.
[ "$profile" = release ] && bindgen+=(--remove-name-section)
"${bindgen[@]}" "$target_dir/wasm32-unknown-unknown/$profile/horizon-client.wasm"
# The glue imports its snippets (`inline_js`) from folders named per crate, not
# per content: ask for each by its hash, so a cache can't hand the page an
# older one, and a changed snippet changes the glue's own hash (build.json).
python3 - "$dist/pkg/horizon-client.js" <<'PY'
import hashlib, re, sys
from pathlib import Path
glue = Path(sys.argv[1])
def stamp(m):
    rel = m.group(3)
    h = hashlib.sha256((glue.parent / rel).read_bytes()).hexdigest()[:16]
    return f"{m.group(1)}{m.group(2)}{rel}?v={h}{m.group(2)}"
# Only the import statements: the module's import object keeps the plain names.
glue.write_text(re.sub(r"""(\bfrom\s*)(['"])(\./snippets/[^'"?]+\.js)\2""", stamp, glue.read_text()))
PY
wasm="$dist/pkg/horizon-client_bg.wasm"
if [ "$profile" = release ] && [ "${WASM_OPT:-1}" != 0 ]; then
    opt_version="$(wasm-opt --version 2> /dev/null | sed 's/[^0-9]*\([0-9]*\).*/\1/' || true)"
    if [ "${opt_version:-0}" -gt 0 ] && [ "$opt_version" -le 108 ]; then
        # 108 (Ubuntu's and Debian's package) mixes up the module's two tables: the page stops at its start.
        echo "wasm-opt $opt_version breaks the module, which is left as rustc made it (install a newer" \
            "binaryen: https://github.com/WebAssembly/binaryen/releases)" >&2
    elif command -v wasm-opt > /dev/null; then
        # The features rustc's wasm32 target turns on, and the threaded build's atomics.
        wasm-opt -O2 --enable-threads --enable-bulk-memory --enable-mutable-globals --enable-simd \
            --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types \
            --enable-multivalue "$wasm" -o "$wasm.opt"
        mv "$wasm.opt" "$wasm"
    else
        echo "wasm-opt not found: the module is left as rustc made it (install binaryen)" >&2
    fi
fi
cp web/index.html web/main.js web/audio.js web/worker.js web/helper.js web/sw.js "$dist/"

[ "${BUNDLE:-1}" = 0 ] && { ls -l "$dist/pkg"/*.wasm; exit 0; }
if [ ! -f "$dist/fs/boot.tar.gz" ] || [ "$resources/horizon-resources.json" -nt "$dist/fs/boot.tar.gz" ] \
    || [ web/bundle.py -nt "$dist/fs/boot.tar.gz" ]; then
    python3 web/bundle.py "$resources" "$dist/fs"
fi
# The large files' content hashes: the page asks for them with these, so the
# service worker (sw.js) can keep them until they change.
python3 - "$dist" <<'PY'
import hashlib, json, sys
from pathlib import Path
dist = Path(sys.argv[1])
def digest(rel):
    h = hashlib.sha256()
    with open(dist / rel, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()[:16]
files = {rel: digest(rel) for rel in (
    "pkg/horizon-client_bg.wasm", "fs/boot.tar.gz", "pkg/horizon-client.js", "main.js", "worker.js",
    "fs/manifest.txt")}
(dist / "build.json").write_text(json.dumps(files) + "\n")
PY
ls -l "$dist/pkg"/*.wasm
echo "Serve it with: python3 web/serve.py, then open http://localhost:8080"

#!/usr/bin/env python3
"""Copies a toolchain's std source, with the wait of std's locks changed so the
page's thread spins where it may not wait (see build.sh).

    web/patch_std.py <sysroot> <folder>    prints the copy's path
"""

import shutil
import sys
from pathlib import Path

WAIT = "std/src/sys/sync/futex/wasm.rs"
BEFORE = """pub fn futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool {
"""
AFTER = BEFORE + """    unsafe extern "C" {
        safe fn horizon_page_spins() -> bool;
    }
    if horizon_page_spins() {
        // As if woken: the caller looks again. A wait with a timeout has timed out.
        crate::hint::spin_loop();
        return timeout.is_none();
    }
"""


def main() -> None:
    source = Path(sys.argv[1]) / "lib/rustlib/src/rust/library"
    copy = Path(sys.argv[2]).resolve() / "library"
    if not (source / WAIT).is_file():
        sys.exit(f"no std source in {source}: rustup component add rust-src for this toolchain")
    text = (source / WAIT).read_text()
    if text.count(BEFORE) != 1:
        sys.exit(f"{WAIT} changed in this toolchain: update web/patch_std.py")
    patched = text.replace(BEFORE, AFTER)
    # Untouched when it is already right: a newer file would rebuild std.
    if not (copy / WAIT).is_file() or (copy / WAIT).read_text() != patched:
        shutil.rmtree(copy, ignore_errors=True)
        partial = copy.with_name("partial")
        shutil.rmtree(partial, ignore_errors=True)
        shutil.copytree(source, partial, symlinks=True)
        (partial / WAIT).write_text(patched)
        partial.rename(copy)
    print(copy)


main()

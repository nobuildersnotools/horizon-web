#!/usr/bin/env python3
"""Packages the browser build for players, as Eaglercraft ships: a web folder
to put on any static host, or one .html file that runs from the disk.

  web/out/horizon-web/   the web folder: upload it as is (GitHub Pages,
                         Netlify, any server). Its service worker gives the
                         page the headers the game's threads need.
  web/out/horizon.html   one file, opened with a double click, with the game
                         and its resources inside it. Such a page can't share
                         memory with workers: it plays on servers, and helpers
                         with a memory of their own mesh the terrain.

Usage:
  web/package.py [folder|offline|all] [--no-build] [--sounds none|effects|all]

It builds first (web/build.sh into web/dist); PROFILE=fast and the other
build.sh variables pass through. The folder always has every resource: its
files are fetched when the game first reads them. The one file has English
only, no world generator, and the sounds asked for: every one but the music
and music discs by default (the music is 250 MB).
"""

import argparse
import base64
import gzip
import hashlib
import os
import re
import shutil
import subprocess
import tarfile
import zlib
from pathlib import Path

WEB = Path(__file__).resolve().parent
DIST = WEB / "dist"
PAGE_FILES = ("index.html", "main.js", "audio.js", "worker.js", "helper.js", "sw.js")
SOUNDS = "assets/minecraft/sounds/"


def build() -> None:
    subprocess.run([str(WEB / "build.sh")], env=dict(os.environ, DIST=str(DIST)), check=True)


def digest(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()[:16]


def folder(out: Path) -> None:
    site = out / "horizon-web"
    if site.exists():
        shutil.rmtree(site)
    site.mkdir(parents=True)
    for name in PAGE_FILES:
        shutil.copy2(WEB / name, site / name)
    shutil.copytree(DIST / "pkg", site / "pkg")
    fs = site / "fs"
    fs.mkdir()
    for path in (DIST / "fs").iterdir():
        if path.is_file():
            shutil.copy2(path, fs / path.name)
    # The files fetched one by one: a packed folder's come with its pack.
    res, count = DIST / "fs" / "res", 0
    for line in (fs / "manifest.txt").read_text().splitlines():
        rel, *rest = line.split("\t")
        if len(rest) > 1:
            continue
        (fs / "res" / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(res / rel, fs / "res" / rel)
        count += 1
    files = ("pkg/horizon-client_bg.wasm", "fs/boot.tar.gz", "pkg/horizon-client.js", "main.js", "worker.js",
             "fs/manifest.txt")
    (site / "build.json").write_text("{" + ", ".join(f'"{f}": "{digest(site / f)}"' for f in files) + "}\n")
    size = sum(p.stat().st_size for p in site.rglob("*") if p.is_file())
    print(f"{site}: {size / 1e6:.0f} MB ({count} files fetched when read)")


def offline_archive(sounds: str, languages: str) -> bytes:
    """The resources the one file holds, without what a page never reads, for main.js's
    `unpack`: each deflated alone, so the page keeps them packed until the game reads one."""
    index, data = [], []

    def add(name: str, raw: bytes) -> None:
        deflate = zlib.compressobj(9, zlib.DEFLATED, -15)
        packed = deflate.compress(raw) + deflate.flush()
        if len(packed) >= len(raw):
            packed = raw
        index.append(f"{name}\t{len(raw)}\t{len(packed)}")
        data.append(packed)

    with tarfile.open(DIST / "fs/boot.tar.gz") as boot:
        for member in boot:
            # It names the folder it was made in, and is used only there.
            if member.isfile() and member.name != "horizon-data.bin":
                add(member.name, boot.extractfile(member).read())
    for line in (DIST / "fs/manifest.txt").read_text().splitlines():
        rel = line.split("\t")[0]
        music = rel.startswith((SOUNDS + "music/", SOUNDS + "records/"))
        # What single player's server makes its worlds from.
        if rel.startswith(("worldgen/", "biome-parameters")):
            add(rel, (DIST / "fs/res" / rel).read_bytes())
        if rel.startswith("assets/minecraft/lang/") and languages == "all":
            add(rel, (DIST / "fs/res" / rel).read_bytes())
        if rel.startswith(SOUNDS) and (sounds == "all" or sounds == "effects" and not music):
            add(rel, (DIST / "fs/res" / rel).read_bytes())
    head = "\n".join(index).encode()
    return len(head).to_bytes(4, "little") + head + b"".join(data)


def inlined_glue() -> str:
    """The glue with its snippets inside it, as addresses: a script made from text has no folder."""
    pkg = DIST / "pkg"

    def inline(m: re.Match) -> str:
        code = base64.b64encode((pkg / m.group(2)).read_bytes()).decode()
        return f'{m.group(1)}"data:text/javascript;base64,{code}"'

    glue = (pkg / "horizon-client.js").read_text()
    glue, count = re.subn(r"""(\bfrom\s*)['"]\./(snippets/[^'"?]+\.js)(?:\?[^'"]*)?['"]""", inline, glue)
    if not count or re.search(r"""\bfrom\s*['"]\./""", glue):
        raise SystemExit("the glue's snippets aren't imported as expected")
    return glue


def offline(out: Path, sounds: str, languages: str) -> None:
    def block(name: str, data: bytes) -> str:
        return f'<script type="application/octet-stream" id="{name}">{base64.b64encode(data).decode()}</script>\n'

    def gz(data: bytes) -> bytes:
        return gzip.compress(data, 9, mtime=0)

    page = (WEB / "index.html").read_text()
    start = page.index('<script type="module">')
    end = page.index("</script>", start) + len("</script>\n")
    audio = (WEB / "audio.js").read_text()
    main_js = re.sub(r'^import "\./audio\.js";.*\n', "", (WEB / "main.js").read_text(), flags=re.M)
    if "</script" in audio + main_js:
        raise SystemExit("the page's scripts can't hold </script")
    held = r"""{
// What this file has inside it (package.py), each part read once and dropped.
const bytes = (id) => {
    const element = document.getElementById(id);
    const text = element.textContent;
    element.remove();
    if (Uint8Array.fromBase64) return Uint8Array.fromBase64(text);
    const raw = atob(text);
    const out = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
    return out;
};
const unpacked = (id, type) => new Response(
    new Blob([bytes(id)]).stream().pipeThrough(new DecompressionStream("gzip")), { headers: { "Content-Type": type } });
globalThis.horizonOffline = {
    glue: await unpacked("held-glue", "text/javascript").text(),
    helper: await unpacked("held-helper", "text/javascript").text(),
    module: () => WebAssembly.compileStreaming(unpacked("held-module", "application/wasm")),
    boot: async () => bytes("held-boot"),
};
}
"""
    parts = [
        page[:start],
        block("held-glue", gz(inlined_glue().encode())),
        block("held-helper", gz((WEB / "helper.js").read_bytes())),
        block("held-module", gz((DIST / "pkg/horizon-client_bg.wasm").read_bytes())),
        block("held-boot", offline_archive(sounds, languages)),
        # In order: module scripts of one page run one after the other.
        f'<script type="module">\n{audio}</script>\n',
        f'<script type="module">\n{held}\n{main_js}</script>\n',
        page[end:],
    ]
    file = out / "horizon.html"
    file.write_text("".join(parts))
    print(f"{file}: {file.stat().st_size / 1e6:.0f} MB")


def main() -> None:
    global DIST
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("what", nargs="?", choices=("folder", "offline", "all"), default="folder")
    parser.add_argument("--sounds", choices=("none", "effects", "all"), default="effects",
                        help="those inside the one file")
    parser.add_argument("--languages", choices=("english", "all"), default="all",
                        help="those inside the one file")
    parser.add_argument("--dist", type=Path, default=DIST, help="the build to package")
    parser.add_argument("--no-build", action="store_true", help="package what the build folder holds")
    parser.add_argument("--out", type=Path, default=WEB / "out")
    args = parser.parse_args()
    DIST = args.dist.resolve()
    if not args.no_build:
        build()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.what in ("folder", "all"):
        folder(args.out)
    if args.what in ("offline", "all"):
        offline(args.out, args.sounds, args.languages)


if __name__ == "__main__":
    main()

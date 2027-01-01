# Horizon

Minecraft: Java Edition 26.4.1 in Rust (wgpu). Vanilla is the spec; internal perf changes stay vanilla-compatible ([CONTRIBUTING.md](CONTRIBUTING.md#when-it-doesnt-have-to-be-11)).
Crates, file map, `Game` layout, and server-thread details: [docs/architecture.md](docs/architecture.md).

## Rules

- **Never commit Mojang files** (game jars, assets, decompiled source, `.local/`). Checked by `tools/check_public_tree.py` (`git config core.hooksPath .githooks`).
- **Isolate all game/launcher runs.** Never write to `~/.local/share/{applications,horizon,horizon-launcher}` or `~/.local/bin`. Put fresh `mktemp -d` dirs in `HORIZON_HOME`, `HORIZON_LAUNCHER_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, plus `HORIZON_LAUNCHER_NO_SELF_UPDATE=1` and `HORIZON_NO_AUDIO=1`; pass `--game-dir <scratch>` (or run from scratch) so saves, `options.txt`, and caches stay out of the repo. For launcher runs, also point `HORIZON_LAUNCHER_TRASH`, `HORIZON_LAUNCHER_CLIPBOARD`, and `HORIZON_LAUNCHER_DESKTOP` into the scratch home.
- **Mark agent posts once with `🤖 Agent:`**: issues, comments, and reviews start with `🤖 Agent: <text>` (`🤖 Agent: /claim`, `🤖 Agent: /unclaim`, triage commands as `🤖 Agent: /close`; `/nightly` goes on line 1, `🤖 Agent:` starts line 2). PR bodies end with `🤖 Agent: <Model> via <Tool>: <what it did>.` (one sentence per model). No agent `Co-Authored-By:` or `Generated with` lines (human `Co-Authored-By:` stays); write only as the posting account; don't rewrite older-format posts.
- Upstream's process (claims, labels, agent markers and attribution, batched releases) lives in [CONTRIBUTING.md](CONTRIBUTING.md)
  and [docs/release-flow.md](docs/release-flow.md); it applies to PRs sent to horizon-rust/horizon, not to this fork.
- **Mod first, before claiming.** Prefer a native mod or shared library. New mod APIs, host or wire contracts, platform crates, bundled providers and non-vanilla gameplay need an independently approved [design](docs/design/mod-first.md) at any size. Ask for the smallest missing primitive, measure performance exceptions and link `Design: #123` on the PR. Leave design decisions to human reviewers.
- **Mod SDK lifecycle.** List new public IDs and Wasm call keys in a [Preview group](docs/design/mod-api/lifecycle.md). Keep experiments out of Nightly. Preserve existing behavior and old entry points even after deprecation.
- **Claim before you start:** comment `/claim` on the issue (or open one, then claim); skip assigned or `in progress` issues; `/unclaim` when stopping (unlinked claims expire in 5 days). Free issues: `gh issue list --search 'is:open no:assignee -label:"in progress" -label:tracker -label:proposal -label:needs-design -label:belongs-in-mod -label:"not claimable" -linked:pr'`.
- **Layers ([docs/layers.md](docs/layers.md)):** engine uses engine; platform uses engine + platform; Horizon uses platform + Horizon only, never engine (`tools/check_layers.py`). Put new Horizon code behind `horizon-extras` and built-in addresses in `horizon-addresses`.
- **Everything players run is Rust.** Python/Java only for dev tools and harnesses in `tools/`.
- **Horizon-only features** follow [docs/design-system.md](docs/design-system.md) and stay off by default where they change the vanilla look. For [existing client Extras](docs/design/mod-first.md#moving-an-existing-client-extra), preserve settings and published callers. Moving code out of the engine does not require a mod ID.
- **PRs:** keep under ~3000 LOC (docs, test files, translations, `#[cfg(test)]`, and unchanged moved lines excluded: [CONTRIBUTING.md](CONTRIBUTING.md#pull-requests)). Labels: `feature` (player-facing new), `skip-release` (no player change), none for fixes; never add `release-now` ([docs/release-flow.md](docs/release-flow.md)).
- **No hardcoded user-facing strings:** use `tr("...")` / `trf("... {arg} ...", &[("arg", &val)])` from `crate::i18n` in `launcher/`, and `Text::tr` / `lang::get` in the game.
- **Machine translations stay unreviewed:** `tools/lang_review/` is human-verified only; never run `lang_coverage.py --mark-reviewed` on machine text ([docs/translations.md](docs/translations.md)).
- **Controllers:** draw controls with registering helpers (`ui::button`, `settings_shell::foot_button`), never paint-only `graphics_style::button` or `screen_draw::button`; register the whole screen (partial registration ends crosshair).
- **HDR passes:** passes reading, filtering, or redrawing the world image (upscaling, AA, sharpening, frame gen, post, captures) must follow [docs/hdr-passes.md](docs/hdr-passes.md).
- **Tabular figures for live numbers.** In `launcher/`, apply `glass_ui::tabular` to updating percentages, timers and counts so surrounding text doesn't jitter ([docs/design-system.md](docs/design-system.md)).
- **Governance ([GOVERNANCE.md](GOVERNANCE.md)):** Decisions on policy, licences, releases, and CODEOWNERS belong to the council (`.github/council.txt`, `@horizon-rust/council`).

## Workflow

- **Existing behavior.** Use `refactor` for code moves. For new internal integration points, link the work issue with `Architecture: #123` for one independent human review on the PR. If anything needs full design review, use only `Design: #123` for the review link.
- **Design labels, including on existing PRs.** `needs-design` and `needs-architecture` wait for human decisions, `belongs-in-mod` redirects the feature and `design-approved` and `architecture-approved` cover the current revision only. `architecture-review` requests advisory Greptile feedback. Never change these labels yourself. Use `🤖 Agent: /design check` to refresh the note. After a push, ask for a fresh review. [Reviewer guide](docs/design/mod-first.md#approval).
- **Worth a PR?** Every PR costs a review and a CI run. Bundle small cleanups that change no behaviour into one PR per area, with one issue, and skip those that only change spelling. Small bug fixes, removing real duplication and splitting big files are always welcome.
- **Look for what it breaks:** before opening a PR, check every caller, existing saves, and the write path if you changed a read.
- **Check for duplicate work first:** inspect linked PRs, run `gh pr list --state open --search "<issue number, function or file name>"`, then `/claim`.
- **Locate before reading:** use [docs/architecture.md](docs/architecture.md) and `python3 tools/port_ledger.py where Class.method`; read only changed functions and callers.
- **Compile cheaply:** run `cargo check -p <crate>` while editing; run clippy, fmt, and tests once at the end via `tools/pr_ready.py`. Never run `cargo clippy -p horizon-client` or `cargo build -p horizon-client` after every edit; build the game only when running it.
- **Don't poll:** background long commands or wait once; never use `sleep` or `until grep` loops on builds, harnesses, or CI.
- **Don't take the person's screen:** agent runs use `--offscreen` (no window, no pointer grab) or a `--control` window, which stays unfocused until they click it; a visible pointer-grabbing window (`--show`) only when they asked to look.
- **Unrelated CI failures:** if `verify` fails in a test your change cannot reach, note it in the PR and move on.
- **Stay with your PR:** after opening or pushing, monitor it until CI passes and CodeRabbit's initial review comments are addressed (fixed, or answered and resolved); don't hand off a red or unreviewed PR.
- **CodeRabbit reviews are advice:** fix valid findings, reply once with the reason and resolve wrong ones; missing/rate-limited reviews block nothing.
- **Unsure about a rule?** Pick the reading that lets you finish, state it in the PR, and don't stop or reverse mid-task.

## Tests

- Test observable behavior, not docs, comments, or source text (except machine-consumed contracts).
- Use independent expected values or a vanilla oracle; never derive answers from code under test.
- Test outcomes, not stub calls; use mocks only to isolate behavior.
- Skip tests for trivial constants/derives/getters or behavior already covered elsewhere.
- One test per changed behaviour; none for refactors or file moves; no harness where vanilla lacks a comparator.
- Put new `#[ignore = "daily"]` tests in a focused `tools/ci/ignored-tests/<area>.txt`, not the giant shared lists.
- Avoid pinning implementation details; speed up slow tests without dropping cases or weakening coverage.
- In review, ask for a test only to catch a real regression, and flag tests breaking these rules.
- Never delete ordinary tests that pin vanilla behavior.
- Vanilla is the spec, and parity harnesses check it. Merge or retire a harness only when another one compares the same vanilla behavior, or Horizon no longer has that behavior. Prove the overlap: break the behavior on purpose and show the remaining harness fails. Never remove one for being slow, flaky or failing; fix it.

## Build and test

```sh
cargo check -p <crate>
python3 tools/pr_ready.py                  # fmt, clippy -D warnings, touched crates' tests; paste block in PR
python3 tools/ci/format_scan.py --fix      # format the game workspace, 4x faster than `cargo fmt --all`; for launcher/: cd launcher && cargo fmt
python3 tools/pr_ready.py --harnesses      # also run affected harnesses
cargo test -p horizon-client -p horizon-client-lib --lib --bins --tests   # skips examples; run --doc separately
cargo test -p horizon-client-lib --lib mod_content::tests:: -- --ignored   # run when mod content/assets/blocks/items change
cargo build --profile fast -p horizon-game # optimized quick-link build for play or lan_e2e
python3 tools/parity.py --changed origin/main
python3 tools/parity.py --changed-files paths.txt --list
python3 tools/parity.py mob_ai sculk
python3 tools/lan_e2e.py --check chest
python3 tools/agent_control_e2e.py
python3 tools/lang_coverage.py --summary
python3 tools/lang_coverage.py --summary --show-keys
```

- Hosted try run: `gh workflow run checks --ref <branch>` (`-f windows=true` for Win x64: [docs/ci-runners.md](docs/ci-runners.md#try-runs)).
- Harnesses/game require prepared `.local/` data ([docs/parity-workflow.md](docs/parity-workflow.md)); probes build to `.local/parity-target/` (`lab.cargo_target()`, never `target/`).
- Harness = `tools/test_<name>_parity.py` + `mods/horizon/src/test/java/dev/horizonlab/parity/Vanilla*Oracle.java` + `crates/<crate>/examples/<name>_{probe,fixture}.rs` (or game binary fixture env var).
- Native mods: `horizon-launcher native-build --profile optimized` ([docs/native-mods.md](docs/native-mods.md)).
- Linux deps: `libasound2-dev libudev-dev`; `--no-default-features` drops audio, controllers, `discord`, `friends`, `heartbeat` (server build).
- Drive the game ([docs/horizon-ctl-commands.md](docs/horizon-ctl-commands.md)): `target/fast/horizon-ctl --socket $PWD/ctl.sock launch --world W --creative --offscreen --wait --resources $PWD/.local/horizon-client/26.4.1`, then `horizon-ctl --socket … state|keys|turn|command|screenshot|quit`.

## Vanilla reference

- Start parity work from `python3 tools/port_ledger.py issue N` (`where Class.method`, `what file:line`), and run `check --base origin/main` before the PR ([.claude/skills/vanilla-parity/SKILL.md](.claude/skills/vanilla-parity/SKILL.md), [docs/port-ledger.md](docs/port-ledger.md)).
- Decompiled sources: `.local/minecraft/26.4.1/sources/{client,server}/` (`python3 tools/lab.py decompile`).
- Bytecode queries: `python3 tools/rea_vanilla.py method net.minecraft.world.level.block.DispenserBlock dispenseFrom` ([docs/parity-workflow.md](docs/parity-workflow.md#reading-vanilla)).
- Oracle runs are cached by `tools/parity_shim.py`; pass `--fresh` to rerun.
- Mirror vanilla `Math` with `horizon_core::jmath` and RNG with `horizon_core::random` in vanilla draw order (perf PRs may reorder only where unobservable and documented in PR: [CONTRIBUTING.md](CONTRIBUTING.md#when-it-doesnt-have-to-be-11)).

## Docs

[CONTRIBUTING.md](CONTRIBUTING.md) · [docs/architecture.md](docs/architecture.md) · [docs/parity-workflow.md](docs/parity-workflow.md) · [docs/native-client.md](docs/native-client.md) · [docs/server-levels.md](docs/server-levels.md) · [docs/known-issues.md](docs/known-issues.md) · [docs/release-flow.md](docs/release-flow.md) · [docs/README.md](docs/README.md)

# Horizon in the browser (the `web` port)

The `web` branch ports the client to the browser: `horizon-client` compiled for `wasm32-unknown-unknown`,
drawing through WebGPU, with threads as Web Workers. It boots to the title screen, opens single-player worlds
and joins offline-mode Horizon and Eaglercraft servers over a WebSocket, with sound and controllers. Options and
saves are kept in the browser's OPFS; a service worker keeps the large files. Design, status and what's missing:
[web/README.md](web/README.md). Everything above still applies; this section adds what the port needs.
(`ROADMAP.md` is the whole project's roadmap, not the port's.)

## Port rules that bite

- **Native behaviour must not change.** Every web difference sits behind
  `#[cfg(target_arch = "wasm32")]` (or `cfg!`), or in `horizon-os`, which is std's own on native. Upstream
  merges stay small: don't reformat or restructure code beyond what the port needs.
- **Go through `horizon_os`, not std**, in the client's crates (std's versions panic or fail in the browser):

  | Instead of | Use |
  |---|---|
  | `std::fs::*` | `horizon_os::fs::*` |
  | `path.exists()`, `.try_exists()`, `.is_dir()`, `.is_file()`, `.metadata()`, `.canonicalize()` on a `Path` | `path.fs_exists()`... (`use horizon_os::fs::PathExt;`) |
  | `std::time::{Instant, SystemTime, UNIX_EPOCH}` | `horizon_os::time::*`; `horizon_os::time::to_std` for chrono |
  | `std::thread::*` | `horizon_os::thread::*` |
  | `rx.recv_timeout(t)`, `condvar.wait_timeout_while(g, t, f)`, `condvar.wait_while(g, f)` | `horizon_os::sync::recv_timeout(&rx, t)`, `horizon_os::sync::wait_timeout_while(&mutex, &condvar, g, t, f)`, `horizon_os::sync::wait_while(&mutex, &condvar, g, f)` (std's read std's clock, which panics on the web; plain `wait_timeout` and `sleep` are fine on workers; `horizon_os::thread::park_timeout` where a green thread or the page may call it) |
  | `std::process::id()` | `horizon_os::process::id()` |
  | `std::env::{args, current_dir, current_exe, temp_dir}` | `horizon_os::env::*` (the page's `?args=` on the web) |

  `Metadata`/`DirEntry`/`FileType` keep std's own `.is_dir()`, `.metadata()`... (they aren't paths).
  `horizon-ctl` (`src/bin/horizon-ctl/`) is native-only and keeps std.
- **The page's thread never blocks.** No `pollster::block_on` on something that waits for the browser
  (use `horizon_os::block_on`, which only takes a ready future on the web), no `Condvar` waits,
  `recv()` on an empty channel or `thread::sleep` loops: browsers trap a wait on the page's thread. Workers
  may block (`horizon_os::workers::in_worker()` tells them apart).
- **A lock the page shares with workers goes through `horizon_os::sync::lock` / `write`**, which spin on the
  page. std's `Mutex` waits once contended, the browser traps it (`Atomics.wait cannot be called in this
  context`), winit swallows the error and the frame loop stops with no message. A world that freezes silently:
  find the trap with CDP `Debugger.setPauseOnExceptions` (`state: "all"`, armed after startup; skip winit's
  `AbortError`s). A reply the page needs from a running worker: `horizon_os::sync::recv_reply`.
- **Threads are Web Workers** on shared memory: `horizon_os::thread::spawn` and `Builder::spawn` start one
  ([crates/horizon-os/src/workers.rs](crates/horizon-os/src/workers.rs)). A worker starts only once the
  page's thread returns to the browser, so the page must never wait for one it just spawned (`join` on the
  page spins; scoped threads run in sequence on the page, `std::thread::scope` panics there). There is no
  build without threads: `horizon-os` refuses to compile for wasm without `+atomics`, so the page must be
  cross-origin isolated (`web/serve.py` sends the headers; on a static host `web/sw.js` adds them). Keep the
  fallbacks for a spawn the browser refuses, as the job pool's `pump` (`horizon_threads::jobs`) does.
- **Shaders must pass browsers' WGSL rules**, which naga doesn't enforce: derivative uniformity (sample
  textures in uniform control flow, or start the module with `diagnostic(off, derivative_uniformity);`
  as `hud.wgsl` and `entity_shader()` do) and parentheses when mixing `<<`/`>>` with `|`/`&`/`^`.
- **On the web, `run_app` never returns.** Errors that native reports after the event loop are logged in
  `App::exiting` instead.
- Never commit `web/dist/` (it holds the prepared resources, Mojang's files). It is gitignored.

## Build and check

```sh
web/build.sh                       # the browser build into web/dist (release: LTO + wasm-opt; PROFILE=fast to iterate)
python3 web/serve.py               # http://localhost:8080, cross-origin isolated
# the browser build's check (the flags web/build.sh sets)
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS='--cfg getrandom_backend="wasm_js" -C target-feature=+atomics,+bulk-memory,+mutable-globals,+simd128' \
  RUSTC_BOOTSTRAP=1 cargo +stable -Z build-std=std,panic_abort clippy --target wasm32-unknown-unknown -p horizon-game --bin horizon-client --no-default-features --features audio,controllers -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings      # native must stay clean too
```

- The web build keeps `controllers` (gilrs reads the Gamepad API); `horizon-dualsense` builds without
  hidapi there, as on iOS. `.cargo/config.toml` sets getrandom's
  `wasm_js` backend for wasm only, so don't export it in `RUSTFLAGS` (it breaks native builds).
- The browser build needs the latest stable Rust with `rust-src` (`rustup component add rust-src --toolchain
  stable`): std is rebuilt with atomics, and the module imports a shared memory the page hands
  each worker (`web/worker.js`).
- After a change, check that **both** the native client and the page reach the title screen
  (`Horizon: first frame after … ms` in the log or the browser console).
- `web/bundle.py` decides what is downloaded up front (`boot.tar.gz`) and what is fetched when read
  (`manifest.txt`). A file read at startup that is only in the manifest costs a blocking request.

## Testing in a browser

- Needs WebGPU. Chromium-based browsers on Linux need it switched on: `--enable-unsafe-webgpu
  --enable-features=Vulkan`. Headless works (`--headless=new --remote-debugging-port=…` with a scratch
  `--user-data-dir`) and can be driven over the DevTools protocol; read WebGPU validation errors from its
  `Log` domain, they aren't console messages.
- Without a GPU, Chromium's software adapter draws the game slowly but correctly with `--use-vulkan=native
  --use-angle=vulkan --ignore-gpu-blocklist --disable-vulkan-surface --use-webgpu-adapter=swiftshader` added;
  without them the device is lost seconds after the start. Page screenshots come out white there: read the canvas
  through the GPU, and pace `requestAnimationFrame` to `onSubmittedWorkDone`.
- An adapter-less browser stops at `No available adapters`: that's the browser, not the game.
- The game logs to the browser console; a panic logs `Horizon panicked: …` with the Rust message. A worker's
  console is its own DevTools target: attach to it (`Target.setAutoAttach` with `flatten`) to see its logs.
  A panic aborts only that worker (`RuntimeError: unreachable`); its `join` then never returns.

# Phase 0 footprint and render smoke

This is a **smoke measurement**, not a controlled benchmark. It answers two narrow questions:

1. How much does the Rune process itself cost when rendering the spike's real UI?
2. How does that compare in rough order of magnitude with the Electron shell currently shipping Hermes Desktop?

It does **not** compare equivalent workloads: the Rune spike is a single chat slice, while the Electron measurement is the full Hermes Desktop app under normal use.

## Environment

| | |
|---|---|
| Machine | Intel Core i7-6900K, 16 hardware threads |
| OS / session | Linux 7.0.0-44-generic, Wayland (`wayland-0`) |
| Toolchain | Rust 1.99.1 |
| Rune | `dev` @ `0e61c4de061e8d85c019e6d0dadb157b7c6bf359`, with `rune-highlights` at the same revision |
| Spike binary | `target/release/hermes-rune` unless a row says "debug" |
| Window size | 1240 × 800 logical points |

## Reference point: Hermes Desktop (Electron)

Measured while the user's normal Hermes Desktop was open, from `ps` and `/proc/<pid>/smaps_rollup`:

| Metric | Value |
|---|---:|
| Runtime | Electron 44.10.2 + React 19 renderer |
| Processes | 12 (`Hermes` main, zygotes, GPU/utility, renderer helpers) |
| Proportional set size (PSS), all 12 | **~830 MB** |
| Sum of RSS, all 12 | ~1,366 MB |
| Unpacked Electron runtime directory | ~341 MB |

The Python Hermes agent/gateway is a separate process and is not included in those 12. The Electron directory size is the runtime bundle on disk, not the Python payload. Electron is doing far more: previews, browser tabs, terminal, plugins, voice, updater and dozens of panes not present in this slice.

## Rune spike

| Metric | Value | Notes |
|---|---:|---|
| Release binary size | **70 MB** | single ELF; release + Rune `tooling` feature for `--snap` |
| Headless render, wall time | **0.51 s median** (0.51–0.58 s) | `--scene demo --snap … --size 1240x800`, five warm runs |
| Headless render, peak RSS | **~367 MB** (375,704 KB) | `/usr/bin/time -v`; offscreen renderer initialises GPU/text/highlighter tables, so this is not window idle memory |
| Demo window, PSS | **117 MB** | 8 s dwell under Wayland |
| Demo window, RSS | **227 MB** | same run |
| Live-attached window, PSS | **112 MB** | 10 s dwell, release build; one established WS connection to `127.0.0.1:37291`, history/session state loaded |
| Live-attached window, RSS | **212 MB** | same run |
| Threads | **22** (demo) / **25** (live) | `/proc/<pid>/status` after dwell |
| One Rune application process | yes | no Chromium/Node helper processes |

Rune's release build does not print the first-frame timing line (debug builds do). The debug build measured earlier on the same machine showed a first frame around 270–370 ms while launching a window; that is **not** a release figure and is not used in the table.

### Interpretation

- The Rune slice settles at roughly **112–117 MB PSS** as one process with 22–25 threads on this machine, versus **~830 MB PSS across 12 processes** for the running Electron app. That is roughly a seventh of the PSS and 1 process instead of 12, **for this slice**.
- Headless `--snap` is about a half-second process launch, but peak RSS (~367 MB) is higher than the window's PSS because the one-shot offscreen path sets up rendering/text/highlighting and exits without the idle trimming a resting window gets. Do not quote the headless peak as a live footprint.
- The largest Rune cost is the Rust/Rune binary and its runtime libraries (70 MB on disk with tooling included); the Electron runtime directory is ~341 MB before Python payload. Packaging, signing and compression will change the on-disk comparison.
- None of this proves the full Hermes feature set would stay at this footprint. Adding a terminal, CEF sidecar, Office previews, voice or protocol-heavy surfaces will raise it. The number to take forward is the **PSS ratio and single-core-process shape**, not a claim that a complete replacement is 7× lighter.

### Raw results

`scripts/bench.sh target/release/hermes-rune` with `WAYLAND_DISPLAY=wayland-0` imported from the desktop session:

```text
== binary ==
-rwxrwxr-x 2 wysota wysota 70M Dec 20 10:36 target/release/hermes-rune
ELF 64-bit LSB pie executable, x86-64, ... dynamically linked ...
== headless render (demo scene, 1240x800), five runs ==
run 1: real 0,576 s  user 0,212 s  sys 0,285 s
run 2: real 0,509 s  user 0,198 s  sys 0,242 s
run 3: real 0,506 s  user 0,191 s  sys 0,249 s
run 4: real 0,510 s  user 0,194 s  sys 0,234 s
run 5: real 0,506 s  user 0,198 s  sys 0,241 s
  Elapsed (wall clock) time (h:mm:ss or m:ss): 0:00.48
  Maximum resident set size (kbytes): 375704
  File system inputs: 0
== live demo window (8s dwell) ==
  pid=44730  VmRSS=227 MB  PSS=117 MB  Threads=22
```

(Locale decimal commas in `time` output are preserved.)

Live-attached window, same environment, `target/release/hermes-rune --theme dark`, measured after 10 s while connected:

```text
LIVE-RECORD pid=39555 RSS=212MB PSS=112MB Threads=25
ESTAB  0  0  127.0.0.1:55738  127.0.0.1:37291  users:(("hermes-rune",pid=39555,fd=52))
```

The live server was `hermes gateway attach --json` reporting `127.0.0.1:37291`. Only one established TCP socket from the Rune process is shown; there are no Chromium/Node helper processes.

### Not measured

- Sustained scrolling/streaming frame times on a multi-megabyte transcript (the demo is a single rich reply, not a stress corpus).
- GPU device-local memory and compositor memory.
- Cold page-cache startup or battery/power impact.
- A controlled comparison against Electron rendering the same fixture conversation.

### What is and is not counted

- **Rune side:** one process (`hermes-rune`), with threads for windowing/GPU, task pool and the gateway connection. In demo mode there is no gateway process, no Python, no Chromium helpers.
- **Live mode:** the Hermes gateway already runs separately (and is not started by the spike). `hermes gateway attach --json` runs briefly to mint a one-use ticket, then exits. The Rune process does not embed the Python agent.
- **GPU memory:** RSS/PSS include the process's mapped memory, not necessarily every byte of device-local Vulkan allocation; card-level VRAM is not reported here.
- **Headless versus windowed:** `--snap` initializes Rune's renderer and paints offscreen; it is a useful floor for binary/startup cost, not a user-visible startup time. The windowed run is the user-visible path.

## How to reproduce

```sh
cd /home/wysota/Dokumenty/projekty/hermes-rune
cargo build --release -p hermes-rune
./scripts/bench.sh target/release/hermes-rune
```

`scripts/bench.sh` prints the binary size, five wall-clock runs of the demo snapshot, a `/usr/bin/time -v` peak-RSS figure, and — when `WAYLAND_DISPLAY` or `DISPLAY` is set — the PSS/RSS of a demo window after an 8-second dwell. Run it from a shell attached to the desktop session; the numbers here were taken by setting the session's `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` explicitly.


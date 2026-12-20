#!/usr/bin/env bash
# Footprint and startup smoke. Not a controlled benchmark; see docs/phase0-benchmark.md.
#   ./scripts/bench.sh [path/to/hermes-rune]
# If a display session is available (WAYLAND_DISPLAY or DISPLAY), also samples a live demo window.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
BIN="${1:-target/release/hermes-rune}"
if [[ ! -x "$BIN" ]]; then
  echo "binary not found: $BIN (build it first: cargo build --release -p hermes-rune)" >&2
  exit 2
fi
OUT="$ROOT/target/bench"
mkdir -p "$OUT"
TIMEFORMAT='real %3R s  user %3U s  sys %3S s'

echo "== binary =="
ls -lh "$BIN"
file -b "$BIN" | cut -c1-140

echo "== headless render (demo scene, 1240x800), five runs =="
for run in 1 2 3 4 5; do
  { time "$BIN" --scene demo --snap "$OUT/headless.png" --size 1240x800 >/dev/null 2>&1; } 2>&1 | sed "s/^/run $run: /"
done
if command -v /usr/bin/time >/dev/null 2>&1; then
  /usr/bin/time -v "$BIN" --scene demo --snap "$OUT/headless.png" --size 1240x800 \
    >/dev/null 2>"$OUT/headless.time"
  grep -E 'Elapsed \(wall clock\)|Maximum resident set size|File system inputs' "$OUT/headless.time" | sed 's/^[[:space:]]*/  /'
fi

if [[ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]]; then
  echo "== live demo window (8s dwell) =="
  "$BIN" --demo --theme dark >"$OUT/window.stdout" 2>"$OUT/window.stderr" &
  pid=$!
  sleep 8
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "  window process exited early; stderr:"
    tail -5 "$OUT/window.stderr" | sed 's/^/    /'
  else
    pss_kb=$(awk '/^Pss:/{s+=$2} END{print s+0}' "/proc/$pid/smaps_rollup" 2>/dev/null || echo 0)
    rss_kb=$(awk '/^VmRSS:/{print $2}' "/proc/$pid/status" 2>/dev/null || echo 0)
    threads=$(awk '/^Threads:/{print $2}' "/proc/$pid/status" 2>/dev/null || echo 0)
    echo "  pid=$pid  VmRSS=$((rss_kb / 1024)) MB  PSS=$((pss_kb / 1024)) MB  Threads=$threads"
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
else
  echo "== live demo window skipped: no WAYLAND_DISPLAY/DISPLAY in this shell =="
fi

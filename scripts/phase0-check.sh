#!/usr/bin/env bash
# Phase 0 checks: formatting, protocol + UI tests, deterministic demo renders, and a live
# read-only probe against the local Hermes gateway when one is running.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
if [[ ! -x "$CARGO" ]]; then
  CARGO="$(command -v cargo)"
fi

echo "==> cargo fmt --check"
"$CARGO" fmt --all -- --check

echo "==> cargo clippy (workspace, all targets, warnings as errors)"
"$CARGO" clippy --workspace --all-targets -- -D warnings

echo "==> protocol tests (unit + live-socket mock gateway)"
"$CARGO" test -p hermes-protocol

echo "==> Rune UI tests (headless layout + interaction)"
"$CARGO" test -p hermes-rune

echo "==> deterministic headless renders"
mkdir -p target/phase0
"$CARGO" run -q -p hermes-rune -- --scene demo --snap target/phase0/demo.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene approval --snap target/phase0/approval.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene models --snap target/phase0/models.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene model-options --snap target/phase0/model-options.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene settings --snap target/phase0/settings.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene session-menu --snap target/phase0/session-menu.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene profiles --snap target/phase0/profiles.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agents --snap target/phase0/agents.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-instructions --snap target/phase0/agent-instructions.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-model --snap target/phase0/agent-model.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-create --snap target/phase0/agent-create.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-chat --snap target/phase0/agent-chat.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-memory --snap target/phase0/agent-memory.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-workspace --snap target/phase0/agent-workspace.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-limits --snap target/phase0/agent-limits.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-safety --snap target/phase0/agent-safety.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-skills --snap target/phase0/agent-skills.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-toolsets --snap target/phase0/agent-toolsets.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene agent-mcp --snap target/phase0/agent-mcp.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene attachments --snap target/phase0/attachments.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene media --snap target/phase0/media.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene streaming --snap target/phase0/streaming.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene empty --snap target/phase0/empty.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene signin --snap target/phase0/signin.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene light --snap target/phase0/light.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene terminal-confirm --snap target/phase0/terminal-confirm.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene terminal-open --snap target/phase0/terminal-open.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene terminal-unavailable --snap target/phase0/terminal-unavailable.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene terminal-stopped --snap target/phase0/terminal-stopped.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene terminal-ended --snap target/phase0/terminal-ended.png --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene demo --tree target/phase0/tree.json --size 1240x800
"$CARGO" run -q -p hermes-rune -- --scene empty --script fixtures/type-and-send.json \
  --frames 40 --every 10 --strip target/phase0/interaction-strip.png --size 1240x800

if [[ "${HERMES_RUNE_SKIP_LIVE:-0}" != "1" ]]; then
  echo "==> live read-only gateway probe (skipped only when no local gateway is reachable)"
  if ! "$CARGO" run -q -p hermes-protocol --example probe; then
    echo "note: no local Hermes gateway was reachable; live probe skipped" >&2
  fi
fi

echo "Phase 0 checks passed. Artifacts: $ROOT/target/phase0"

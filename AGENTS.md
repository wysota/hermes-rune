# AGENTS.md

Hermes Rune is a native Rust/Rune desktop client for Hermes Agent (currently a Phase 0 spike). It connects to an unmodified Hermes gateway; it never installs, starts, or replaces the gateway. See `README.md` for feature status, scope, and known gaps.

Upstream reference sources (not part of this repo):
- Hermes desktop: https://github.com/NousResearch/hermes-agent/tree/main/apps/desktop
- OpenCode desktop (Rune): https://github.com/anomalyco/opencode/tree/dev/packages/desktop

## Layout and architecture

- Cargo workspace has two packages:
  - `apps/desktop` → binary package `hermes-rune`: Rune views, UI-thread state, Markdown rendering, media, theme, preferences, and headless UI tests.
  - `crates/hermes-protocol` → library `hermes-protocol`: gateway transport/auth, Hermes Desktop config selection, canonical request builders, DTOs, and pure transcript reducer. It has no Rune dependency; keep protocol logic here so it stays testable without the UI.
- Canonical JSON-RPC request shapes live in `crates/hermes-protocol/src/requests.rs`. The gateway rejects unknown keys with `4001 invalid_params`; don't invent or re-add legacy-only keys (`lazy`, `inline_images`, `source:"desktop"`, etc.).
- `GatewayClient::connect` blocks only for the handshake. A dedicated thread owns the Tokio runtime and socket; notifications/server requests reach the UI through a `rune::task::serve` bridge and `AppHandle::update`. Never perform blocking RPC/socket work on the UI thread.
- Transcript/event handling is a pure reducer in `crates/hermes-protocol/src/timeline.rs`; UI-level state/reducer tests are in `apps/desktop/src/state.rs`. Rune headless interaction tests are in `apps/desktop/src/ui_tests.rs`.
- `crates/hermes-protocol/src/auth.rs` owns remote login/cookies/tickets and REST session listing. Credentials, cookies, and tickets must stay in memory only — never logged, displayed, or written to preferences.

## Commands

Run from the repo root:

```sh
# Full check: fmt check, both test suites, deterministic headless renders, optional live probe
./scripts/phase0-check.sh
HERMES_RUNE_SKIP_LIVE=1 ./scripts/phase0-check.sh   # skip the local gateway probe

# Individual checks
cargo fmt --all -- --check
cargo test -p hermes-protocol    # unit + mock-gateway/remote-auth integration tests; no real gateway needed
cargo test -p hermes-rune        # state, Markdown/media/preferences, and headless Rune UI tests
cargo test -p hermes-protocol <test_name>   # single test filter

# Offline demo window (fixtures only; no gateway or model calls)
cargo run -p hermes-rune -- --demo

# Deterministic headless render (no display server required)
cargo run -q -p hermes-rune -- --scene demo --snap target/demo.png --size 1240x800

# Headless accessibility tree and scripted interaction
cargo run -q -p hermes-rune -- --scene demo --tree target/tree.json --size 1240x800
cargo run -q -p hermes-rune -- --scene empty --script fixtures/type-and-send.json \
  --frames 40 --every 10 --strip target/interaction-strip.png --size 1240x800
```

- Canonical headless scene list is in `scripts/phase0-check.sh`; `--scene`/`--snap`/`--tree`/`--script` are handled by Rune's tooling parser, not `main.rs`'s `parse_cli`.
- Live app launch (no `--demo`) follows the Hermes Desktop connection in `$HERMES_HOME/gateway-connections.json` (normally `~/.hermes`), falling back to local `hermes gateway attach --json`. `--local` forces local attach; `--url` overrides with an explicit remote gateway. It can use the user's real gateway/credentials and send real prompts if driven interactively — prefer `--demo` or headless tests unless a live check is requested.
- `crates/hermes-protocol/examples/probe.rs` is a read-only live probe. `live_smoke.rs` requires `--confirm` and sends a real prompt; don't run it casually. Remote examples take credentials from environment variables where documented, never argv.

## Repo quirks

- Toolchain is pinned to Rust `1.99.1` (`rust-toolchain.toml`), edition 2024. `.cargo/config.toml` sets `git-fetch-with-cli = true` for reproducible Rune git fetches.
- All `rune*` workspace dependencies are pinned to the same git revision in root `Cargo.toml`. Bumping Rune means updating all pins together and re-running the headless checks. There is no vendored Rune fork.
- `apps/desktop/src/main.rs` has `#![forbid(unsafe_code)]`; keep `hermes-rune` free of unsafe code.
- Only non-secret preferences are persisted, atomically to `$HERMES_RUNE_CONFIG_DIR/preferences.json` or `$XDG_CONFIG_HOME/hermes-rune/preferences.json`.
- `.gitignore` ignores `*.png` except `docs/assets/*.png` and `fixtures/*.png`; generated renders belong under `target/`.

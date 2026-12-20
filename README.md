# Hermes Rune — Phase 0 spike

A native Rust desktop client for **Hermes Agent**, built on [Rune](https://github.com/anomalyco/rune) — the same native UI framework behind OpenCode's Rune desktop client. It lives outside the Electron app and talks to the unchanged Hermes gateway.

> **Phase 0 only.** This proves the transport, the rendering model and the feel of the core chat loop. It is not a feature-complete replacement for Hermes Desktop. See [Scope and known gaps](#scope-and-known-gaps).

![Demo scene](docs/assets/demo.png)

## What the spike does

- Attaches to the local Hermes host gateway by running `hermes gateway attach --json` and dials the one-use ticket over the WebSocket subprotocol the CLI returns. It never installs, starts or replaces the Hermes runtime.
- Can dial an explicit remote gateway (`--url`), including reverse-proxy path prefixes and `wss://`:
  - **Username/password sign-in:** an `--url` without a token probes `/api/status` and `/api/auth/providers`. If readable Hermes Desktop session cookies exist for that host they are imported first and the app connects without prompting; otherwise a sign-in card appears, the client logs in, receives session cookies and mints one-use WebSocket tickets for each dial. The Rune login is kept in memory for this run only (never logged or written to disk) so a restarted gateway — whose basic-auth cookies may be invalidated — can be re-authenticated automatically without showing the sign-in card again.
  - **Static deployment token:** pass `--token` / `--token-env` / `HERMES_RUNE_TOKEN` for a gateway configured with `HERMES_DASHBOARD_SESSION_TOKEN`; the token rides `?token=` on the WebSocket.
  - OAuth/OIDC browser sign-in is not implemented in the Rune client; a gateway offering only those providers gets a clear error suggesting a session token or Hermes Desktop.
- Speaks the gateway's current **canonical session-authority contract**: `gateway.ready`, `client.capabilities`, heartbeat ping/pong, request/response correlation, notifications, and execution-generation-fenced prompts. The exact request shapes are centralised in `crates/hermes-protocol/src/requests.rs` and tested, because the canonical dispatcher rejects unknown keys with `4001 invalid_params`.
- Lists stored sessions from the authoritative paginated REST endpoint (`/api/sessions?order=recent&exclude_sources=cron`, with a **Load more sessions** control driven by the returned total). Remote gateways use their signed-in cookie/token credentials; local attach mints a single-use same-user `native-http` ticket per request on the gateway's private control socket (`X-Hermes-Gateway-Ticket`), the same bootstrap Hermes Desktop uses for local REST calls. If the local control socket/ticket is unavailable the client falls back to profile-scoped `session.list` / the WebSocket `projects.tree` preview. Selecting a session loads the durable transcript with `session.history`, then hydrates full tool results (such as `vision_analyze`'s analysis text and terminal output) from authenticated REST transcript rows (`/api/sessions/{id}/messages`) because the compact history projection omits most tool result bodies; the live agent is built lazily only when you send the first prompt.
- Streams an assistant reply from `message.delta` / `message.complete`, renders Markdown natively (headings, paragraphs, emphasis, inline code, lists, quotes, pipe tables, fenced code with syntax highlighting) and shows tool activity as compact `tool.start` / `tool.progress` / `tool.complete` rows grouped into collapsible agent-action runs with an animated disclosure header (`Worked for 4m 41s`). Groups start collapsed; a newly arrived live action briefly fades in as a separate row or inline after the header, then fades out/hides into the collapsed group (configurable in Settings). Each action row can expand to show its content: terminal command, stdout/stderr output and exit code, image-analysis image + analysis text, or a generic result body.
- **Window zoom:** `Ctrl+=` / `Ctrl++` zooms in, `Ctrl+-` zooms out, and `Ctrl+0` resets to 100% on a browser-style ladder (25%–500%). The shortcuts work while the composer is focused and zoom the whole Rune view through `Cx::zoom`.
- The chat transcript has an always-visible vertical scroll bar whenever messages overflow (built with `rune-kit-core`'s scroll bar over the transcript viewport, styled from the Light/Dark palette); the thumb drags, the track pages/jumps, wheel scrolling chains normally, and the bar exposes scrollbar accessibility semantics.
- **Multiple profiles / bots:** on connect the client reads `profiles.list` and exposes a profile selector in the sidebar (Hermes default plus named bots such as Karolina/Orchestrator/Programmer/Scribe on a real gateway). The active profile is sent on every profile-scoped RPC through a shared client profile scope (`session.create/resume/history/list`, `prompt.submit`, `session.steer/redirect/interrupt`, `session.mutate`, `approval.respond`, `config.set`, `model.options`, `image.*`, `file.attach`, `profiles.list`, `projects.tree`), and on `/api/fs/read-data-url` media reads. Switching profiles reloads that bot's session list (named profiles use profile-scoped `session.list`), model catalog, session policy and media; the choice is persisted in preferences.
- **Session management & slash commands:** sidebar search filters sessions by title/preview/id. Session rows label their source and, for sessions created on a messaging platform (Discord, Telegram, Slack, WhatsApp, Matrix, Signal, Teams, WeChat, email and other channels), show a small monochrome platform brand glyph or letter monogram beside that metadata, matching Hermes Desktop; local desktop/CLI/cron sessions stay unbadged. While the agent is working on a session (the selected turn is busy, or the gateway reports the row as running/active), that session entry shows an animated activity spinner beside its title and exposes a "working" accessible label. The selected session has a compact **`···` actions menu** (instead of an overflowing button row) with **Rename…**, **Branch**, **Compact**, **Copy ID**, **Archive**, and destructive **Delete**; renaming edits the title inline in that session row (Enter saves, Escape cancels) and the delete confirmation opens directly under that session entry rather than above the list, using canonical revision/generation-fenced `session.mutate` operations (`rename`, `branch`, `compress`, `archive`, `delete`, with a narrow direct-`session.delete` fallback only for a method-not-found answer); active sessions clear their transcript when archived/deleted. Composer slash commands include `/undo`, `/retry`, `/branch`, `/compact [focus]`, `/rename <title>`, `/archive`, `/delete`, and `/help`.
- **Guarded model confirmation:** when `session.mutate {operation:"model"}` answers `confirmation_required`, the client shows an explicit warning card with the gateway message and Confirm/Cancel actions. Confirming resends the same switch with the gateway's one-time `payload.confirm` token; cancelling writes nothing. It never auto-confirms.
- **Composer attachments:** a `+ Attach` picker (Rune's native file dialog via the `native-file-dialog` feature: AppKit `NSOpenPanel`, Win32 `IFileDialog`, or the Linux XDG portal), drag/drop anywhere on the window, and clipboard paste (images and copied files) stage attachments in the composer. Chips show an image thumbnail, filename, size, loading/error state, and a remove button. At send time the client reads local files (16 MB limit), uploads images by value with `image.attach_bytes`, stages other files by value with `file.attach`, prepends the returned `@file:` reference to the prompt, and clears/restores the chips on success/failure. Tray icons in the composer show the staged files before send.
- **Busy-turn input:** while a reply is streaming the composer stays editable. **Queue** submits a follow-up through `prompt.submit` for the next turn; **Steer** calls `session.steer` (falling back to queueing when the runtime rejects a live steer); **Stop** keeps the generation-fenced interrupt. `Cmd/Ctrl+Enter` queues while busy.
- **Message actions:** **Copy** is available on user and assistant/markdown replies. The latest user message has **Edit** (loads it into the composer with an edit banner and Cancel) and the latest assistant reply has **Regenerate**; both use a revision/generation-fenced `session.mutate {operation:"rewind", payload:{target_message_id}}` followed by a fresh `prompt.submit`, updating the transcript and durable row id from the receipts.
- **Preference persistence:** non-secret preferences (active profile, appearance, preferred model/provider, reasoning effort, Fast mode, new-action preview style) save atomically to `$XDG_CONFIG_HOME/hermes-rune/preferences.json` (or `$HERMES_RUNE_CONFIG_DIR/preferences.json`) and load on startup. Passwords, cookies, tickets and tokens are never written there.
- **Agent appearance (avatars, colors, titles):** profile/bot rows read Hermes Desktop's `ui_meta["hermes-bots"]` (`title`, `color`, `shape`, `imageKind`, `custom`) and `has_avatar` from `profiles.list`, and render the original 256-cell cyanotype agent artwork orb (embedded 16×16 WebP cell pack converted from Hermes Desktop's `agent-avatars-sheet.avif`) or an uploaded circular photo. The eight Hermes color masks map from the profile's `color` (or deterministic per-name hue; default brand blue), `orb:<0..255>` / `orb:<n>:inv` shape tokens and default index 30 for Hermes are honoured, and display titles follow `ui_meta` title → `display_name` → canonical name. **Manage agents…** in the profile picker opens an Agents & bots panel with the roster, avatar preview, name editor, 8 color masks, 16×16 artwork grid, Invert, Random, Upload photo (center-cropped/resized to 256 PNG) and Remove photo. Writes merge into `ui_meta["hermes-bots"]` (stripping data URLs) through profile-routed `profiles.configure` with `ui_meta_expected_revisions` CAS retry (3 attempts), store/clear the gateway avatar via `profiles.set_asset`, fetch via `profiles.get_asset`, and roll back on failure. Avatar photo data URLs are cached in memory only, never in preferences.
- **Agent management, SOUL.md and model pin (Phase 2):** the Agents & bots screen is a full-window configuration page (replacing the chat area like OpenCode's settings page) with a left sidebar containing **Back to application**, agent search, the roster with **New agent**, and grouped navigation (General, Instructions, Model, plus the behavior/safety/capability pages below) for the selected agent. General offers create/duplicate (choose a fresh profile or clone any roster profile, with optional initial `SOUL.md`), canonical rename of non-default agents (the builtin `default` rename only changes its display name), guarded delete with confirmation, and a local preference for the default agent used on startup and generic New chat; default agents cannot be deleted (`profiles.create` and `PATCH`/`DELETE /api/profiles/{name}` use profile-routed WebSocket RPCs and authenticated REST respectively, with persisted-login cookie renewal for remote sign-in and purpose-scoped `native-profile-create` / `native-profile-registry` local tickets). Instructions edits `SOUL.md` through `profiles.configure {soul}` with per-profile load on selection, dirty tracking, character count, Save and Cancel; an older gateway that ignores `soul` on `profiles.create` is followed by a `profiles.configure` soul write. Model lists come from profile-scoped `model.options`, pin via `profiles.configure {provider, model}`, and honour `confirm_required` with an explicit confirmation card before resending `confirm_expensive_model: true`.  Each agent loads its own snapshot via `profiles.describe`; stale replies are discarded when the selection changes.
- **Agent configuration pages (Phase 3):** the Agent configuration sidebar adds **Chat**, **Memory**, **Workspace**, **Limits** and **Safety** pages plus **Skills**, **Toolsets** and **MCP servers** under Capabilities. General gains an editable agent **description** saved through `profiles.configure {description}` with dirty tracking, character count, Save/Cancel and per-profile loading. The five behavior/safety pages load the effective profile config from authenticated profile-scoped `GET /api/config?profile=…` and field metadata from `GET /api/config/schema?profile=…` (the same profile routing, remote cookie renewal and local purpose tickets as profile REST), then render curated agent fields with gateway-supplied types, descriptions and select options: toggles, searchable select menus, numeric/text inputs and one-item-per-line lists. Edits stay in a local draft with validation, Cancel and a single **Save changes** action that deep-merges only changed dotted keys through `PUT /api/config?profile=…` (no full-config overwrite and no secret display). Skills/Toolsets/MCP load from `profiles.describe` (`skills`, `toolsets`, `toolsets_pinned`, `mcp_servers`) and save replace-semantics lists through `profiles.configure {disabled_skills}` / `{enabled_toolsets}` / `{enabled_mcp_servers}`; toggling a toolset pins an explicit selection, **Use platform default** clears the pin with an empty list, and changes report per-section `applied` results with busy/dirty/cancel states.
- **Settings:** the sidebar **Settings** button opens a full-window preferences page in the OpenCode style, with a left sidebar containing **Back to application**, section search, and **Preferences / Connection / Models / Privacy & data** navigation; the right pane shows the selected section as title/description rows in a rounded card. Preferences holds **Appearance** (System / Light / Dark, applied immediately and persisted) and **Agent actions** (Separate row / Inline preview for new live actions in collapsed groups); Connection shows host, active profile/bot, session-list source and Refresh profiles; Models has editable controls for choosing the preferred model from the gateway catalog, the default reasoning effort, and default Fast mode, plus Clear model preferences; Privacy & data shows the preferences path, media-cache count, in-memory secrets note, Clear media cache and Reset saved preferences. The panel never displays credentials; clearing media drops only in-memory decoded media.
- Renders inline **`MEDIA:` attachments** in assistant replies: image paths (PNG/JPEG/GIF/WebP/BMP/SVG/AVIF/ICO) are decoded through Rune's `ImageCache` and shown as rounded image cards in the transcript; other files render as a file card. Hovering a chat image (or focusing its action) reveals a **download icon button** over the top-right of the image; clicking it opens Rune's native Save dialog and writes the original fetched bytes. Local-attach gateways read the local file directly, while remote gateways fetch it through the authenticated `/api/fs/read-data-url` route (with the same in-memory re-login retry as the REST session list). Loading and failures show inline placeholders with the filename and reason instead of leaking the raw `MEDIA:` line; fenced code examples stay literal.
- Handles approvals in both gateway dialects: the canonical `approval.request` event is answered with `approval.respond` using its `prompt_id` and `execution_generation`; a legacy `approval` server request is answered on its JSON-RPC id. Unsupported prompts that could otherwise hang the owner are answered safely (canonical clarify questions are skipped with an empty answer; unsupported server requests get `-32601`; stale/duplicate canonical approvals are denied).
- Stops an admitted turn with generation-fenced `session.interrupt`.
- Shows the active provider/model as a chip inside the composer and opens an anchored searchable **model popup** above the chat box (`Esc` or click outside to close), in the style of the original Hermes and OpenCode menus. The popup lists recent picks plus configured providers from `model.options {explicit_only:true}` with their warnings (for example an expired key); a **Refresh** button requests `refresh:true` to bust the gateway's provider-model cache.
- A second **options combo** sits beside the model chip in the composer and shows the current model's active setting (`Med`, `High · Fast`, etc.). Its popup opens above the composer with **Thinking** (when the model reports reasoning and can disable it), **Fast** (only when the model reports `capabilities.fast`), and the **Effort** ladder (Minimal, Low, Medium, High, Extra High, Max, Ultra, filtered to that model's declared `reasoning_efforts`). The controls come from the exact `capabilities` entry returned by `model.options` for the currently chosen model; when the model changes the combo and popup immediately recalculate, and a model reporting no adjustable options shows a disabled **No options** combo instead of fabricated controls. For an existing idle session, effort is written with revision/generation-fenced `session.mutate {operation:"reasoning"}` and Fast with session-scoped `config.set {key:"fast"}`; for a new chat, picks are sent on canonical `session.create` (`reasoning` / `service_tier`).
- A pick on a new chat is sent on canonical `session.create`; a pick on an existing idle conversation is applied with revision/generation-fenced `session.mutate {operation:"model"}`, and the session is resumed first if it was only being viewed from history. The picker is disabled during a turn. A guarded model that answers `confirmation_required` is never auto-confirmed: the warning message is shown in a Confirm / Cancel card, and confirming resends the same switch with the gateway's one-time `payload.confirm` token. The last successful pick in a run becomes the starting model for later new chats.
- Reconnects automatically after an unexpected socket drop: up to ten attempts over roughly a minute with capped backoff (0.5 s, 1 s, 2 s, 3 s, 5 s, 8 s, then 10 s), with a **Retry** button available in the reconnect banner. Transient failures (gateway restarting, connection refused, 429/5xx, invalid ticket response) stay in the retry loop; only an actual credential rejection returns to the sign-in card. On a successful reconnect the selected conversation is reattached with a full canonical `session.resume` snapshot — transcript, running state, execution generation, outstanding approval/clarify prompts — followed by `session.events.since` using the snapshot's `last_sequence`/`replay_epoch` to replay every event published after the snapshot watermark. Live frames that arrive while the replay is in flight are held and merged after the replay with monotonic `seq` deduplication (no gap and no duplicate delta); a truncated replay shows a clear warning that some events may be missing and the session should be reopened, and an epoch change resets the watermark. If attempts are exhausted, **Retry** reconnects and reattaches the same session.
- Before the gateway accepts the connection, the main pane shows a centered **Connecting** label with an animated spinner instead of the chat window (held at least briefly on startup so fast gateways still show feedback, and kept through the first session-list fetch so the empty-chat welcome never flashes before the selected transcript loads); disconnected sessions show a **Disconnected** placeholder with retry. It also shows connection errors, session errors up to a 320-character message, and a manual **Retry** that mints a fresh attach/ticket. A dropped socket never leaves a spinner claiming to be connected.
- Ships deterministic demo scenes and headless tests (PNG snapshots, element tree, scripted clicks, accessibility-key lookups).

## Quick start

Prerequisites:

- Rust **1.99.1** (pinned in `rust-toolchain.toml`); install with rustup if needed.
- Linux runtime libraries for Rune: `libxkbcommon0`, `libwayland-client0`, and a Vulkan driver for GPU rendering. Headless `--snap` needs no display server.
- For live mode, either a running Hermes host gateway (with a working `hermes gateway attach --json`) or a Hermes Desktop connection registry with a selected remote gateway.
- Network access on the first build: Rune is pinned by git revision (currently `0e61c4de061e8d85c019e6d0dadb157b7c6bf359`, on Rune's `dev` branch).

```sh
cd /home/wysota/Dokumenty/projekty/hermes-rune

# Offline demo: fixtures only, no gateway, no model calls
cargo run -p hermes-rune -- --demo

# Live with no destination flag: follow Hermes Desktop's selected connection.
# In this setup that is the saved remote http://192.168.1.146:9119, so no --url is needed.
cargo run -p hermes-rune

# Force the local host gateway instead, even if Hermes Desktop selects a remote
cargo run -p hermes-rune -- --local

# Live local with an explicit Hermes CLI path
cargo run -p hermes-rune -- --local --hermes-bin /home/wysota/.local/bin/hermes

# Explicit remote overrides the Hermes Desktop selection:
#   --url without a token probes the gateway, reuses Hermes Desktop cookies if readable,
#   then otherwise shows a username/password sign-in card.
cargo run -p hermes-rune -- --url 'http://192.168.1.146:9119'

# Remote gateway using a provisioned deployment token (no sign-in card):
HERMES_RUNE_URL=https://hermes.example.com/hermes \
HERMES_RUNE_TOKEN=... \
cargo run -p hermes-rune

# Headless remote sign-in check (credentials come from environment variables, never argv)
HERMES_REMOTE_URL='http://192.168.1.146:9119' \
HERMES_REMOTE_USERNAME=... HERMES_REMOTE_PASSWORD=... \
cargo run -q -p hermes-protocol --example remote_sign_in
```

Useful flags: `--local`, `--theme dark|light|system`, `--token-env VAR`, `--help`. `HERMES_RUNE_URL`, `HERMES_RUNE_TOKEN`, `HERMES_BIN`, and `HERMES_HOME` are honoured. A token passed as `--token` is visible in the process list; use only for throwaway testing.

### Connection selection (no `--url` required)

Destination precedence is:

1. `--url` on the command line (or `HERMES_RUNE_URL` when no flag is given).
2. Otherwise, unless `--demo` or `--local` is set, the connection Hermes Desktop would open on launch from `$HERMES_HOME/gateway-connections.json` (normally `~/.hermes/gateway-connections.json`):
   - when `launchMode` is `last-used`, the `lastUsed` connection; otherwise `primary`;
   - a selected `remote` entry becomes the gateway URL (reverse-proxy paths and `ws(s)://` are accepted); in `oauth`/interactive mode the client then reuses readable Hermes Desktop cookies or shows the sign-in card; in `token` mode a plaintext token envelope is used when present (a `safeStorage` envelope cannot be decrypted by a separate process);
   - a selected `local` entry or a missing/malformed registry falls back to `hermes gateway attach --json`;
   - a selected `cloud` or `ssh` entry is reported as unsupported with advice to pass `--url` or `--local`, rather than silently dialling a different backend.
3. `--local` forces the local attach path.

Only non-secret selection fields (`primary`, `launchMode`, `lastUsed`, connection `kind`/`url`/`authMode`/label) and a readable plain token envelope are consumed from the registry.

### Remote authentication details

`--url` alone never guesses credentials. The client:

1. `GET {base}/api/status`; if `auth_required` is false it dials `/api/ws` directly.
2. `GET {base}/api/auth/providers`; picks the password-capable provider (preferring `basic`).
3. On **Sign in**, `POST {base}/auth/password-login` with `{provider, username, password}`; the gateway sets session cookies in an in-memory cookie jar.
4. `POST {base}/api/auth/ws-ticket` (cookie-authenticated) and dials `ws(s)://{base}/api/ws?ticket=…`. This is the native remote-gateway ticket used by Hermes Desktop; `/api/webapp/socket-ticket` is for Webapp pages and can answer 404 on a gateway listener surface.
5. On reconnect, mints a fresh one-use ticket from the same cookie session. If the gateway answers 401/403 (or redirects to login) because it restarted and invalidated its signing cookie, the client signs in again once with the retained in-memory login and retries. Only if that re-login is actually rejected does **Retry** return to the sign-in card.
6. If the gateway is simply unreachable or still restarting, the ticket request / WebSocket dial raises a retryable transport error; the automatic reconnect loop keeps trying with backoff.

### Reusing an existing Hermes Desktop sign-in

Before showing the sign-in card on first connect, the client tries to reuse the login already saved by Hermes Desktop:

- On Linux, Hermes Desktop stores the remote gateway session in Chromium's cookie SQLite file at `~/.config/Hermes/Partitions/hermes-remote-oauth/Cookies`. On this machine the relevant rows are plaintext `value` cells for `hermes_session_at`, `hermes_session_rt` and `hermes_session_provider` for host `192.168.1.146`.
- The client reads that database read-only, only for the target host, and only cookies whose names contain `hermes_session_at`, `hermes_session_rt` or `hermes_session_provider`. It uses them to mint `/api/auth/ws-ticket` and connect. No unrelated site cookies are read. `HERMES_RUNE_HERMES_COOKIE_DB` can point at a different cookie DB.
- If the database is absent, locked, encrypted (`encrypted_value` instead of a readable `value`), or the cookies are rejected, the client falls back to the sign-in card.
- An imported Hermes session has no retained password. It survives token refresh and ordinary reconnects, but if the gateway restarts and invalidates that cookie, the client returns to the sign-in card. Signing in through the Rune card retains the login in memory for the run so that case re-authenticates automatically.
- `cargo run -q -p hermes-protocol --example import_probe -- --url http://host:9119` checks cookie import + ticket + session listing without printing secrets.

The login stays in process memory for the run so restarts can be survived without re-entering credentials; it is never logged, displayed after entry, or written to disk. Restarting the Rune app itself requires signing in again. (On the gateway, setting a persistent `HERMES_DASHBOARD_BASIC_AUTH_SECRET` would also keep cookies valid across restarts; the client no longer depends on that.) HTTPS/WSS with a valid certificate is recommended outside a trusted LAN/VPN.

### Headless checks and screenshots

Rune's tooling runs the real layout and renderer without opening a window:

```sh
# Deterministic demo scenes (no network; scenes force their own fixture state)
for scene in demo approval streaming empty light disconnected; do
  cargo run -q -p hermes-rune -- --scene "$scene" \
    --snap "docs/assets/$scene.png" --size 1240x800
done

# Accessibility/element tree and scripted clicks
cargo run -q -p hermes-rune -- --scene demo --tree target/tree.json --size 1240x800
cargo run -q -p hermes-rune -- --scene empty \
  --script fixtures/type-and-send.json --frames 40 --every 10 \
  --strip target/interaction-strip.png --size 1240x800

# Read-only live connectivity probe (no prompts sent)
cargo run -q -p hermes-protocol --example probe

# Everything, with generated artifacts under target/phase0
./scripts/phase0-check.sh
```

The scenes are `demo` (dark, rich Markdown + tool rows), `light`, `connecting` (pre-connect spinner placeholder), `approval` (open approval card), `models` (anchored model popup above the composer), `model-options` (composer options combo with the Thinking/Fast/Effort popup open), `settings` (full-window Settings page open), `session-menu` (selected session's `···` actions menu open), `profiles` (profile/bot switcher popup open), `agents` (full-window Agent configuration page — General — with sidebar roster/search/navigation and appearance, rename/duplicate/delete/default controls), `agent-instructions` (Instructions page editing SOUL.md), `agent-model` (Model page with per-provider model pin choices), `agent-create` (New agent form), `agent-chat`, `agent-memory`, `agent-workspace`, `agent-limits`, `agent-safety` (schema-driven Chat/Memory/Workspace/Limits/Safety config pages), `agent-skills`, `agent-toolsets`, `agent-mcp` (Skills/Toolsets/MCP capability pages), `attachments` (composer with an image + file attachment chip), `media` (assistant `MEDIA:` image rendered inline with a caption), `streaming` (open delta segment with Stop available), `empty` (new-chat welcome), `signin` (remote username/password card), and `disconnected` (offline state with Retry).

## Architecture

```text
apps/desktop  (binary: hermes-rune)
  Rune views, widget composition, palette, Markdown blocks, syntax spans
  UI-thread state + actions; background RPCs land via AppHandle::update
        │
        ▼
crates/hermes-protocol  (no Rune dependency)
  attach.rs   hermes gateway attach / remote URL + token resolution
  auth.rs     remote status/providers probe, password sign-in, cookie session, socket tickets, REST session list
  requests.rs canonical JSON-RPC param builders
  client.rs   Tokio task on a dedicated thread; JSON-RPC over WebSocket; notices
  model.rs    serde models for the contract subset used by Phase 0
  timeline.rs pure history + event reducer (tested without UI or network)
        │
        ▼
Hermes host gateway (unchanged)  ──  hermes serve / gateway process
```

- **One Rune process.** The core UI has no Chromium, no Node, no DOM and no WebView. The only extra OS processes in live mode are the ones Hermes already runs (the gateway) and, briefly, the `hermes gateway attach` CLI that mints the ticket.
- **Interactive smoothness.** Use the release binary (`cargo run --release -p hermes-rune` or `target/release/hermes-rune`) for day-to-day use; a debug build runs Rune unoptimised and is noticeably slower. The dev profile now compiles dependencies (Rune, text/layout, highlighting) with `opt-level = 2` and workspace crates with `opt-level = 1`, and unchanged transcript entries are memoised with `rune::memo` so typing or streaming deltas do not re-parse Markdown or re-highlight unchanged messages.
- **Double boundary retained.** Renderer/UI state owns presentation; the Hermes gateway owns sessions, transcripts, tools and model calls. The Rune client caches and reduces events, it does not reimplement agent behaviour.
- **Single use of approved credentials.** Local attach returns `url` + `protocols` (protocol name and one-use ticket) from the CLI; the protocol crate puts those protocols in `Sec-WebSocket-Protocol`, never in the URL. For token-authenticated remotes the token is a `?token=` query over `ws(s)://…/api/ws`. For password remotes, the HTTP cookie session mints a fresh 30-second one-use `?ticket=` per WebSocket dial; neither the password nor the ticket is displayed or logged. URL logs and UI always use the redacted form.
- **Thread model.** `GatewayClient::connect` blocks only through the handshake. A dedicated thread owns a Tokio current-thread runtime and the socket; `request()` sends work there and waits on a bounded reply channel. Notifications and server requests arrive on a channel consumed by a `rune::task::serve` bridge, which calls `AppHandle::update`. Blocking RPCs never run on the UI thread.
- **Turn flow (canonical contract).**
  1. Selecting a session calls `session.history` plus read-only REST transcript rows to hydrate omitted tool results — no agent build.
  2. Sending calls `session.resume {source:"gui", defer_history:true, omit_messages:true}` for an existing session or `session.create {source:"gui", request_id}` for a new chat, then `prompt.submit {session_id, text, submission_id}` under a session/connection generation guard. All three request shapes are canonical-owner shapes; legacy-only keys such as `lazy`, `inline_images` or `source:"desktop"` are deliberately absent.
  3. The resume/create snapshot and event envelope supply `execution_generation`; stale-generation events are discarded and `message.complete` closes the turn.
  4. A `message.delta` opens one assistant segment; `tool.start` closes it so later text becomes a new segment after the tool row.
  5. A canonical `approval.request` event becomes a card and is answered with `approval.respond {session_id, execution_generation, prompt_id, choice}`. A legacy `approval` server request is answered on its JSON-RPC id instead. Stale or overlapping canonical approvals are denied automatically so the owner never waits on a card that is not shown.
  6. `session.interrupt` carries the current `execution_generation`. The Stop button only becomes available after `prompt.submit` has acknowledged admission.
- **No Rune fork.** Rune, `rune-highlights` and `rune-kit-core` are pinned together to one immutable `dev` revision. No Rune source is vendored or patched.

## Verification

| Check | How | Result |
|---|---|---|
| Protocol, canonical param + transcript unit tests | `cargo test -p hermes-protocol` | 47 unit tests: endpoint resolution/redaction, canonical create/resume/submit/interrupt/reattach/model/reasoning/fast/rewind/steer/attachment/session-management/profile/events-since params (including Phase 2 create/soul/model-pin builders), profile allowlist injection, local ticket purpose selection for profile REST, Hermes Desktop registry selection (`primary`/`last-used`, local/remote/unsupported kinds, plain vs safeStorage token), DTO tolerance (including model capabilities, profiles and session policy info), tree flattening, transcript reduction, streaming/tool/approval parsing, tool-action grouping/duration timing, args/result capture and REST tool-result hydration, media data-URL/base64 encoding-decoding and local media size/error handling; profile-describe capabilities and config-schema tolerant parsing; Phase 3 description/skills/toolsets/MCP builders |
| Live-socket mock gateway | `crates/hermes-protocol/tests/gateway_roundtrip.rs` | 6 tests: full handshake → event → RPC while streaming → legacy server `approval` request answered → close; unsupported request auto-refusal; close before ready; abrupt socket-drop reconnect → `session.resume` → profile-scoped `session.events.since` replay of missed deltas/completion; explicit profile routing for `profiles.configure`/`profiles.set_asset` appearance writes and result parsing; profile-scoped `profiles.create` + soul/model/description/skills/toolsets/MCP `profiles.configure` (including `confirm_required` then `confirm_expensive_model: true`) and `profiles.describe` capabilities parsing |
| Remote sign-in + REST session flow | `crates/hermes-protocol/tests/remote_sign_in.rs` | 15 tests against local mocks: status/provider probe, password login with proxy prefix, cookie-bound ticket mint, paginated REST session list with cookies, expired-cookie transparent re-login with retained credentials (also for profile management REST), transient 503 not treated as an auth failure, Hermes Desktop cookie-DB import (only matching host + Hermes session cookies), token-header session list and profile rename/delete REST, scoped partial config GET/PUT with `?profile=`, invalid credentials message, OAuth-only refusal, open-gateway skip, plus local same-user control-socket `native-http` tickets per paginated REST request (direct socket and validated pointer socket, profile home binding, non-loopback origin refusal) |
| Markdown/highlighter + media + preferences + state + Rune layout tests | `cargo test -p hermes-rune` | 126 tests: 11 Markdown/highlighter (including pipe tables with alignment, escaped pipes, streaming partial rows, `MEDIA:` blocks vs fenced examples, Unicode bullet markers), 3 `MEDIA:` parser/helper tests (quoted/spaced paths, prose boundaries, non-image detection, async decode fingerprint), 4 tool-content extraction tests (terminal output/exit code, vision analysis image+text from object and JSON-string results, generic JSON results), 1 preference round-trip test, 7 agent-avatar helper tests, 2 session-source badge tests (messaging platform mapping incl. monograms, local sources unbadged, labels/title-case fallback), 41 state/reducer (approvals, stale generation, sign-in validation, snapshot reattach incl. revision/model/policy, reconnect replay/gap-fill/dedupe/truncation/epoch reset/error buffer flush, load-more gating, reconnect wait protection, model picker/new-chat preference, default-agent preference round-trip, per-model capabilities, attachments, queue/steer, edit/regenerate, profiles, session search/rename/archive/delete/slash commands, model confirmation, turn completion, Phase 2 per-profile SOUL/model loading, create/duplicate/rename/delete/default protection and name validation, Settings section/search reset, Phase 3 description/skills/toolsets/MCP draft/save/cancel and schema-driven config load/edit/validate/demo persistence), 57 headless Rune interaction tests (including the pre-connect spinner view, session-row working spinner, messaging session source badges, chat image hover-download saving original bytes, Settings preferred-model/reasoning/Fast editing and agent config text input typing, inline session rename/delete placement and zoom keyboard shortcuts, historical vision-analysis REST hydration, the anchored model popup, composer options, inline media, table grid rendering, collapsed-by-default animated tool-action groups, fade-in/out separate and inline new-action previews with expiry, expandable terminal and image-analysis action content, attachments, edit banner, message actions, busy queue/steer/stop, profile picker, full-window Settings and Agent configuration pages with back-to-application and search, agent appearance editor color/orb/invert edits, Instruction page save/cancel/character count, Model page pin + confirmation card, description editor, schema-driven Chat/Memory fields with select menus and validation, Skills/Toolsets/MCP toggles, create/duplicate/rename/delete/default dialogs, sidebar search/actions, guarded confirmation card, and the transcript scroll bar) |
| Agent configuration contract (Phase 3) | protocol unit/mock + Rune state/UI tests | `profiles.describe` skills/toolsets/MCP parsing, `profiles.configure` description/skills/toolsets/MCP frames, scoped `GET/PUT /api/config?profile=…` with token header and schema parsing, curated field parsing/validation/nested partial writes, draft/cancel/save and demo persistence; live profile writes were not run |
| Live local attach | `cargo run -p hermes-protocol --example probe` | verified against the running gateway on this machine; 20 server-request capabilities, 5 rows from `projects.tree` |
| Live canonical turn + replay RPC | `cargo run -p hermes-protocol --example live_smoke -- --confirm` | re-verified after this phase: hidden session created through `session.create`, one prompt admitted (`queued`), 16 events received (`message.start`, `agent.step`, `thinking.delta`, `agent.print`, `status.update`, `session.usage`, `message.complete`), then `session.resume` reported the snapshot watermark (`last_sequence=17`) and `session.events.since {last_seen:17, replay_epoch}` returned the canonical result (`events=0`, `latest_seq=17`, `truncated=false`, epoch present), and canonical `session.mutate {operation:"delete"}` retired the hidden session (`revision=2`, `generation=1`; no fallback prune needed). The configured OpenCode Go provider again rejected the request with **HTTP 401 (expired API key)**, so the completed message was the provider error, not a model answer. |
| Live app window | release/debug binary launched under the session's Wayland display, for both demo and live attach | process stayed alive; the live window showed an established TCP connection to the gateway; no error output. Visual states were checked through headless renders, not by GUI automation. |
| Remote transport | token URL/scheme unit tests + the mock WebSocket and mock sign-in servers | token and password-sign-in flows verified against local mocks; real credentials were not entered by the agent |
| Live remote gate | `cargo run -q -p hermes-protocol --example remote_sign_in` against the configured remote + the app run by the user | probe reached the real remote and reported `auth_required=true`, provider “Username & Password”; an intentionally wrong password produced the remote's `Invalid username or password.` error. The user then signed in through the app and confirmed basic agent communication works. |
| Live Hermes Desktop cookie import | `cargo run -q -p hermes-protocol --example import_probe -- --url http://192.168.1.146:9119` and the app launched with `--url http://192.168.1.146:9119` | read the 3 readable `hermes_session_*` cookies for that host from Hermes Desktop's cookie DB; minted a ticket at `/api/auth/ws-ticket`; connected over WebSocket and listed sessions; the app opened and established `192.168.1.4 → 192.168.1.146:9119` without showing the sign-in card |
| Live config-selected launch | `cargo run -p hermes-rune` with no `--url` and no URL environment variable | read `~/.hermes/gateway-connections.json` (`primary` remote `192-168-1-146-9119`), imported Hermes Desktop cookies, and established `192.168.1.4 → 192.168.1.146:9119` without any destination flags or sign-in prompt |
| Live model catalog + switch | `cargo run -q -p hermes-protocol --example model_probe -- --url http://192.168.1.146:9119` | `model.options {explicit_only:true}` returned 3 providers (Anthropic 17 models, Gemini 21, OpenCode Go 61–67 models) each with per-model capabilities; an unprompted hidden session switched from the default `opencode-go/deepseek-v4.1-flash` to `anthropic/claude-fable-5-2` via `session.mutate` (receipt revision 0→1, generation 0→1, no confirmation required); a session-scoped `model.options` then reported the new provider/model. No prompt was sent and no model cost was incurred. |
| Live reasoning + fast options | `cargo run -q -p hermes-protocol --example model_probe -- --url http://192.168.1.146:9119 --try-options` | On the hidden unprompted session: `session.mutate {operation:"reasoning", payload:{effort:"low"}}` returned receipt effort `low`, revision 1→2, generation 1→2; session-scoped `config.set {key:"fast", value:"fast"}` returned `{"key":"fast","value":"fast"}`; `session.info` then reported `reasoning_effort:"low"`, `reasoning_effort_wire:"low"`, `fast:true`, `service_tier:"priority"`. On a route without fast support (for example `anthropic/claude-sonnet-4.5`) the gateway refused with `fast_unavailable`, which the client surfaces as an error instead of falling back. |
| Live inline media fetch | `cargo run -q -p hermes-protocol --example media_probe -- --url http://192.168.1.146:9119 --path /home/wysota/.hermes/cache/scratch/cat.jpg` | fetched the gateway-host image through the authenticated `/api/fs/read-data-url` endpoint (`263774` bytes, JPEG magic `ff d8 ff db …`); the transcript-side rendering is covered by the `media` scene and headless UI test |
| Live local REST sessions | `cargo run -q -p hermes-protocol --example local_sessions_probe` | attached to the running local gateway, minted a same-user `native-http` ticket per request on `gateway.sock`, and listed the authoritative `/api/sessions` page: `total=53`, `returned=5` (no ticket printed) |
| Live multi-profile roster | `cargo run -q -p hermes-protocol --example profile_probe -- --url http://192.168.1.146:9119` | `profiles.list` returned 5 profiles/bots (`default`, `karolina`, `orchestrator`, `programmer`, `scribe`); profile-scoped `session.list` returned per-profile rows (latest run: default 3, karolina 2, others 0) and `model.options` returned per-profile provider catalogs (2–3 providers) through the client's automatic profile scope |
| Live attachment staging | `cargo run -q -p hermes-protocol --example attachment_probe -- --url http://192.168.1.146:9119` | on an unprompted hidden session: `image.attach_bytes` returned `attached=true`, `count=1`; `file.attach` with a base64 data URL returned `attached=true` and `refText="@file:.hermes/attachments/probe.txt"`; no prompt was sent |
| Visual states | `--snap` for every scene; see `docs/assets/` | reviewed: dark demo, light, approval card, model popup, model options, inline media image, streaming, empty, sign-in, disconnected, plus an interaction strip |
| Performance smoke | `docs/phase0-benchmark.md` and `scripts/bench.sh` | measured, small sample; not a controlled benchmark |

The benchmark note records headless-render cost and window footprint samples, clearly labelled; it does not compare a feature-complete Electron app against a vertical slice as if they were equivalent. Headline numbers on this machine: 75 MB release binary, ~0.53 s median for a headless 1240×800 demo render, and **108–118 MB PSS in one process** for the demo, live-attached and remote sign-in windows (the running Electron app measured ~830 MB PSS across 12 processes).

## Scope and known gaps

This is deliberately narrower than Hermes Desktop:

- **No web content.** No artifact/browser previews, Office previews, remote desktop, or CEF sidecar. Those need a separate embedded-browser design (OpenCode Rune uses a lazily fetched CEF sidecar).
- **No terminal, file browser, editor, diff view, provider/credential management, onboarding, multi-connection aggregation, bots/groups, cron/routines, voice, HUD/pet overlays, billing, plugins, themes/skins beyond Light/Dark/System or localization.** Only the chat vertical slice plus the local Settings panel and Phase 1/2 agent settings are implemented.
- **Agent settings are partially ported.** Implemented: identity title, description, color masks, artwork orb/invert/random, photo upload/remove, gateway avatar asset sync and CAS; directory management (create/duplicate/rename/delete/default, name validation, default protection); `SOUL.md` instructions editor with dirty tracking/save/cancel; per-agent model pin with provider/model catalog and guarded confirmation; schema-driven Chat/Memory/Workspace/Limits/Safety pages over gateway config and schema; and Skills/Toolsets/MCP toggles. Not yet ported: voice pages, browser/vault and real-profile controls, provider/custom-endpoint/credential management, messaging/schedules/plugins, and the full uncurated schema surface (only the curated agent field set is rendered). Phase 2/3 live mutations were intentionally not run against the user's real profiles, so live gateway behavior for create/soul/model/rename/delete, config GET/PUT and capability saves rests on contract/mock tests and the gateway's WebSocket/REST contracts rather than a field-tested write.
- **No runtime lifecycle management.** Local install, bootstrap, repair, update, packaging and service supervision are out of scope; the spike requires an already reachable gateway.
- **Local REST depends on the same-user control socket.** Signed-in/token remote gateways and local attach with control-socket metadata use REST `/api/sessions` with pagination. A local gateway without the control socket, a non-private socket path or a served-profile home that cannot mint a native ticket still falls back to `projects.tree` / profile-scoped `session.list`. Selecting a bad row shows an error banner rather than inventing a transcript.
- **One active turn at a time.** Session switching is disabled while a send or turn is in flight, to avoid cross-session event races.
- **Reconnect replay covers only the selected session and has not been fault-injected live.** After a drop the client retries up to ten times over roughly a minute and, on success, reattaches the selected session from a full `session.resume` snapshot and replays missed events through `session.events.since`, merging/deduplicating frames that arrive during the replay. It does not replay unselected background sessions. Replay gap-fill, overlap deduplication, truncation warning, epoch reset and failed-replay handling have state test coverage; a live-socket mock test now drops TCP mid-turn and verifies reconnect → resume → profile-scoped replay. No live fault-injection run has dropped a real gateway connection end to end yet; that remains a manual check.
- **Markdown is a useful subset,** not CommonMark: headings, paragraphs, soft line joins, emphasis/strong, inline code, links (rendered as their label, not clickable), blockquotes, lists, horizontal rules, GFM-style pipe tables (left/center/right column alignment, inline styling in cells) and fenced code. Nested lists, images, task lists, footnotes, HTML, math, Mermaid and clickable links are absent. Code wraps rather than scrolling horizontally.
- **Accessibility and keyboard coverage are partial.** The composer, buttons, session rows, suggestions and approval choices have roles/labels and focus handling; a full screen-reader pass and full shortcut map are Phase 1 work. Plain Enter inserts a newline; Cmd/Ctrl+Enter submits (the field uses Rune's `return_inserts_newline` + primary-Return submit).
- **Rune is pre-release.** Its API moves between `dev` revisions. Bumping Rune means bumping both git pins and re-running the headless checks. Desktop native menus and embedded native views have Linux gaps upstream; this spike does not depend on them.
- **Remote auth coverage:** username/password (`basic`-style) sign-in, reuse of a readable Hermes Desktop cookie session, static deployment-token remotes and unauthenticated remotes are supported. OAuth/OIDC/Auth0/Okta-style browser sign-in is not implemented in the Rune client yet, though valid Hermes Desktop OAuth session cookies for the host can be imported. The password/ticket flow uses `/auth/password-login`, `/api/auth/ws-ticket` and `/api/ws?ticket=…`; a gateway that predates `/api/auth/ws-ticket` would need Hermes Desktop or a newer gateway.
- **Credentials stay in memory only for the run.** The remote login (provider/username/password) is retained in process memory so a gateway restart can be survived without re-entering it; it is not persisted, so restarting the Rune app requires signing in again. A successful real login through the remote was performed by the user, not by the automated test suite; the agent verified login failure handling and real remote probing only.
- **Canonical gateway first.** The client sends the canonical session-authority shapes (`source:"gui"`, `request_id`, `submission_id`, generation-fenced interrupt/approval). There is no legacy-owner fallback negotiated from `gateway.ready` yet, so an older gateway that rejects these keys with `4001` would need the legacy shape. The live-socket mock still covers a legacy server-request approval.
- **Live coverage caveat.** The real gateway path was exercised live for attach, session history/resume, canonical `session.create` + `prompt.submit`, event delivery through `message.complete`, and `session.prune` cleanup. The user's configured model provider rejected that smoke prompt with an expired API key (HTTP 401), so actual streamed model output, a live tool call, a live interrupt and a live approval card were **not** observed. Those paths are covered by the reducer/state tests, the mock gateway and the rendered fixtures; run the live smoke again with a working provider before treating them as field-proven.

## Project layout

```text
Cargo.toml / Cargo.lock            pinned Rune dependencies and workspace
rust-toolchain.toml                 Rust 1.99.1
.cargo/config.toml                  git-fetch-with-cli for reproducible Rune pin
apps/desktop/
  Cargo.toml                        binary: hermes-rune
  src/main.rs                       CLI, app wiring, scenes, global shortcuts
  src/state.rs                      UI-thread state, async bridge, event reduction
  src/view.rs                       sidebar, header, transcript, Markdown, composer, approval card, model popup + options popup
  src/markdown.rs                   block/inline parser + rune-highlights spans
  src/media.rs                      MEDIA: parser, image cache/loading state for inline media
  src/preferences.rs                non-secret JSON preference load/save
  src/theme.rs                      Hermes-flavoured dark/light palette
  src/agent_config.rs               curated per-agent config fields, schema overrides, defaults and nested partial serialization
  src/tool_content.rs               expanded tool-action content extraction (terminal, vision, generic)
  src/ui_tests.rs                   headless Runtime interaction tests
crates/hermes-protocol/
  src/attach.rs                      local attach + remote URL resolution, redaction
  src/auth.rs                        remote auth probe, password sign-in, Hermes cookie import, session, tickets, REST session list, authenticated media data-URL fetch
  src/client.rs                      WebSocket/JSON-RPC transport and heartbeat
  src/hermes_config.rs               Hermes Desktop connection registry selection (primary / last-used)
  src/model.rs                       contract subset DTOs and tree flattening
  src/requests.rs                    canonical create/resume/submit/interrupt/approval param builders
  src/timeline.rs                    pure transcript reducer
  examples/probe.rs                  read-only live connectivity / remote auth check
  examples/import_probe.rs           Hermes Desktop cookie import + ticket + session-list check
  examples/model_probe.rs            live model.options + fenced model-switch receipt check
  examples/media_probe.rs            live gateway-host media fetch check (byte count + magic only)
  examples/attachment_probe.rs       live image.attach_bytes / file.attach staging check (no prompt)
  examples/profile_probe.rs          live profiles.list + per-profile session/model roster check
  examples/local_sessions_probe.rs   live local native-HTTP ticket + authoritative REST session list check
  examples/remote_sign_in.rs         headless remote sign-in + session-list check (env credentials)
  examples/live_smoke.rs             opt-in one-prompt canonical live smoke + cleanup
  tests/gateway_roundtrip.rs         mock-gateway integration tests
  tests/remote_sign_in.rs            mock Webapp auth + ticket flow tests
fixtures/type-and-send.json          scripted headless interaction
scripts/phase0-check.sh              full check entry point
scripts/bench.sh                     footprint and render timing sample
docs/phase0-benchmark.md             measured notes and method
apps/desktop/assets/agent-avatars.pack  256 artwork cells converted from Hermes Desktop's avatar sheet
docs/assets/                         deterministic snapshots from demo scenes and interaction strip
```

## Recommended next steps after this spike

1. Verify Phase 1/2/3 agent writes live on a disposable profile: appearance CAS revisions and asset round-trip, create/duplicate with SOUL.md, rename/delete including default protection and local native-profile tickets, default-agent preference, per-agent model pin with guarded confirmation against a working provider, description/skills/toolsets/MCP saves, and scoped config GET/PUT with schema-driven fields.
2. Port the remaining agent pages and services (messaging, schedules, voice, providers, browser/vault, plugins) and the rest of the uncurated config schema.
3. Run a live fault-injection reconnect check against a real dropped socket and verify transcript/approval-card recovery end to end.
4. Renew a working provider API key and exercise a full live turn: streamed model output, a tool call, Stop/interrupt, a real approval card, guarded model confirmation, attachments, edit/regenerate and live rename/branch/compact/delete.
5. Build the workspace branch: terminal sidecar, file tree, file preview/editor, and the CEF sidecar boundary.
6. Only after that evaluate packaging (Linux/macOS/Windows), runtime bootstrap/update reuse, and release checks.

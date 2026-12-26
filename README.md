# Hermes Rune

A native Linux desktop client for [Hermes Agent](https://github.com/NousResearch/hermes-agent), built with [Rune](https://github.com/anomalyco/rune). It connects to an existing Hermes gateway without installing or replacing the gateway or its runtime.

![Hermes Rune demo](docs/assets/demo.png)

## Features

- Chat with sessions stored on a local or remote Hermes gateway.
- Streaming Markdown replies, collapsible thinking, tool calls and approvals.
- Model picker, reasoning effort, Fast mode and per-session policy controls.
- Attachments via file picker, drag and drop, or clipboard paste.
- Multiple profiles/bots, agent management, `SOUL.md`, model pinning and curated agent configuration pages.
- Session search, rename, branch, compact, archive, delete and slash commands.
- Gateway-owned group chats: the sidebar has a **Group chats** section beside the active profile sessions with **New group chat**, room rows (initial avatar, name, member count), empty, loading and error/Retry states, and clicking a room binds its exact `(connection, profile, room id)` identity in the native open-room workspace while preserving the binding across background profile switches. **New group chat** opens a creation dialog that picks 2–6 bots from the current connection roster filtered by `seatable_profiles` (search, selection count, explicit local reasons for too few/many, duplicates, reserved `@all`/`@everyone`, off-connection bots/“peer support coming”, non-seatable profiles, empty/too-long names). The dialog freezes one `groups.create` payload per route+name+bots (same `room_id` and members on retry after an uncertain/lost response), re-reads `groups.capabilities` before the first write and requires a fresh Create click if the plan changed or support became unavailable, blocks double-submit while loading, maps coded refusals (including roster validation `data.detail` and `room_id` conflicts) to readable safe messages while ending the intent, never shows raw transport text, and on success records a non-secret local owner identity in prefs and opens the new room/list entry. Bots on other computers and `groups.peer.*` setup are not wired yet. The full **Group chats** panel checks `groups.capabilities` for the active `(connection, profile, socket generation)` route and shows explicit Checking, Ready (confirmed action chips and seatable profiles) or Unavailable (no connection, too-old gateway, driver unavailable, unreachable, unreadable) states with Retry; failed capability reads retry every 2 s while visible and connected, and methods are only offered after a confirmed read (except Stop/Deny safety actions while the list is unknown; missing method list = all; `groups.discard` stays hidden when a standalone surface omits it). The room list loads every `groups.list` page through `limit`/`offset`/`next_offset`, refuses equal/backwards/non-numeric cursors with an explicit “next page” error instead of looping, keeps the last good list alongside a safe error on failed refresh, refreshes on connection/profile changes, `groups.changed` notifications (routed and deduplicated by `broadcast_id`), own actions and a visible backstop poll, and removes a room only after a matching finite disband tombstone (mere disappearance never confirms it). The room feed model (`groups.state` + paged `groups.log`) serializes reads (one in flight + one queued shared by callers), validates contiguous `seq` pages (gaps, duplicates/backwards and empty `has_more` pages become a static cursor error), resets the log on `authority_epoch` changes or a shorter log, keeps the last good log on transient failures, maps read timeouts to a static “gateway may be waiting for the bot's computer” message, and uses 2 s polling (15 s backstop only when `change_events` pushes are available; `groups.changed` filters by connection and room and dedupes `broadcast_id`). Pure derived status helpers in `groups.rs` cover thread discussions/focus, per-thread member outcomes/statuses with 120 s stall calculation, room cycles/stop confirmation, and `@mention` handoffs. The native room workspace renders a **Back** header, room name/binding, member chips with live tool/time/outcome/stalled status (queued, working, passed/replied, failed, cancelled, unavailable, idle), waiting/blocked/approval summary (stopping-only settlement is not shown as blocked), driver-unavailable and disbanded notices, gated header actions (operational **Stop** with one retained `cancel_id`, in-flight-send fencing and a footer that stays **Stop requested** until the driver reports no work/pending actions/unfinished counts and only then shows **Stopped**; **Continue** for a work-limited bounded discussion when `groups.continue` is advertised; **Rename**, **Members**, **Settings** and **Dissolve** when their methods are advertised, each gated on a loaded room/revision and the relevant busy state), driver `pending_actions` cards with bot avatar/name for **Retry**, **Discard** (inline warning confirmation) and **Approval** (command/description text, only the offered `once`/`deny` choices; opaque approval details show **Refresh** instead of Allow, while Deny remains available as a safety action even before methods are confirmed), exact `member_id`/`task_id`/`execution_generation` plus approval `request_id` on writes, profile/peer-aware Discard gating, readable refusal messages (busy session, unreachable/outdated peer, unavailable method, etc.) that leave the card until a state refresh, and safe suppression of unknown/transport events; a sticky-bottom transcript covering user/member messages (historical authors preserved after roster changes, scheduler `cron:`/`cron-notice:` badge, `turn.tools`, thread labels), turn failed/cancelled/deferred, member unavailable, stop requested, bounded/settled work and message-cap notices, member add/remove, routed/continued/assignment rows, `@mention` handoffs, and safe suppression of unknown/transport events; loading, empty, read-error/Retry and timeout states keep the last good log visible. Room management keeps history and member identities intact: **Members** edits local seats through `groups.members.update` only when advertised, the room has a positive `revision` and no active/retryable work (driver working/pending/queued, stop request, in-flight send or current send intent block it with a clear notice). The picker locks peer seats (`target.kind == "peer"`), keeps saved local descriptors, searches by label/profile/`@handle`, accepts only seatable bots, enforces 2–6 unique local handles/profiles without reserved `@all`/`@everyone` names, and refuses removing the current lead with a prompt to change it in Settings first; saving sends a stable `event_id` per selection plus `expected_revision`, keeps the dialog open with safe redacted `room_membership_busy`/`data.detail` errors for retry, appends/accepts `room.members_changed` with `members` and `previous_members`, updates the room revision and refreshes the feed/list so old handles stay attributed to historical messages. **Settings** edits purpose (500 chars), shared notes (trimmed UTF-8 bytes, live counter, save disabled above 4096 B), routing only from `driver_status.routing_modes` (`everyone`/`lead`, `auto` only when offered), and lead from current members; unchanged routing/lead fields are omitted from `groups.context`, the dialog shows `room:<room_id>@<profile>`, keeps a rejected draft and reuses one `event_id` on retry. **Rename** validates a trimmed non-empty name up to 200 chars, reuses its `event_id` on retry, and on `room.renamed` updates the header, room list and local owner-record name; errors stay beside the field without changing the UI. **Dissolve** asks for confirmation, sends one retained `cancel_id`, and only closes the workspace, drops the room binding/sidebar row and retires the matching owner record after a matching finite tombstone `{room_id, disbanded_at}`; mismatched/unconfirmed replies and refusals leave the room, owner and dialog open for retry. Typed disband refusals are mapped safely (`peer_unreachable`/`peer_revoke_unsupported` say work was stopped, `room_stop_pending` points to retry after confirmed Stop or Retry/Discard, `member_home_unknown` directs restoring the profile in `hosted_rooms.profiles` on the host computer, plus `room_disbanding_retry`, `runtime_coordination_required`, permission/profile/session/membership/invalid-params and unknown fallbacks). A room whose log has `room.members_changed` but whose current gateway no longer advertises `groups.members.update` shows a clear notice that it can read saved history but cannot run more turns, and Send is disabled until a supporting gateway reconnects. The composer provides a multiline draft, reply chip with thread id/count, **New message** reset, round/limit bar, **Stop requested** footer while stopping and **Send** backed by a prepared-send journal outside preferences/backups: one atomic CAS-guarded `groups.send` intent per room (`event_id`, payload with default `thread_id`, attempt and handed-back counters), an unreadable journal blocks Send with only **Try reading again**, `admitted:false`/never-left requests decrement attempts and return the words to editing with their thread, confirmed receipts require matching `client_event_id` and `accepted !== false` and retire by compare-and-delete, uncertain outcomes show **Retry** resending the exact same event id, a shared intent from another window goes first while this window's words/thread return afterwards, and stale/wrong confirmations never clear a newer intent; failed cleanup is retried before the next Send, and the transcript marks delivered own messages as **You**. Room message Markdown uses a dedicated safe mode (also used by read-only archived-session history): raw HTML stays literal text, `MEDIA:` references, Markdown images, preview cards, directives and rich `listing`/`mermaid`/`svg`/HTML/math fences render only as inert source (no media/image fetching, no directive execution, no diagram renderer), `@file`/`@session`/other parser mentions and plain `@handle` mentions are highlight annotations only without links or auto-addressing, and links become clickable only for explicit public `http(s)` URLs without credentials or sensitive query keys; local/app/file/mailto targets, localhost/`.local`, loopback/private/link-local/mapped IPv4 and private/host-unsafe IPv6 ranges stay inactive with a visible reason, and public links open only after an explicit click. Group create and room-management refusal/detail text is passed through secret redaction (tokens, cookies, Authorization/Bearer values, passwords, API keys, credential URLs and peer grants) before display. Attachments and peer invite/register/revoke setup remain later tasks; room member editing, settings, rename and disband are wired as above. Protocol builders/DTOs/refusal decoding/roster builder/room feed/send helpers/`groups.changed` parsing live in `crates/hermes-protocol/src/groups.rs`; demo scenes include `groups-sidebar`, `groups-sidebar-empty`, `groups-sidebar-error`, `groups-capabilities`, `groups-create`, `group-room`, `group-room-light`, `group-room-empty`, `group-room-error`, `group-room-loading`, `group-room-pending`, `group-room-safety` and `group-room-settings`.
- Inline images and file downloads from agent replies.
- **Session artifacts** gallery in the right sidebar (header **Artifacts** button, `open_artifacts_tab`, or the `artifacts` demo scene): lists images, files and user attachments produced by the selected session (assistant `MEDIA:`/Markdown images/previews, tool vision images, attachment previews/files) with thumbnails, full-size image preview, per-item **Save**, and explicit loading/empty/error/Retry states. Sources are validated before preview/download (local paths, HTTP(S), `attachment:` preview keys and safe PNG/JPEG/GIF/WebP `data:` images only; unsafe schemes, traversal, control characters and oversized sources/data are rejected with static messages and never auto-loaded; the raw rejected source is not shown). Binary files are download-only and damaged/missing previews show a generic error with Retry; saving reuses the existing image-save/`download_media_asset` attachment path.
- Light/Dark/System appearance, system tray and resizable sidebar.
- Linux user install with signed automatic updates and an in-app changelog telling you what changed in each release.

## Install on Linux

Requirements:

- A Linux desktop with X11 or Wayland and Vulkan support.
- Runtime libraries: `libxkbcommon0`, `libwayland-client0` and a working Vulkan driver.
- An installed Hermes gateway (local or remote).
- For the installer script: `curl`, `python3`, `openssl`, `sha256sum`, `tar` and `zstd`.

Install the latest release into your user account:

```sh
curl -fsSL https://raw.githubusercontent.com/wysota/hermes-rune/main/scripts/install-linux.sh | bash
```

The script verifies the signed `latest.json` manifest, downloads and checks the release archive, and installs:

- `~/.local/lib/hermes-rune/bin/hermes-rune`
- `~/.local/bin/hermes-rune` symlink
- application entry in `~/.local/share/applications/`
- icons in `~/.local/share/icons/hicolor/`

Use `HERMES_RUNE_REPO` to install from another GitHub repository, or `HERMES_RUNE_MANIFEST_URL` to point directly at a `latest.json` URL.

Make sure `~/.local/bin` is on your `PATH`, then start the app from your application menu or run:

```sh
hermes-rune
```

You can also download the archive manually from [GitHub Releases](https://github.com/wysota/hermes-rune/releases), extract it and run:

```sh
./bin/hermes-rune --install-linux
```

Uninstall the app (preferences and user data are kept):

```sh
hermes-rune --uninstall-linux
```

Check the installed version and channel:

```sh
hermes-rune --version
```

## Connect to Hermes

By default Hermes Rune uses the same connection Hermes Desktop would open:

1. `--url` (or `HERMES_RUNE_URL`) if given.
2. Otherwise the selected entry from `$HERMES_HOME/gateway-connections.json` (normally `~/.hermes/gateway-connections.json`), following `launchMode` (`last-used` or `primary`).
3. Otherwise local attach through `hermes gateway attach --json`.

### Local gateway

```sh
hermes-rune --local
hermes-rune --local --hermes-bin /path/to/hermes
```

### Remote gateway

```sh
hermes-rune --url http://192.168.1.10:9119
```

If the gateway requires a username and password, a sign-in card appears. On Linux, readable session cookies saved by Hermes Desktop for the same host are tried first. The session stays in memory for this app run only and is never written to disk. Browser OAuth sign-in sends configured connection headers on the token, refresh and session requests; when the gateway authorize endpoint redirects to an external identity provider, a header-authenticated preflight resolves that redirect so the browser opens the provider directly. A gateway-hosted authorize page that requires custom headers cannot receive them from a browser, so the card shows a clear limitation message pointing to Hermes Desktop, password sign-in or a static token.

Native browser sign-in performs a header-authenticated preflight only against the gateway origin (following same-origin redirects, never forwarding connection headers to an external identity provider), reports a clear limitation when the gateway serves its page directly, and cancels promptly when the user cancels or reconnects even if a gateway request is still in flight (the active async preflight request is aborted and its worker exits instead of waiting for the timeout). If the system browser cannot be launched (`xdg-open` missing/failed), the card keeps the authorize link visible with a **Copy link** button and shows a readable fallback message.

For Hermes Portal/cloud endpoints that advertise OAuth device flow, the sign-in card offers **Use device code** and an endpoint selector listing every region the directory knows (built-in, configured and discovered; the safe region id is saved as a preference). **Refresh regions** asks the Nous Portal for discovered regions in the background and keeps the current list if that fails. Portal regions show a Hermes Cloud agent id field, which is held in memory only and passed to the token exchange; an empty field gives the clear missing-agent error, requests a code at `/api/oauth/device/code`, shows the user code and verification URL, and polls `/api/oauth/token` with RFC 8628 pending/slow_down backoff to install an in-memory OAuth session; tokens are never written to disk or logged. Custom connection headers are sent on every device-code and polling request. Region endpoints are configurable through validated HTTPS URLs (loopback HTTP allowed) from `HERMES_PORTAL_BASE_URL`/`NOUS_PORTAL_BASE_URL`, JSON config (`HERMES_RUNE_CLOUD_REGIONS`, `HERMES_RUNE_CLOUD_REGIONS_FILE` or `$HERMES_HOME/cloud-regions.json`) and optional portal discovery at `/api/oauth/regions`; configured endpoints reject credentials, query strings and fragments. Gateway-region tokens are verified by minting a socket ticket at the same origin; Portal tokens are exchanged (RFC 8693) for a Hermes Cloud agent bearer when an agent id is available, otherwise the card shows a clear error instead of replaying Portal tokens or failing with a raw ticket 404.

For a gateway using a static deployment token:

```sh
hermes-rune --url https://hermes.example.com/hermes --token-env HERMES_RUNE_TOKEN
# or:
HERMES_RUNE_URL=https://hermes.example.com/hermes HERMES_RUNE_TOKEN=... hermes-rune
```

Prefer `--token-env` or the environment variable over `--token`; command-line arguments are visible to other local processes.

OAuth/OIDC browser sign-in is not implemented. Gateways offering only OAuth need a session token or a readable Hermes Desktop session.

### Offline demo

Try the UI without any gateway:

```sh
hermes-rune --demo
```

## Using the app

- **Sessions:** the sidebar lists stored chats for the active profile. Use search, **Load more sessions**, and the `···` menu for **Rename…**, **Pin**/**Unpin**, **Branch**, **Compact**, **Copy ID**, **Archive** and **Delete**. Pinned sessions are ordered in a dedicated **PINNED** section at the top of the sidebar with a per-row **Pinned** badge; pin order is stored per profile in safe local preferences (opaque session ids only) and survives restarts/profile switches, while stale or deleted ids are ignored and archiving/deleting removes the pin. A pinned session's menu offers **Move pin up** / **Move pin down** to reorder the section; edge moves are no-ops and the order persists. **Archived** switches the sidebar to a separate archive manager (hidden search and active rows stay untouched): archived sessions load from the profile's gateway with pagination/refresh, support empty/loading/error states, and **Restore** asks for inline confirmation before a fenced gateway PATCH returns the session to active chats; failures keep the archived row and show the gateway error.
- **Composer:** `Enter` sends; `Shift+Enter` and `Ctrl+J` insert a newline. While a turn is running, the composer stays available with **Queue**, **Steer** and **Stop**. Inline autopredict (history ghost and next-message suggestions) is controlled by the persisted **Composer autopredict** preference: turning it Off immediately hides both layers, returns Tab/Right/End/Esc to normal editor/navigation, stops background history refresh, and keeps explicit `prompt.history.add` cache updates; turning it On restores available suggestions from the in-memory cache/track and refreshes stale history without dropping the draft or focus. While On, typing a prefix of the last line of a clean history entry paints the remaining suffix as a dimmed decorative ghost exactly after the caret (a mirrored layout with an invisible draft, so wrapping and baselines match the field; hidden when the suffix would wrap to another line, the field would scroll, the caret is not collapsed at the end, the composer is unfocused or composing IME text, a `/`/`@`/history popup is open, or autopredict is off). Plain `Tab`, `Right` or `End` accepts only the currently painted suffix as one undo step, sends nothing, keeps focus and hides the ghost immediately so a second `Tab` moves focus normally; modified keys and `Esc` pass through, and selection/focus/draft/history rollback/session/profile/connection changes hide or refresh it without a key press. The `autopredict-history` demo scene renders the ghost. When the gateway offers a next-message suggestion (`prompt.suggestion`) the empty composer shows it as dimmed plain-text placeholder with a clickable `Tab` badge (`composer-prompt-suggestion-hint`) beside the field; plain `Tab`/`Right` or clicking the badge fills the draft as one undo step without sending, keeps focus, and a second `Tab` moves focus normally, while `Esc` dismisses only the shown suggestion until the next suggestion/turn. Any typed character (including whitespace), attachment, busy/blocking state, loading session, open completion popup or disabled autopredict hides it; clearing an empty-track draft shows it again, and the `autopredict-suggestion` demo scene renders it. `Up` on an empty draft opens a newest-first merged prompt history: clean own text prompts from the current chat first, then the in-memory shared profile history (max 1000 entries, max 2000 characters each, deduplicated, blank/slash/attachment/secret-shaped entries excluded). The shared cache is scoped to the active connection+profile, cleared on disconnect/profile change without clearing on session switch, refreshed in the background at most once per 60 s while typing (and no retry storm after errors or `-32601`), and records ordinary sends/queues/steers optimistically then calls `prompt.history.add` with the trimmed text and active profile; `remembered:false`, RPC errors, timeouts and `-32601` silently roll the entry back and older gateways keep completing from the current chat transcript. Prompt text is only held in memory, never logged or persisted.
- **Slash commands:** `/help`, `/undo`, `/retry`, `/branch` (`/fork`), `/compact` (`/compress`) `[focus]`, `/rename` (`/title`) `<title>`, `/new` (`/reset`), `/archive` and `/delete` are handled locally (matching the gateway's desktop-owned action list, whose `slash.exec` refuses those commands for local sessions). Other slash commands run through gateway `slash.exec`, falling back to `command.dispatch` on older gateways.
- **Attachments:** use **+ Attach**, **Screenshot**, drag files onto the window, or paste images/files. **Screenshot** opens a composer menu with **Capture window**, **Capture area…** (drag a rectangle over the window, Esc cancels) and **Choose image file…** (image-filtered fallback picker). The real host path captures the Hermes window/selected area through Rune `Tx::capture_frame*` (PNG encoded in memory, never written to disk); OS Screen Recording permission is checked first (denied/restricted shows a clear error plus the image-file fallback, not-determined requests permission, unsupported proceeds with own-window capture and maps renderer refusals to an unsupported message plus fallback). Captured/chosen bytes are validated as a supported image within the 16 MB composer attachment cap and active-profile policy, then appear as a removable composer attachment chip with image preview ready to send; cancelled captures, stale late callbacks (sequence-invalidated on cancel/profile/session/new-chat) and rejected files leave no attachment residue, and tests can inject a deterministic fake capturer. This captures only the Hermes window, not arbitrary other desktop windows. Files are uploaded when you send the message; the local attachment policy validates size limits, optional extension allowlists and profile-scoped ACL before upload.
- **Models:** use the model pill in the composer to pick a provider/model, and the options pill beside it for **Thinking**, **Fast** and **Effort**. Switching a guarded or expensive model asks for confirmation.
- **Message actions:** copy replies; **Branch from here** on any durable user/assistant message opens a preview card showing how many messages and the last message in the copied range plus an optional 200-character branch title (empty leaves the gateway's default title), confirms through that message (`session.mutate {operation:"branch", payload:{through_message_id,title?}}`), switches to the new branch on success with source info in the status note, and leaves the original conversation/selection unchanged on cancel/refusal; edit the latest user message or regenerate the latest assistant reply.
- **Session insights:** the right sidebar's Agent tab includes session usage/context breakdown, live subagents (tail, steer and interrupt), goal/loop/heartbeat controls with a Control refresh action, workspace directory move, and repository checkpoints (list, diff, session diff, restore) loaded from the gateway. Refresh loads `session.usage`, `session.stats`, `session.account_usage`, `session.context_breakdown`, `subagent.list`, `session.control.read` and `rollback.list`; unavailable methods on older gateways are skipped. Checkpoint (`rollback.diff`) and session (`rollback.session_diff`) diffs render in a bounded unified-diff viewer: file path headers, hunk/header/added/removed/context/meta lines are color-coded in dark and light themes, each diff shows a file and `+`/`-` line summary plus optional gateway stat, empty/unavailable/loading/error states are explicit (including older gateways without `rollback.session_diff`), and very large diffs are capped at 320 lines and 400 characters per line with a visible truncation notice. Switching sessions, moving the workspace or restoring a checkpoint clears stale diff output; a successful restore refreshes the visible diff when it can and otherwise the checkpoint list reloads after any rewound history resumes. The `rollback-diff` demo scene shows the viewer with a checkpoint diff.
- **Queue and recovery:** while a turn is running, **Queue** submits a follow-up to the gateway's FIFO queue. The queue panel above the composer shows pending follow-ups and lets you **Edit** (saved through `prompt.replace_queued` with a stable idempotency id), **Delete** (`prompt.cancel`), recover the text to composer, or check a held turn. A turn lost across an owner restart (`unknown`) is acknowledged with **Discard** (`prompt.resolve_unknown`) or recovered with **Use text**; a detached worker hold can be checked with `prompt.recheck_detached_hold`, and a queue paused by Stop is released with **Resume queue** (`prompt.resume_queue`).
- **Approvals:** approval cards show the command or target, the policy `why`, one-time/session/permanent choices (honoring `smart_denied` and permanent-allow flags), and a checklist for batched scheduled jobs whose kept indices are sent as `include`. Command edits on the card are local copies for pasting into the composer; the gateway always runs the original requested command.
- **Operations:** **Settings → Operations** lists the operational modules (cron/scheduled tasks, usage & billing, logs/maintenance, capabilities, messaging, webhooks, inbox and starmap) with module tabs, Refresh, loading/empty/error states and a read-only JSON view. Each module's RPCs are namespace-checked and routed through the existing authenticated gateway transport; credential-like fields (tokens, secrets, passwords, authorization/cookies, credentials, bearer, passphrases, access keys) are redacted before display. The Cron module offers add/edit/pause/resume/remove actions, Webhooks offers secret rotation, and Inbox offers delivery retry; required fields are validated inline, immutable consequences require an explicit inline confirmation (remove job, rotate secret), and results are redacted. Logs support page sizes 50/100/200 with Previous/Next paging (`logs.list` `limit`/`offset`, honoring `has_more`/`next_offset`/`total`). The Logs module also renders a dedicated read-only panel from `logs.list`: each normalized entry shows its timestamp, color-coded level label (`DEBUG`/`INFO`/`WARN`/`ERROR`), source/logger, message and optional metadata (aliases such as `severity`/`logger`/`msg`/`timestamp` and plain-string lines are accepted); filters by level (All/Debug/Info/Warn/Error) and case-insensitive text over message/source/metadata/time apply to the displayed page, with a filtered count and Clear filters, explicit empty/no-match states, Refresh, and loading/error handling. At most 25 rows render before **Show all** (with **Show fewer**); long messages collapse to 220 characters/4 lines and metadata to 600 characters with per-entry **Show more/Show less** expansion (expanded messages capped at 12,000 characters to keep the UI responsive), and credentials are redacted before display. Filtering and expansion are per displayed response only (no server-side log query/write or maintenance actions); pagination remains separate. The Cron module renders a dedicated schedule panel with job name, schedule, next/last run, status (scheduled/paused/disabled), last result and prompt preview, a job-count summary, an explicit "No scheduled tasks" empty state, and the raw JSON below as fallback; fixture data is redacted. The Messaging module renders dedicated platform/channel cards from `messaging.status` (name, connected/disconnected/unknown `status`/`state`, mode, last activity and conversation/channel counts; arrays or name-keyed maps and common aliases accepted), redacts credentials before display, and has explicit empty/error/Refresh states.
- **Transcript history:** compaction handoff rows (`[CONTEXT COMPACTION — REFERENCE ONLY]` and legacy `[CONTEXT SUMMARY]:`, including merged prior-tail/live-ask carriers, hidden-flagged carriers, `_compressed_summary` rows and compressor continuation markers) are projected like the original Hermes client instead of painting model instructions as chat bubbles: pure handoff scaffolding is hidden and merged carriers show only the preserved live ask or prior tail, across `session.resume`, `session.activate`, REST refresh and `session.compress` history.
- **Markdown:** GFM task-list checkboxes (`- [ ]` / `- [x]`), indented nested lists, footnote definition blocks, fenced code blocks and literal-safe raw HTML text render in transcripts. `mermaid` fences are rendered by the native `rune-mermaid` crate (pinned to the same Rune revision): flowcharts/graphs with real arrows, node shapes, quoted/edge labels (`-- text -->`, `-->|text|`), `<br/>`/`\n` line breaks, `&` chains and nested subgraphs, plus sequence, state, class, entity-relationship, gantt, pie, mindmap, timeline, journey, git, quadrant, XY, sankey, block, requirement and C4 diagrams; diagrams use Rune shapes/text, theme with the app in light/dark, stream without flicker, and never run scripts or access the network on native targets. Clicking a diagram opens a full-window lightbox rendered at a larger size and scaled to fit the window; right-clicking opens a diagram context menu with **Show diagram in sidebar** (a closable right-sidebar tab showing the diagram scaled to the sidebar, clickable to open full size) and **Open diagram**. Unsupported or invalid diagrams fall back to a source-code block with the error; labels are never interpreted as HTML or URLs. Raw HTML uses an explicit deny-all literal policy (0 allowed tags/attributes); `<script>`, event handlers and `javascript:`/`data:text/html` links stay plain text and are tested as XSS cases.
- **Other gateway prompts:** server→client requests beyond approvals render as cards with the request purpose, details, structured option buttons for `setup_beat` card options and `theme.pick` accent/layout pickers (exact `SetupBeatResult`/`ThemePickResult` answer shapes), and an optional value field; legacy `clarify` server requests map onto the existing question card and answer with `ClarifyResult`; additional requests queue per session behind the open card and open in order as each is answered, with duplicate request ids replacing existing entries. Reconnect snapshots reconcile unanswered `open_requests` without duplicates or cross-session prompts: generic cards keep snapshot order and per-id text drafts/option choices (stale drafts pruned), approval command drafts and per-question clarify drafts follow their request ids across queue reorder/reconnect/profile switches (only memory, never preferences), secure drafts stay masked in UI/Debug and a secret-flag change discards the old draft, and drafts clear after a successful answer or `request.cancel`. When a resumed snapshot omits `prompts`, legacy `approval` and `clarify` entries in `open_requests` restore the same cards as live requests (prompts win when present, duplicates and wrong-session entries are dropped/declined); failed sends keep the card and exact draft for retry, and `request.cancel` withdraws matching active/queued cards and their drafts. Secret, sudo, vault, setup, plugin, connection and theme requests are answered on the socket that sent them with their documented result shapes or a skip/decline; unknown request types are rejected with JSON-RPC `-32601` so the gateway never hangs.
- **Profiles and agents:** use the profile switcher to change bots or open **Manage agents…** for avatars, names, colors, `SOUL.md`, model defaults, Chat/Memory/Workspace/Limits/Safety settings, Skills, Toolsets and MCP servers.
- **Saved connections:** Settings → Connection lets you add, edit and delete gateway connections (label, local/remote mode, URL, token/login/OAuth auth, extra headers and optional default profile), switch the active connection from the list, and import entries from Hermes Desktop's `gateway-connections.json` with explicit validation warnings (unsupported kinds, encrypted `safeStorage` tokens/headers, invalid URLs). Only labels, URLs, auth modes and optional profile are persisted in preferences; tokens and header values stay in memory, are never rendered back into the form, and are omitted from backups. Imported plaintext secrets stay in memory only.
- **Connections:** each profile is tracked in an independent connection registry entry with its own gateway socket, notice route, lifecycle status (Connecting/Ready/Closed/Error), safe `last_error` diagnostics and RPC routing. Each entry can be supervised independently: an unexpected socket drop records `Closed` then triggers automatic reconnect with capped exponential backoff and per-entry jitter, resolves a fresh target from the stored route, preserves the profile and installs a new unique `instance`, so late notices from the old socket are never attributed to the replacement and other entries keep serving; an exhausted retry burst stays in `Error` with its safe diagnostic and resumes a fresh cycle after the capped delay (or on a policy change) without a manual reconnect. The active profile has exactly one reconnect owner: State registers its entry with supervision disabled via `register_with_policy` (`auto_reconnect: false`) so only State's own backoff/retry timer redials it, while background entries keep registry supervision. The entry stores credential-free REST origin/local-HTTP metadata and any in-memory `RemoteSession` reference (redacted in `Debug`, never persisted), and routes session lists, search, export, REST and media reads by profile key so responses cannot mix between profiles; unknown/inactive profiles never borrow the active `State.endpoint`. Entries can be redialled independently with `reconnect`. Retention of disconnected profiles' routes/session references is bounded (default 5-minute TTL and at most 8 entries; oldest evicted first) and every lookup checks expiry, while auth invalidation, re-authentication, starting a new sign-in, explicit logout/clear and `clear()` drop retained routes and in-memory remote sessions; limits can be configured/pruned explicitly (`set_retained_route_limits`, `prune_retained_routes_at`, `clear_retained_routes_for`). Inline media cache keys include the profile and live connection instance for gateway-served paths (so the same path in two profiles or consecutive socket instances never overwrites or reuses another image; new instances show a loading placeholder/refetch), while local sources (`attachment:`, `data:`/`blob:`/`file://` and external HTTP(S) URLs) keep their raw keys and the default/demo unconnected profile retains raw fixture keys; lookups are profile-scoped with a newest-scoped fallback while disconnected, and `clear_media_cache` resets the whole in-memory store. All connections feed one `ConnectionRegistry::route_notices()` stream: each tagged notice is routed by `(key, instance)` to the active profile or to the matching saved workspace without changing the visible view, and late notices from an old socket instance are ignored. Background events stay side-effect free: media/attachment preview sync and replay-gap snapshot refreshes are remembered per workspace (`deferred_media_sync`/`replay_gap_pending`), and when the profile returns (after connection/profile setup) a debounced 40 ms resume work pass runs the deferred media/attachment queue and `refresh_after_replay_gap`; rapid profile switches cancel stale scheduled passes by generation, and an in-flight replay-gap refresh interrupted by switching away is restored as pending with a reset refresh budget so the next return retries instead of losing the gap. Switching the active profile rekeys the live connection without redialling and swaps the full in-memory workspace (sessions/selection, runtime/generation, transcript, draft/attachments, models, approval, clarify, prompt queue, server-request cards, session search/rename/delete/insights/subagents/rollback panels, errors and notes) so nothing is lost or mixed; other registered profile connections stay alive and isolated in the background.
- **Command palette:** `Ctrl/Cmd+P` (configurable `command_palette` shortcut in Settings → Keybindings) opens a modal searchable palette with a combobox search field, grouped results, keyboard navigation (↑/↓, Tab/Shift+Tab, Home/End, Enter, Escape), mouse hover/click, explicit empty/no-match feedback, ARIA dialog/listbox/option roles and focus restoration to the composer or Settings search. It does not open while an approval/clarify decision or the connection dialog is active; the `palette` demo scene renders it in light and dark themes. Built-in commands cover New chat (disabled while a turn is running), both sidebars, transcript search, zoom in/out/reset, light/dark theme toggle, reconnect (only while disconnected) and every Settings section, with English/Polish keywords; each command calls the existing `State` handler and disabled commands show their reason. Dynamic results are scoped to the active profile: sessions (open), projects from session working directories, profiles (switch preserving workspaces) and saved connections (switch; a token connection with no in-memory token opens the editor with a clear message, never showing URLs/tokens/headers). Current-session actions cover rename, branch, archive, export, copy ID and delete (through the existing confirmation). Matching is deterministic fuzzy ranking with Polish diacritic folding and stable tie-breaks; recent static commands (up to 8 per profile, never ids/secrets) appear in a separate Recent section. See `docs/action-palette.md` for the OpenCode/upstream-Hermes parity audit and remaining gaps; the `palette` and `palette-light` scenes render both themes.
- **Sidebars:** the right sidebar header opens a project **Files** tab that lazily lists folders through the authenticated profile-scoped `/api/fs/list` route (or loopback local gateway), with breadcrumb/root, Up/Refresh, loading/empty/error states, a 500-entry cap with truncation notice, path traversal/absolute/NUL rejection and symlink-escape protection; session/profile/connection changes cancel in-flight loads and clear the browser. Clicking a file opens a read-only preview tab with numbered lines, syntax highlighting by extension and language/size metadata; `.html`/`.htm` previews add a **Source** / **Rendered** toggle (see Scope, rendered off the UI thread with a static Blitz page); binary files, oversized files (the preview caps at 512 KiB and displays the first 1000 lines, with an explicit truncated notice), empty files, loading and read errors with Retry are shown explicitly, and **Copy content** (loaded text only) / **Copy path** copy through the clipboard. Open preview tabs are kept per profile workspace, close individually from the tab or panel, and interrupted loads settle into a Retry message instead of spinning. Previews are read-only, memory-only and never persisted. The left sidebar has a **Select sessions** mode with per-row checkboxes, select all/clear, a selected count and bulk Archive / Export (combined Markdown file) / Delete actions; Delete asks for inline confirmation with the selected count, every session reports its own result line (partial failures stay selected with their errors), and selection is cleared on profile/session/new-chat/archive-view/connection changes so sessions from different profiles never mix. Use the panel buttons in the chat header to collapse or show the left navigation sidebar and the right tabbed sidebar. Both sidebars resize by dragging their divider; the right sidebar can grow to any width that still leaves the main chat column at least 400 pt and shrinks automatically when the window or left sidebar needs the space. The right sidebar opens on the agent summary (avatar, name, readiness, description) and gains closable image tabs from the right-click menu on chat images; tab images scale to the sidebar's full inner width with their aspect ratio kept.
- **Settings:** **Appearance** (including **Chat panel width: Standard / Wide / Full** — Standard centers the transcript and composer at 880 pt, Wide at 1200 pt, Full uses the available space beside the sidebars; persisted as a safe preference), **Composer autopredict** (On/Off, default On; safe persisted boolean in General with no prompt/history/secret payload), **Connection**, **Models**, **Updates**, **Privacy & data**, **Keybindings & notifications**, **Language & backup**, **Plugins & billing**, **Operations**, **Billing & usage** and **System** (only safe, non-secret preferences are persisted). The keybindings page edits global shortcuts (`new_chat`, `transcript_search`, `zoom_in`, `zoom_out`, `zoom_reset`, `reconnect`) with chord validation, cross-platform modifier normalization (`cmd`/`ctrl`/`primary` share the platform primary; `super`/`logo` separate), conflict rejection, per-action reset and reset-all, saved as preference overrides; while editing, the next real key chord is captured live into the draft (modifier-less keys show an alert, Cancel discards). **Language & backup** exports/imports an AES-256-GCM encrypted backup of non-secret preferences and rotates the backup passphrase (new salt/nonce and re-encryption) while clearing passphrase fields after every operation (PBKDF2-SHA256 key derivation; no tokens/cookies/headers included; passphrases never written to disk). **Billing & usage** and **System** pages query the guarded operational modules (`usage.*`/`billing.*`/`subscription.*` and `runtime.*`/`logs.*`/`starmap.*`) with credential redaction (token counters such as `total_tokens` stay visible), loading/error/empty states, ARIA alert/status roles on errors and fixture previews; unit tests cover collectors against real mock gateways and headless tests cover the settings UI. **Operations → Usage & billing** renders a dedicated structured panel from the same guarded `usage.summary`, `billing.status` and `subscription.status` collection used by the Billing & usage page: summary cards show input/output/total tokens, cost in USD, period, plan, remaining credits, renewal and subscription status, and each method keeps its own section with explicit Available/Unavailable/Error states so a missing or refused method does not hide the others. Counts and USD amounts are formatted from exact decimal strings (grouping, at least two currency decimals, no floating-point rounding or tick/currency precision loss; timestamps/server time strings are shown verbatim), sensitive fields (`session_token`, `api_key`, etc.) are redacted before display, and states loading/empty/error plus Refresh are explicit. The panel is read-only; it does not perform billing/subscription writes and never invents values for unavailable methods. **Settings → Updates** also shows the changelog for the running version and any offered update. After an update, a one-time **What's new** banner links straight to the changes. Preferences save automatically to `~/.config/hermes-rune/preferences.json` (or `$XDG_CONFIG_HOME/hermes-rune/preferences.json`).
- **Window:** the window closes to the system tray and keeps the connection alive; use the tray menu or **Quit Hermes Rune** to exit. Drag the sidebar divider to resize it. `Ctrl+=`/`Ctrl+-`/`Ctrl+0` zoom the interface.

## Automatic updates

Packaged release builds check GitHub Releases shortly after launch and every six hours. New versions are downloaded and verified in the background; when ready, a banner offers **Restart to update** or **Later**. Status and manual controls are in **Settings → Updates**.

- Installed files live under `~/.local/lib/hermes-rune`; downloaded updates are staged in `~/.cache/hermes-rune/updates/`.
- Updates replace the app files only. Preferences and chats are preserved.
- Disable automatic checks with `HERMES_RUNE_DISABLE_AUTOUPDATE=1` or the **Automatic updates** switch in Settings.
- Development builds (`HERMES_RUNE_CHANNEL` unset or `local`) do not run the updater.

### Release channels

- **stable** (default): installs and updates from the newest regular GitHub release.
- **beta**: prerelease builds with versions such as `0.2.0-beta.1`. Beta clients read their own
  rolling manifest at `releases/download/beta/latest.json`; stable clients stay on
  `releases/latest` and are never offered a beta build.

Install the beta channel with:

```sh
curl -fsSL https://raw.githubusercontent.com/wysota/hermes-rune/main/scripts/install-linux.sh | HERMES_RUNE_CHANNEL=beta bash
```

`hermes-rune --version` prints the active channel, for example `hermes-rune 0.2.0-beta.1 (beta)`.
The channel is compiled into the binary; switching back to stable means reinstalling with
`HERMES_RUNE_CHANNEL=stable`.

## Command-line reference

| Option | Description |
| --- | --- |
| `--demo` | Run offline with built-in fixtures |
| `--local` | Force local `hermes gateway attach` |
| `--url URL` | Connect to an explicit gateway |
| `--token TOKEN` | Static deployment token (visible in process list) |
| `--token-env VAR` | Read the deployment token from environment variable `VAR` |
| `--hermes-bin PATH` | Path to the `hermes` executable for local attach |
| `--theme dark\|light\|system` | Override appearance for this run |
| `--version` | Print version and release channel |
| `--install-linux` | Install into the user prefix |
| `--uninstall-linux` | Remove the user install |
| `--help` | Show built-in help |

Environment variables: `HERMES_RUNE_URL`, `HERMES_RUNE_TOKEN`, `HERMES_BIN`, `HERMES_HOME`, `HERMES_RUNE_CONFIG_DIR`, `HERMES_RUNE_HERMES_COOKIE_DB`, `HERMES_RUNE_DISABLE_AUTOUPDATE`, `HERMES_RUNE_CHANNEL` (at build/install time).

## Build from source

Prerequisites:

- Rust **1.99.1** (pinned in `rust-toolchain.toml`).
- Linux build libraries: `pkg-config`, `clang`, `cmake`, `zstd`, `libfontconfig1-dev`, `libxkbcommon-dev`, `libwayland-dev`, `libx11-dev`, `libxcb1-dev`, `libdbus-1-dev`, `libudev-dev`.
- Network access on the first build to fetch Rune from its pinned git revision.

```sh
# Offline demo
cargo run -p hermes-rune -- --demo

# Optimized build for daily use
cargo run --release -p hermes-rune

# Tests, formatting and lint
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p hermes-protocol
cargo test -p hermes-rune
```

Headless Rune tooling can render demo scenes without a display server:

```sh
cargo run -q -p hermes-rune -- --scene demo --snap target/demo.png --size 1240x800
cargo run -q -p hermes-rune -- --scene demo --tree target/tree.json --size 1240x800
```

## Changelog

Release notes live in [`CHANGELOG.md`](CHANGELOG.md), in Keep a Changelog format. Each release has a dated section:

```markdown
## [0.2.0] - 2026-12-24

### Added
- What is new in this release.
```

The changelog is embedded in the app, shown in **Settings → Updates**, and linked from the
one-time **What's new** banner shown after an update. When an update is ready, the app also loads
the notes for the offered version from the release feed. You can inspect a section locally with:

```sh
python3 scripts/changelog.py --version 0.1.0
```

## Releasing

1. Move the changes under `## [Unreleased]` in `CHANGELOG.md` into a dated `## [X.Y.Z] - YYYY-MM-DD` section.
2. Update `workspace.package.version` in `Cargo.toml` to the same `X.Y.Z` and commit both files.
3. Tag the commit with a matching `vX.Y.Z` tag and push the tag; GitHub Actions runs the release workflow.
4. The workflow extracts the matching `CHANGELOG.md` section for the GitHub release notes and the signed update manifest, runs the tests, builds the Linux release for the channel, packages `hermes-rune-linux-x64.tar.zst`, signs `latest.json`, and publishes the archive, manifest, checksum file and `install-linux.sh` to GitHub Releases.
5. For a beta build use a semver prerelease such as `0.2.0-beta.1` in both `Cargo.toml` and a matching `## [0.2.0-beta.1] - YYYY-MM-DD` changelog section, then tag `v0.2.0-beta.1`. The workflow marks that GitHub release as a prerelease and also updates the rolling `beta` release manifest.
6. `workflow_dispatch` accepts `dry_run=true` to run tests/build/manifest without publishing artifacts. The workflow splits into parallel `Test workspace`, `Build Linux release binary` and post-build `Package and publish Linux release` jobs, with separate `Swatinem/rust-cache` keys (`release-linux-test` and `release-linux-build`). Measured on 2026-12-25 (temp measurement branch) against `v0.2.0-beta.1`: cold-cache run `51823071222` took 8m34s total (test job 6m09s, build job 7m36s, package+manifest 52s) versus 10m59s for the previous serial cold run `51814168390`; warm-cache run `51824147682` took 2m33s (test job 1m04s, build job 1m26s, package+manifest 59s) versus 2m25s before (extra job setup/cache-restore overhead). Trade-off: two cache entries (~double `rust-cache` storage) and parallel runner minutes; `sccache` was considered but not added (extra third-party action/cache service and credential handling for little gain over parallel jobs).

The update manifest is signed with Ed25519. The matching public key is embedded in `apps/desktop/src/updater.rs`; the private key must never be committed. Generate a new pair with:

```sh
scripts/update-keygen.sh ~/.config/hermes-rune/update-signing-key.pem
```

Store the base64-encoded private key as the GitHub repository secret `HERMES_RUNE_UPDATE_SIGNING_KEY`. The release workflow fails if the secret is missing.

For local feed testing, build with a stable channel and install the test binary as an unpacked user install (use a temporary `HOME` if you do not want to replace your normal install), then point it at a local `latest.json`:

```sh
HERMES_RUNE_CHANNEL=stable HERMES_RUNE_UPDATE_REPO=wysota/hermes-rune cargo build -p hermes-rune
target/debug/hermes-rune --install-linux
HERMES_RUNE_UPDATE_FEED=http://127.0.0.1:8000/latest.json \
HERMES_RUNE_UPDATE_INITIAL_DELAY_MS=500 ~/.local/bin/hermes-rune --local
```

## Known limitations

- **Linux only today.** The `tar.zst` user install, desktop integration and automatic updates work on Linux. Windows packaging/updating, AppImage, `.deb`/`.rpm` packages and delta updates are not implemented yet.
- **No embedded browser, editor or terminal.** Browsing pages, editing code, diffs and embedded terminals are outside the current scope. `.html`/`.htm` file previews have a **Source** / **Rendered** toggle: the rendering is a static Blitz page drawn on the CPU (400 px wide, first 1200 px), with no JavaScript, no network loads, no images and no active links. Clicked links in chat and group rooms open in the system browser only after a confirmation card, and only when they pass the group link policy (public `http(s)` without credentials, no local or private hosts); `javascript:` and `data:` links stay inert text.
- **Markdown subset.** Headings, paragraphs, emphasis, inline code, links, blockquotes, lists (including nested and task-list checkboxes), rules, pipe tables, footnote definition blocks and fenced code are supported. Raw HTML is shown as literal text for safety under an explicit deny-all tag/attribute policy; `mermaid` fences render through the native `rune-mermaid` crate (17 diagram types, real arrows/routing/subgraphs, source-block fallback on errors, no native scripts/network), while rich HTML is not rendered.
- **Session import.** Transcript export is supported through the gateway with a local Markdown fallback. The upstream canonical gateway contract has no `session.import` RPC (foreign-session transfer uses `session.foreign.*` and `session.mutate` import), so importing session archives is not offered as an action; only export is wired.
- **Remote sign-in.** Username/password, Hermes Desktop cookie reuse, static tokens and unauthenticated gateways are supported; OAuth/OIDC browser sign-in is not.
- **One active connection and turn.** Use one gateway profile at a time; session switching waits for an in-flight turn.
- **Approvals and clarify.** Approval cards and canonical clarify prompts are supported; editing a command on an approval card is a local copy only (the gateway executes the original command).
- **Credentials stay in memory.** Restarting Hermes Rune requires signing in to a password-protected remote again.
- **System tray on Linux** needs a StatusNotifier host (KDE, waybar, most bars; GNOME needs an extension).
- **Rune is pre-release.** Its API can change between revisions; this project pins a single Rune revision.

## License

MIT. See [LICENSE](LICENSE).

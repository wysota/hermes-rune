# Changelog

All notable changes to Hermes Rune are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
Release sections use the heading form `## [X.Y.Z] - YYYY-MM-DD`; release notes published on
GitHub and shown inside the app are extracted from the matching version section.

## [0.2.0-beta.2] - 2026-12-27

### Added
- Native system notifications through Rune's safe `rune-notify` wrapper (D-Bus `org.freedesktop.Notifications`/portal on Linux, platform backends elsewhere; no `unsafe` in `apps/desktop`): a shared layer reports Available/Blocked/Unsupported without panicking or blocking the UI, posts stable ids with title/body/app icon and non-secret click routing, redacts and shortens snippets, deduplicates by prompt/action/turn identity and throttles per kind/route. Settings → Keybindings & notifications → Notifications has safe persisted master and per-kind booleans (turn finished/failed, clarify/input, approvals, group attention, scheduled/background tasks), service status, **Send test notification** and **Check availability**. Event triggers cover background turn completion/errors for tracked chat sessions (bounded LRU, no cron/messenger spam), clarify questions (single/batch/legacy server request, including another session while focused), approvals (redacted tool/command summary, never Allow/Deny from the notification), group room pending actions/blocked state (deduplicated, quiet for the focused open room) and explicitly tracked scheduled/Inbox jobs. Clicking restores/focuses the window and routes to the exact session, approval/clarify card, Inbox result or group room without sending or approving anything; documentation and mock/headless tests cover preferences, unsupported/denied, redaction, focus/click routing and the absence of `unsafe` blocks.
- Host terminal tabs survive a relaunch: the gateway terminal id and the last 200 lines of output are saved in `terminals.json` in the Rune config directory, each tab reattaches to its shell, and an expired shell is replaced by a new one under the saved output (HER-322).
- The host terminal sends mouse reports when the program asks for them (left button press, release and drag, and the vertical wheel, in SGR or X10 form), and the screen scrolls its last 500 scrollback rows. Quitting the app detaches live terminal sockets first.

- Inline shortcut editor in Settings → Keybindings: shortcut keycap labels are clickable buttons
  with hover/press highlighting and replace the old per-row Rebind/Reset buttons and Save/Cancel
  input. Clicking a label swaps it inline for a red **Remove assignment** action and a rounded
  **Press keys** capture box; the next valid chord applies immediately, conflicts and
  modifier-less keys keep capture open with an alert, Escape cancels, and **Remove assignment**
  persists an unassigned state rendered as clickable **Not assigned** (hidden from command-palette
  shortcut hints). Global reset-all remains; state/UI tests cover clicks, conflicts, unassigned
  persistence, palette hiding and Escape.
- OpenCode-style shortcut keycaps across the app: a shared compact square keycap primitive now
  renders keyboard hints instead of raw chord strings in the composer footer (`Enter` send,
  `Shift`+`Enter` / `Ctrl`+`J` newline), command palette item shortcuts and footer navigation
  hints, and Settings → Keybindings rows (plus the suggestion hint's `Tab` key). Full mode uses
  readable labels; the existing **Compact keybindings** preference folds modifiers and special
  keys to compact symbols (`⌃`, `⇧`, `⏎`, `⇥`, `⎋`). Keycaps keep accessible labels and clear
  contrast on dark/light themes, with state/UI tests for labels, compact mode and layout.
  Command-palette result shortcuts reserve a wider right margin so they stay clear of the
  scrollbar, whose track is transparent.
- A **Terminal** tab in the right sidebar opens a gateway host terminal for the active connection. It starts at once: the confirmation step (host, profile, start directory) is not shown yet. The panel has keyboard input to the focused tab, a status line, and **Reconnect** after a stop that needs you (taken over, sign-in, failed). Output goes through a VT/ANSI emulator with colours, the alternate screen, scroll regions, OSC title and cwd, and DSR/DA replies. Local attach reports unavailable until the gateway offers a native host-terminal ticket. There is no local PTY or shell fallback.
- The protocol has a host terminal socket client (`WS /api/host-terminal`): metadata, replay, raw output bytes, input, resize, detach and an acknowledged close action. A close is reported as success only after `{closed: true}` and the normal close. Close codes 4401, 4403, 4404, 4408, 4409, 4410 (process exited or expired), 1001, 1011 and 1013 map to stable outcomes.
- Group room attachments: composers advertise **Attach files** (`groups.attachment.upload`)
  and accept picked, dropped and pasted files, queueing additions during an in-flight batch
  without dropping them. Chips show kind/name/size/status with remove and retry for a failed
  item; uploads validate names/MIME/kind/magic bytes/15 MB per file/8 files/25 MB per message,
  send strict base64 without `data:` prefixes, reuse one idempotent `upload_id` on retry, keep
  already-uploaded chips when a batch fails, and retain only the five-field manifest
  (`attachment_id`, `kind`, `name`, `mime`, `size`) from upload responses while discarding
  storage metadata/paths. Send is blocked until every selected attachment has a confirmed
  manifest, allows attachment-only messages, and carries the exact manifest array in
  `groups.send` and the prepared-send journal. History renders `payload.attachments` as chips
  and offers inline image previews and **Save** only for attachments in events from the open
  room while `groups.attachment.download` is advertised; downloads use a sanitized basename in
  the Save dialog, never open files automatically, ignore stale/cancelled replies after room,
  profile or connection changes, and map `permission_denied`/`invalid_params`/
  `runtime_coordination_required`/missing-method/transport refusals to safe messages. Protocol
  validation/base64/magic/name/limit helpers and `groups_attachments` tests, state mock-gateway
  upload-retry/send/download-preview-cancel tests, headless composer/history/download-dialog
  tests and demo `group-room` attachment chips/preview cover the flow.
- The protocol resolves the gateway host terminal target (`WS /api/host-terminal`) and mints a one-use `host-terminal` ticket for remote and signed-in gateways. Local attach and gateways without the path report an explicit unsupported state; there is no local shell fallback. Tickets travel only in the WebSocket subprotocol.
- An archived session's preview that fails (404, network error) shows a message and leaves the active session alone. A preview whose session leaves the archive is closed, so no hidden or empty panel stays behind.
- The project selector shows a loading row while the project tree loads, and a short error message with Retry when it fails. An older gateway without `projects.tree` keeps the selector hidden, as before.
- Settings → Operations → Starmap has a dedicated panel from `starmap.get`: a summary, categories with counts, node and memory-card rows, and a read-only detail pane. Lists are capped with an explicit truncation note; empty, stale-selection, loading and error states are explicit, and raw JSON is no longer shown for this module.
- Settings → Operations → Inbox has a dedicated panel: a list of delivered runs with the sender, unread and running status, time and session, plus a read-only plain-text preview of the selected item. Empty, stale-item, loading and error states are explicit, and raw JSON is no longer shown for this module.
- A gateway WebSocket close with code 4403, 4404 or 4500 shows a readable reason ("the gateway refused this connection" and so on) with the code kept in brackets, instead of the raw close text.
- Gateway group chat management: header **Rename**, **Members**, **Settings** and **Dissolve**
  actions appear only when the gateway advertises their methods and operate on the bound room
  without losing transcript, attachments or member identities. **Members**
  (`groups.members.update`) is blocked during active/retryable work, locks remote peer seats,
  offers seatable local bots with search and explicit conflict/reserved/size/lead-before-remove
  validation, sends a stable `event_id` with `expected_revision`, keeps safe redacted
  `room_membership_busy`/`data.detail` errors and drafts in the dialog for retry, and refreshes
  the room/list after `room.members_changed` (`members` + `previous_members`) while preserving
  historical attribution. **Settings** (`groups.context`) validates purpose (500 chars) and
  shared notes (trimmed UTF-8 byte counter capped at 4096 B), offers routing only from
  `driver_status.routing_modes`, chooses the lead from current members, omits unchanged optional
  routing/lead fields, shows the `room:<room_id>@<profile>` delivery target, and keeps rejected
  drafts with a stable retry `event_id`. **Rename** (`groups.rename`) trims/validates names up to
  200 chars, reuses its event id on retry, refreshes the header/list and owner preference, and
  shows errors beside the field. **Dissolve** (`groups.disband`) asks for confirmation, retains
  one `cancel_id`, closes the workspace/drops the binding and owner record only after a matching
  finite tombstone, and maps every typed refusal (`peer_unreachable`,
  `room_stop_pending`, `member_home_unknown` with `hosted_rooms.profiles`,
  `room_disbanding_retry`, `peer_revoke_unsupported`, `runtime_coordination_required`, plus
  fallbacks) without claiming work stopped except for the two peer-revocation cases. A gateway
  that no longer advertises membership editing for a room with a recorded membership change
  shows a history-only notice and disables Send. Protocol builders/DTOs/refusal decoding, state
  validation/error tests, a mock-gateway retry/response test, headless dialog tests and the
  `group-room-settings` demo scene cover the feature.
- The Operations → Capabilities panel lists the gateway methods this app calls under "Required by this app", marking each as supported, unsupported, not reported or missing from the gateway. The list is read from the operational modules, and a gap is only described, never blocking.
- Tool rows and their action headers render backtick code spans as code instead of showing the backticks, including the running shimmer title.
- The composer history ghost stays visible in a long, scrolled draft: the composer now grows to about seven lines and then scrolls, and the ghost follows the field's scroll offset and is clipped to the field.
- Checkpoint diff files show their own `+added -removed` counts and collapse or expand from the file header. Collapsed files hide their rows but keep their keys; the line budget still applies.
- Checkpoint diffs in the right sidebar have **Copy diff** (copies the whole diff text, not only the visible part) and **Show more**, which reveals the diff in batches of 320 lines up to a 1280-line safety cap. The cut notice names the shown count and the cap; a new diff or a session change starts again from the first batch.
- Composer next-message suggestion UI: an offered `prompt.suggestion` replaces the empty composer's placeholder with the suggestion as dimmed plain text (trimmed, capped/wrapped with ellipsis for very long text) and a clickable `Tab` role=button badge (`composer-prompt-suggestion-hint`, focus-preserving on press, accepting like Tab) beside the field so it never collides with the footer keyboard hint or clips in narrow windows. Plain `Tab`/`Right` accept as one undo step without sending and keep focus (second Tab moves focus normally); `Esc` dismisses only the shown suggestion until the next one; `Enter` on an empty composer stays a no-op; typing any character (including whitespace) or clearing, attachments, busy/blockers, editing/queue-edit, loading, open completion popups and disabling Composer autopredict hide it immediately; the suggestion hides whenever a non-empty draft enables the history ghost (never both). Light/dark, narrow-window, modifier/IME, undo, click and `autopredict-suggestion` demo scene headless tests cover the flow.
- `.html`/`.htm` file previews have a **Source** / **Rendered** toggle. The rendered view is a static page drawn by Blitz on the CPU, off the UI thread, with no JavaScript, network loads, images or active links; files over 512 KiB are refused.
- Next-message suggestion state tracking: each profile workspace keeps bounded (64) isolated
  `PromptSuggestionTrack`s keyed by runtime session id, fed in wire order only by
  `message.start`/`message.complete`/`prompt.suggestion` with a session id and reusing the pure
  protocol rule (new start resets the turn, suggestions require the newest completed turn's id,
  malformed/blank/stale frames are ignored). The active composer gate offers a suggestion only
  with autopredict on, ready composer, empty draft (whitespace blocks), no attachments, not busy,
  and no approval/clarify/server-request, edit, queue-edit, history/session loading or reconnect
  blocker; acceptance fills the draft as one undo step without sending and keeps the track,
  while Esc dismisses only the currently offered suggestion until the next one/turn. Old
  gateways stay silent, frames from other sessions never change active transcript or sanitized
  notes, and state tests cover anchors, isolation, session switching, cap/eviction, blockers
  and accept/dismiss/undo.
- Composer prompt-history ghost completion: while **Composer autopredict** is On, typing a
  prefix of the last line of a clean history entry paints the remaining suffix as a dimmed ghost
  after the caret via a mirrored invisible-draft layout, so wrapping and baselines match the
  field; it stays hidden and inactive when the suffix would wrap or scroll, the selection is not
  collapsed at the document end, the field is unfocused or IME-composing, a completion/history
  popup is open, autopredict is off, or the matching entry is rolled back. Plain `Tab`, `Right`
  and `End` accept only the painted suffix as one undo step without sending, keep focus and hide
  the ghost immediately (a second `Tab` moves focus normally); modified keys, `Enter`, `Up` and
  `Esc` are unchanged, and the overlay is inert/accessibility-hidden with the stable
  `composer-history-ghost` key. Pure matching, state/undo/rollback/layout-gate, and headless
  tests cover newest/multiline/Unicode/blank matching, all three accept keys, modifiers, second
  Tab, selection/IME/popup/focus/preference, undo, light/dark themes, attachments and narrow
  wrapping; the `autopredict-history` demo scene renders it.
- The profile picker shows each profile's background connection state (Connected, Connecting, Disconnected or
  Connection error) from the connection registry, without switching profiles.
- Fenced `diff` and `patch` blocks in chat show added and removed lines in the theme's diff colors. Blocks with
  no added or removed lines stay plain code.
- The archived session preview shows tool calls and images as short placeholders, and a **Load older messages** control fetches the next older page with the gateway cursor without changing the selected session.
- **Composer autopredict** preference (default On) in Settings → Preferences → General: On/Off
  toggle with `settings-composer-autopredict-on/off`, accessible state and settings search keywords
  (`autopredict`, `ghost`, `suggestion`, `composer`, `history`). Old preference files default it to
  On; it round-trips as one safe boolean without prompt/history/secret data and applies immediately
  without closing Settings. Turning it Off suppresses autopredict layers/key capture and stops
  background `prompt.history.list` refreshes (in-flight add updates may still settle the history),
  while turning it On restores cached suggestions and refreshes stale history without losing the
  draft or focus. State/mock-gateway/headless tests cover defaults, round-trip, toggling, search
  filtering, draft/history preservation and disabled refresh; demo mode never writes real prefs.
- Shared composer prompt history cache: `Up` on an empty draft merges newest-first clean own text
  prompts from the current chat with the in-memory per-connection/profile shared history (1000
  entries / 2000 chars / dedupe / blank and secret-shape filtering). The cache clears on
  disconnect/profile change (not session switch), refreshes in the background at most every 60 s
  without retry storms, and ordinary sends/queues/steers optimistically add the trimmed prompt via
  `prompt.history.add` with the active profile; `remembered:false`, RPC errors, timeouts and
  `-32601` roll the entry back silently while older gateways fall back to current-chat prompts.
  State/mock-gateway/headless tests cover limits, owner reset, refresh throttling, concurrent
  read/add merge, rollbacks, unsupported methods, local priority and credential-shape pre-checks;
  prompt text never reaches logs or disk.
- Protocol foundation for composer autopredict: `prompt.history.add` has a one-field `text`
  request builder plus the active-profile envelope and a tolerant `{ok, remembered}` result DTO;
  `prompt.history.list` stays `{}`. A pure Rune-free `prompt.suggestion` reducer anchors suggestions
  to the newest non-empty `message.start` turn id, accepts only non-blank text after that turn's
  `message.complete`, trims accepted text, resets on a new turn, supports Esc dismissal and
  composer busy/draft/attachment/blocker gating, and accepts only plain Tab/ArrowRight without a
  menu/IME/modifiers. No UI or prompt text logging is added in this step.
- The device-code sign-in card lists every cloud region the directory knows, including configured and
  discovered ones, instead of only Gateway and Nous Portal. **Refresh regions** loads discovered regions
  from the portal in the background and keeps the current list on failure. Portal regions ask for a Hermes
  Cloud agent id, held in memory only; an empty id gives the existing missing-agent message.
- Settings → Billing & usage has a headless test with loaded data (cards on one row at 1240 and 1024 px,
  equal heights) and a `settings-billing` demo scene.
- Group room content safety: room messages and read-only archived history render Markdown through
  a restricted mode that keeps raw HTML literal, shows `MEDIA:`/images/previews/directives and rich
  `listing`/`mermaid`/`svg` fences as inert source only (no media/image loading, directive cards or
  diagram renderer), highlights `@handle`/reference mentions without links or auto-addressing, and
  only opens explicit public `http(s)` links after click. Localhost/`.local`, file/app/mailto
  targets, loopback/private/link-local IPv4/IPv6, mapped IPv4, credentials and sensitive URL query
  keys are blocked with readable inline reasons. Group create diagnostic details are redacted for
  tokens, cookies, Authorization/Bearer values, passwords, API keys, credential URLs and peer grants;
  the `group-room-safety` demo scene and `group_content_safety` protocol/state/headless tests cover
  XSS vectors, blocked links, images, `MEDIA:`, directives, fences and redaction.
- Operations → Logs has a Live tail toggle. While the Logs view is open in Settings, it re-reads the
  newest page every 3 seconds without collapsing expanded rows or flickering the list. It is off in
  demo mode and without a gateway connection, and it stops when the view or Settings is closed.
- The model picker list shows an always-visible scroll bar when the models overflow, the same bar
  as Settings. The cut last row under the edge fade stays as the scroll cue, and the list stays inside
  the popover frame.
- Chat code blocks have a Copy button in their header that copies the block's exact source,
  including streamed blocks. Mermaid source fallbacks are unchanged.
- Gateway group chat room controls and driver pending actions: Stop keeps one `cancel_id` per
  request, runs independently from an in-flight send, fences a send that may have published with a
  fresh `cancel_id` after settlement, holds unsent words, blocks Send until the fence settles, and
  keeps **Stop requested** until the driver confirms no work/pending actions/unfinished counts
  before showing **Stopped**; Continue resumes a bounded discussion when `groups.continue` is
  advertised; pending-action cards render bot avatar/name with exact identity writes for Retry,
  confirmed Discard, and Approval (offered `once`/`deny` choices only, checkable command/plugin
  label before Allow, Deny as safety action before method confirmation, Refresh for opaque
  details). Readable refusal messages cover busy sessions, unreachable/outdated peers, membership
  and method errors, action errors leave cards in place until state refresh, and the
  `group-room-pending` demo scene plus protocol/state/headless tests cover the flows.
- Operations → Webhooks shows the endpoints from `webhooks.list` as rows: name, inbound or outbound
  direction, enabled state, event count and last delivery. Secret fields are never read. Gateways that
  report no endpoints or no webhook list get an explicit empty state; the raw JSON stays below.
- Operations → Capabilities shows `runtime.describe` as a structured panel: version, protocol, status
  and gateway, then the feature matrix marked supported, unsupported or not reported. Only those fields
  and feature flags are shown; other payload values stay hidden. The raw JSON stays below as before.
- Repository checkpoint and session workspace diffs in the right sidebar now use a bounded
  unified-diff viewer: file path headers and header/hunk/added/removed/context/meta lines are
  color-coded in dark and light themes, with per-diff file/`+`/`-` summaries, explicit
  loading/empty/unavailable/error states (including gateways without `rollback.session_diff`),
  line/character/320-line caps with a truncation notice, stale-view clearing on session switch,
  workspace move and restore, post-restore refresh, and demo scene `rollback-diff`.
- Dedicated Operations → Messaging panel for `messaging.status`: tolerant parser accepts platform/channel
  arrays or name-keyed maps and common field aliases, then renders structured cards with name,
  connected/disconnected/unknown status, mode, last activity and conversation/channel counts.
  Credentials in the raw response are redacted before storage/display, with explicit empty/loading/error
  and Refresh states; demo scene `operations-messaging` plus state and headless tests cover cards,
  redaction, alternate shapes, empty/error refresh and light/dark themes.
- The sidebar has a project selector built from the gateway's project tree. Choosing a project shows
  only its sessions, with a count per project and a message for an empty one. Without a project tree
  (older gateways, or a failed request) the selector is hidden and the flat list stays. The choice is
  kept per profile for this run only; it is not saved across restarts yet.
- Message-level **Branch from here** now always opens a preview card with the copied-message count,
  the last copied message, and an optional branch title (trimmed; empty leaves the gateway's
  default title, over 200 characters is rejected inline). Confirmation sends the title in
  `session.mutate {operation:"branch"}` with `through_message_id`, and success notes name the
  source advisory plus gateway-provided child title; cancel/new-chat/session switches clear the
  title draft. Protocol/state/headless coverage includes scope counts and previews, custom/empty
  titles, validation, and demo/local dispatch.
- The `@` list offers the context references the Hermes gateway expands itself: `@diff`, `@staged`
  and `@git:N` (last N commits with patches). A `@git:` count outside 1 to 10 is refused before
  sending, and the draft is kept. Other `@` sources are not added: the gateway contract has no
  clipboard or artifact reference.
- Pinning a session also sets its pin on the gateway (`PATCH /api/sessions/{id}`). Pins the gateway
  already reports are adopted on the next list refresh, so pins from another device show up. If the
  gateway refuses the change, the local pin stays and the sidebar shows why.
- Archived sessions have a Preview action that opens a read-only view of their most recent messages
  under the row. Preview never selects or attaches the session and does not touch the draft. Close
  hides it. Tool calls and images are not shown in the preview.
### Fixed

- `plugin.request` is answered from the desktop's handler registry for its plugin and request name. A request with no
  handler, or a malformed one, gets `{ok: false, error}` and no card, so nobody is asked to type a plugin answer. Device,
  terminal and preview requests stay refused until their desktop side exists.
- Background connection changes (drop, reconnect attempt, reconnect failure, recovery) reach the UI through a status
  stream from the connection registry, so the profile list updates without a profile switch. A recovered background
  profile also drops its stale "Connection lost" note.
- The profile picker list is sized from its measured rows instead of a fixed height per profile, so rows
  with and without a model line are no longer cut off or padded. Longer lists stop at a cap and scroll.
- Clarify questions render backtick spans as code, with no literal backticks, using the same helper as
  approval cards.
- A background profile that the supervisor reconnects without a notice now gets its current connection
  instance when you switch to it, and its stale "Connection lost" note is cleared once it is ready.

### Changed

- The Logs live tail tick is covered by a headless test against a mock gateway: it re-reads page 0 silently, keeps expanded rows, and stops when Settings closes or the module changes.
- Clicked links in chat and group rooms no longer open by themselves. Each link is checked by the group link policy and then waits for an **Open in browser** confirmation; blocked links (credentials, local or private hosts, unsafe schemes) show their reason. The app still has no embedded browser.
- The composer footer picks its keyboard hint from the composer width: the full hint when it fits, the
  short "Enter = send" when only that fits, and none when the row would wrap. At 1240×800 the footer is one
  row again, with the status still visible.
- The Usage & billing summary cards are capped at 340 px. A card that wraps alone keeps that width instead of
  stretching across the row, and cards do not keep growing in very wide windows. Cards on one line keep equal heights.

### Fixed

- Long raw keys in the Operations and Billing & usage lists no longer run into their values; the key
  column is 310 px and truncates anything longer.
- Agent configuration sidebar now scrolls the active section tab (including Skills, Toolsets and
  MCP servers) fully into view on open and when switching sections, with scroll margin and bottom
  padding so the last row has breathing room and the CAPABILITIES heading stays visible. The
  search field and **New agent** action moved to a fixed header above the scroll region so they
  stay reachable while the directory/sections scroll; covered by state/render-tree checks for
  `agent-skills`, `agent-toolsets` and `agent-mcp` plus headless click/programmatic section-switch
  tests in light and dark themes.
- Settings cards for Billing & usage, System, Saved connections and Operations now use the same
  inner padding as settings rows, so their text no longer touches the card border. A headless audit
  checks every settings section at 1240×800 and 1024×720.
- The composer footer no longer overflows under the right sidebar: its controls wrap onto a second
  row instead of pushing the keyboard hint and status text past the composer frame. Covered by a
  headless test on the `files` and `file-preview` scenes at 1240×800 and 1024×720.
- Approval cards render backtick code spans in the description, risk and why lines as inline code
  instead of showing raw backticks. Other text, including links, @-mentions and markup, is shown
  exactly as sent and stays inert.
- The profile picker sizes its list for the tallest profile row, so the model line of the last
  profile is no longer cut off; longer lists still scroll.
- Connection supervision now has one owner per active profile: the desktop app registers its active
  connection with registry supervision explicitly disabled (`register_with_policy` /
  `set_auto_reconnect`), so State's backoff/retry loop and the registry supervisor cannot dial
  competing hidden sockets during a gateway outage. After exhausting `max_attempts` the registry
  supervisor stays alive in `Error` with its safe `last_error`, resumes a fresh backoff cycle after
  `max_delay_ms` (or immediately on a policy change) and installs a fresh instance on recovery;
  covered by protocol tests and a headless State + mock-gateway integration test.
- Cancelling browser OAuth now aborts an in-flight authorize preflight request (async request
  future dropped with its worker) instead of leaving the thread until the 15 s timeout, with the
  slow-gateway cancellation test asserting a prompt return.
- Browser OAuth launch failures now keep the sign-in card with a **Copy link** action and a
  readable fallback message (tested with an injected launcher error), so a missing `xdg-open` or
  broken browser integration never strands the user.
- Native browser OAuth sign-in cancellation now returns immediately even while the header-authenticated
  authorize preflight is waiting on a slow gateway (preflight runs cancellably off the worker), and
  end-to-end headless tests with a real Rune `AppHandle` cover connection headers on
  authorize/token/refresh/ticket requests, external redirects, browser-limitation messages and
  cancelling a slow preflight without opening a browser.
- Compaction handoff rows no longer render their raw `[CONTEXT COMPACTION — REFERENCE ONLY]` /
  `[CONTEXT SUMMARY]:` model instructions as ordinary chat bubbles: the timeline now mirrors
  Hermes's display projection, hiding pure handoffs and compressor continuation markers while
  unwrapping merged prior-tail/live-ask carriers (including hidden-flagged and REST-refreshed rows)
  so only the preserved user ask or reply appears.
- Updated the pinned Rune revision to `fe9b5cfd` which includes the image-atlas residency and
  visible-slot pinning fixes, so avatars and inline images no longer disappear until hover
  triggers a repaint.
- Right-sidebar UI test helper scrolls against the actual `right-sidebar-content` viewport
  rectangle instead of fixed y bounds, making deterministic interaction checks reliable.
- Release workflow caches Rust build artifacts (`Swatinem/rust-cache`), disables incremental
  compilation, runs the workspace tests in one locked invocation and supports `workflow_dispatch`
  `dry_run=true`. It now runs `test` and `build` in parallel jobs with separate cache keys and a
  post-build `linux` packaging/publish job. Measured for `v0.2.0-beta.1` on 2026-12-25: cold run
  `51823071222` 8m34s total (previously `51814168390` 10m59s), warm run `51824147682` 2m33s
  (previously `51815578521` 2m25s), meeting the <3 min warm setup+test target. Cost: parallel
  runner minutes and two `rust-cache` entries; `sccache` considered but not added.
- Client-owned slash aliases (`/compress`, `/title`, `/fork`, `/new`, `/reset`) now route to the
  same local handlers and appear in the `/` completion popover, and `unsupported_command` refusals
  fall back to local handling for client-owned commands.
- Right-sidebar session controls now expose the previously unwired actions: steer a live
  subagent, refresh session controls, show the session workspace diff, and move the session
  workspace directory; queue edits detect unchanged text without sending an RPC. Clippy cleanup
  removes all workspace warnings and `scripts/phase0-check.sh` now runs clippy with `-D warnings`.
- Client-owned slash commands (`/help`, `/undo`, `/retry`, `/branch`, `/compact`, `/rename`,
  `/archive`, `/delete`) run locally before `slash.exec` again, matching v0.1.1 and the gateway's
  desktop-owned command parity instead of relying on a method-not-found fallback.

### Added

- Gateway group room sending with a durable idempotent journal: one atomic CAS-guarded prepared
  `groups.send` intent per `(connection, profile, room)` outside preferences/backups with limited
  permissions, `event_id`/payload/`thread_id` (default event id), attempt counter and handed-back
  flag; the screen blocks Send until the journal reads, and an unreadable entry shows only
  **Try reading again** without overwriting it. Each request increments attempts before leaving;
  `data.admitted === false` or a request proven never to leave decrements attempts and returns
  the words/thread to editing at zero (`handedBack`), a confirmed receipt requires matching
  `client_event_id` and `accepted !== false` then compare-deletes the intent and refreshes the
  feed, and timeouts/undecorated refusals/unconfirmed replies keep the intent for **Retry** with
  the exact same `event_id`. Sending replaces a handed-back intent with a fresh event id, a
  shared intent from another window is sent first while this window's draft/thread are restored
  after it finishes, stale or wrong confirmations cannot clear a newer intent, failed journal
  cleanup is retried before the next Send, errors show below the composer without losing text,
  and sending/pending/journal-error/retry states disable Send (and input while busy). Protocol
  helpers validate send receipts and admitted-nothing proofs; state/mock tests (`group_room_send`)
  cover journal CAS/validation/malformed files, confirmed delivery, timeout + same-id retry,
  `admitted:false` handback, undecorated refusal, stale/wrong receipts, unreadable journal reload
  and shared-window restoration, plus headless composer states and demo Send marking own
  messages as **You**.
- Native group chat room workspace view: a full-page room header with Back, room name/binding,
  member chips showing live tool/time/outcome/stalled status, waiting/blocked/approval summary
  (a stopping-only settlement is not called blocked), driver-unavailable and disbanded banners,
  and Stop/Rename/Members/Settings/Dissolve skeleton actions gated by confirmed gateway methods.
  The transcript renders user messages as “You”, scheduler posts with a **Scheduled** badge,
  member messages with historical roster attribution, `@handle`/time/thread labels and
  `turn.tools`, turn failed/cancelled/deferred, member unavailable, stop requested, bounded/
  settled/message-cap activity notices, member added/removed rows, routed/continued/assignment
  rows and `@mention` handoffs while dropping unknown/transport events so raw payloads never
  appear. Thread state adds a reply chip with thread id/message count, persists the reply
  `thread_id` in the composer (and `@handle` prefix for active members), supports replying to
  departed historical members in their old thread and **New message** reset; cycle focus follows
  the reply/newest user thread. Loading, empty, read error + Refresh, timeout and disbanded states
  keep the last good log visible; the composer skeleton is multiline with round/limit footer
  and Stop requested indicator while stopping (sending is covered above; attachments remain a
  later task). Includes state tests (`group_room_view`) and headless Rune tests for all event
  kinds, threads, gating and light/dark scenes `group-room`, `group-room-light`, `group-room-empty`,
  `group-room-error`, `group-room-loading` with render/tree outputs.
- Gateway group chat room feed sync (`groups.state` + `groups.log`): one serialized read with one
  queued follow-up shared by push/poll/refresh/retry callers, mutation invalidation that drops an
  in-flight result and forces a fresh read, and rejection of stale replies from another
  route/socket generation or selection. Log pages follow `since_seq` (`limit` 100) while `has_more`
  and must stay contiguous after the cursor; gaps, duplicates/backwards sequences and empty
  `has_more` pages become the static “Couldn't load more of this group chat's history” error. The
  log resets on an `authority_epoch` change or a shorter re-hosted log, skips log reads when
  `latest_seq == cursor`, keeps the last good snapshot/log across failures and maps timeouts to the
  static “gateway may be waiting for the bot's computer” message with Refresh/Retry support.
  `groups.changed` filters by connection tag and touched room, dedupes `broadcast_id`, triggers an
  immediate read and leaves polling at 2 s (15 s backstop only when `change_events` is true). Pure
  protocol derivations add per-thread user discussions/focus, member outcomes (`turn.settled`
  passed/replied, failed reason/detail, cancelled, deferred unavailable), live status priority over
  outcomes with 120 s stalled calculation, 1-based room round cycles/stop confirmation (no
  stopped until counts/activity/pending actions are clear), and `@mention` handoffs followed by a
  turn in the same discussion. Includes protocol fixture tests (`groups_log`) and state/mock-gateway
  tests (`group_room_feed`) for paging, gaps, epoch resets, timeouts, push filtering, read
  serialization and queued reads.
- Session artifact gallery in the right sidebar: a closable **Artifacts** tab (also opened from the
  right-sidebar header **Artifacts** button, and shown by the `artifacts` demo scene) derives
  the selected session's artifacts from assistant `MEDIA:`/Markdown image/preview blocks, tool
  vision images and user attachments, exposing thumbnails, click-to-preview full images, Save via
  the existing image-save/`download_media_asset` path, explicit empty/loading/error/Retry states
  and an idempotent tab opener. New artifact source policy validates schemes/traversal/control
  characters and source/data limits before preview or download: only local paths, HTTP(S),
  `attachment:` previews and PNG/JPEG/GIF/WebP `data:` images are accepted; unsafe schemes,
  traversal and oversized/damaged embedded data become static rejected placeholders without
  showing/retaining the raw source, binary files are download-only, and image-sync now uses the
  same strict validation so rejected resources are never auto-fetched. Includes media policy,
  state extraction/save/retry tests, headless gallery/empty/error/save tests and render/tree
  `target/artifacts.png` / `target/artifacts-tree.json` for `--scene artifacts`.
- Gateway group chat creation dialog and idempotent create flow: **New group chat** now opens a
  modal with a searchable picker of 2–6 bots on the current connection (filtered by
  `seatable_profiles`, with a clear note that bots on other computers/peer support are coming),
  a required name (max 200 chars), selection counter, local roster validation (case-insensitive
  unique member ids/handles/profiles, reserved `@all`/`@everyone`, off-connection/non-seatable
  rejection, local `target: {kind:"local"}` members) and concrete inline reasons. Creation freezes
  one `groups.create` payload per route+name+bots (same `room_id`/members retried after an
  uncertain lost/timeout response; coded refusals end the intent and map roster `data.detail` plus
  known `room_id` conflicts to safe messages; a refused retry of an uncertain intent blocks new
  creates until the list is refreshed/reopened), re-reads `groups.capabilities` before the first
  write and requires a fresh Create click when the plan changed or became unavailable, blocks
  double-submit/loading edits, preserves the draft on plan/unavailable errors with Retry, and on
  success persists a non-secret local owner record `(connection, profile, room id, name)` and
  opens the returned `room_id` in the room list/selection. Includes protocol `groups_create`
  roster/builder tests, state mock-gateway lost-response-retry and coded-refusal tests, local
  validation/revalidation/demo tests, headless dialog tests and the `groups-create` demo scene;
  workspace transcript/log sync, posting and peer setup remain later tasks.
- Gateway group chat room list and sidebar section: the left sidebar now shows **Group chats**
  beside sessions for the active route, with **New group chat** placeholder entry point, room rows
  (initial avatar, name, member count), and explicit loading, empty, error + Retry states. The list
  loads every `groups.list` page (`limit`/`offset`/`next_offset`, `include_disbanded: false`),
  rejects equal/backwards/non-numeric continuation cursors with a safe “next page” error instead
  of looping, keeps the last good list beside a safe error when refresh fails (no raw transport
  text), and isolates state per `(connection, profile, socket generation)`, dropping late replies
  from old profiles/sockets. It refreshes on connection/profile changes, routed/deduplicated
  `groups.changed` notifications, own actions and a visible backstop timer; confirmed matching
  disband tombstones remove a room and clear its selection while mere list disappearance does not.
  Clicking a room binds its exact `(connection, profile, room id)` identity in the full-panel
  placeholder and keeps that binding across background profile switches. Includes protocol
  pagination validation tests, mock-gateway multi-page state tests, merge/route/tombstone/backstop
  tests, headless sidebar/selection/state tests and `groups-sidebar`, `groups-sidebar-empty` and
  `groups-sidebar-error` demo scenes; room creation and workspace transcript/post sync remain
  later tasks.
- Gateway group chat capability classification and availability gate: pure protocol classifier
  (`classify_group_capabilities`, `assess_group_capabilities`, method gate and cautious
  `seatable_profiles` reader) distinguishes canonical gateway/standalone, legacy Desktop-driven
  gateways, malformed shapes, `-32601`, driver-unavailable and transport failures. State keeps
  capabilities and methods per `(connection, profile, socket generation)` route, invalidates on
  reconnect/profile/connection changes, ignores late replies from old profiles/sockets, retries
  failed reads every 2 s while the group panel is visible and the socket stays open, and gates
  normal actions until a successful read (Stop/Deny remain offered while the list is unknown;
  missing list = all; explicit list filters; discard never invented locally). Adds a **Group
  chats** sidebar panel/full page with Checking, Ready (confirmed action chips + seatable
  profiles), and Unavailable states with safe static messages and Retry (no raw transport text,
  no actions before confirmation), a `groups-capabilities` demo scene, state/headless tests and
  README/CHANGELOG coverage.
- Gateway group chat protocol foundation in `crates/hermes-protocol/src/groups.rs`: profile-scoped
  parameter builders for every canonical `groups.*` method (capabilities, list, state, log, create,
  rename, members.update, context, disband, send, stop, continue, retry, discard, approve,
  attachment.upload/download and peer.register/invite/revoke) matching the gateway `_FIELDS`
  allowlist and omitting optional/null fields; tolerant serde DTOs for capabilities, rooms/members,
  context, driver/pending-action/activity status, log events, state, log/list pages and attachment
  upload/download results; structured error decoding that distinguishes `-32601`, known
  `error.data.reason` refusals, transport failures and `error.data.admitted == false` (the only
  proof a send published nothing, never inferred from a code or reason), without retaining raw RPC
  messages/details; and `groups.changed` parsing with per-connection/profile routing and
  `broadcast_id` deduplication. Covered by builder allowlist/no-null/profile-scope contract tests,
  DTO fixture tests for gateway and standalone shapes, refusal/transport tests and notification
  routing tests.
- Composer screenshot attachment flow: a **Screenshot** button in the composer controls opens a menu
  with **Capture window**, **Capture area…** (drag rectangle overlay with preview and Esc/Cancel)
  and **Choose image file…** fallback (image-filtered picker). Real host capture uses Rune
  `Tx::capture_frame` / `Tx::capture_frame_rect` and `FramePixels::to_png` in memory; Screen
  Recording permission denied/restricted shows a clear error with the file fallback, not-determined
  requests permission, and host/renderer unsupported or failed captures map to explicit errors with
  the same fallback. Captured/chosen bytes are validated as a supported image within the 16 MB
  composer cap and profile policy, attached as a removable preview chip ready to send, and never
  written to disk; cancellation, invalid/oversized files and stale late callbacks leave the
  existing attachments untouched (request sequence cancellation on cancel/session/profile/new
  chat). Includes deterministic fake-capturer state/UI tests, file fallback validation tests,
  headless attachment preview coverage and a `screenshot` demo scene/render.
- Deferred background workspace resume work: events routed to inactive profiles remain
  side-effect free but now record pending media/attachment preview sync
  (`deferred_media_sync`) alongside any replay-gap snapshot need; returning to the profile runs
  `sync_media` and `refresh_after_replay_gap` after the connection/profile setup instead of only
  syncing media too early. A 40 ms debounced profile-resume pass drops stale work when switching
  rapidly (generation counter), and switching away while a replay-gap refresh is in flight clears
  the stale loading state, restores `replay_gap_pending` with the refresh budget reset and lets
  the next return retry. Includes headless Rune tests for rapid-switch throttling with deferred
  media + replay gap and a routed background replay-gap/media test.
- Profile/instance-scoped inline media cache keys: gateway-served image paths are keyed by
  profile + live registry connection instance (default/demo fixtures and local `attachment:` /
  `data:` / `blob:` / `file://` / external HTTP(S) sources stay raw), so the same path in two
  profiles or after reconnect/profile rekey cannot overwrite or silently reuse another image;
  views/asset actions use profile-aware lookups with a newest-scoped fallback while disconnected,
  and new live instances fetch fresh media. Retained routes after disconnect are now bounded
  (default 5-minute TTL, max 8 entries, oldest evicted first; lazy expiry checked on every route
  read) with explicit limit/prune/clear APIs, and retained routes/session references are cleared
  on auth-gated sign-in requirements, reauth/logout, auth failure and before each interactive
  sign-in attempt. Includes media key/store isolation tests, registry TTL/cap/logout tests, State
  profile/rekey cache tests and a media scene render.
- Dedicated read-only Operations **Logs & maintenance** panel for the `logs` module
  (`logs.list` via the guarded `request_operation` namespace): normalized log rows with timestamp,
  color-coded level label, source/logger, message and optional metadata (defensive aliases and
  plain-string entries), level filters (All/Debug/Info/Warn/Error) plus case-insensitive text
  filtering over message/source/metadata/time on the displayed page, filtered count, Clear filters,
  explicit empty/no-match/loading/error states and Refresh. Row display is capped at 25 with
  Show all/Show fewer, long messages collapse to 220 chars/4 lines and metadata to 600 chars with
  per-entry Show more/Show less (expanded messages capped at 12,000 chars), and credential-like
  fields are redacted before display. Includes parser/formatting/filter/redaction tests, demo
  fixture, `operations-logs` render scene and headless UI tests; existing page-size/Previous/Next
  pagination is unchanged and the panel performs no writes or maintenance actions.
- Dedicated Operations **Usage & billing** panel for the `usage_billing` module, sharing the
  Billing & usage fixture and guarded `usage.summary` / `billing.status` / `subscription.status`
  collection (only through `request_operation`): summary cards for input/output/total tokens,
  cost/USD, period, plan, remaining credits, renewal and subscription status, plus separate
  Available/Unavailable/Error section rows so missing or refused methods never hide successful
  sections. Counts/USD use exact decimal/exponent parsing with thousands grouping and at least two
  currency decimals (no floating-point rounding; time strings are preserved verbatim), redaction
  masks `session_token`/`api_key` (covered by mock-gateway and fixture tests), loading/empty/error
  states and Refresh are explicit, and the same structured panel is reused on the Billing & usage
  page. Includes state logic/formatting/redaction tests, headless UI coverage and a deterministic
  `operations-usage-billing` demo scene/render; the panel is read-only and performs no billing
  writes.
- Server-request drafts and reconnect restoration by request id: generic server-request text drafts
  and structured option choices are stored per request id and survive reconnect queue reordering,
  approval command-editor drafts are keyed by approval request id (unifying canonical and legacy
  representations), and clarify per-question drafts stay tied to the prompt/request id across
  reconnects and profile workspaces; stale drafts are pruned after snapshot reconciliation and
  drafts clear on successful answers or `request.cancel`. Secure drafts retain secure masking in
  UI/Debug, are never persisted/logged, and a changed secret flag discards the old draft instead of
  transferring it. Resume snapshots now restore approval/clarify cards from `open_requests` (legacy
  `approval`/`clarify` entries) when `prompts` do not provide them, with prompts taking precedence,
  duplicate prompt ids/entries deduped, wrong-session requests declined, and non-approval requests
  still reconciled in snapshot order; `request.cancel` withdraws matching active/queued cards and
  drafts. Includes protocol parsing, State reconnect/reorder/security and headless UI draft-masking
  tests.
- Right-sidebar project file browser (`Files` tab from the sidebar header): loads folders lazily
  through the authenticated profile-scoped `/api/fs/list` REST route (or loopback local gateway),
  shows a bounded sorted folder/file list (max 500 entries with truncation notice), breadcrumb/root,
  Up/Refresh controls and explicit loading/empty/error states. Relative paths reject `..`, absolute
  paths and NUL; local helpers canonicalize root and target so escaping symlinks are rejected and
  hidden from listings; session/profile/connection changes cancel in-flight loads and clear the
  browser. Includes protocol mock-HTTP/local filesystem tests, a deterministic `files` demo scene
  and headless UI tests.
- Read-only file/code preview tabs for the right-sidebar project file browser: clicking a file opens
  a closable preview owned by the active profile workspace (preserved across profile switches,
  cleared on session/new-chat/reconnect changes) with numbered lines, per-extension syntax
  highlighting, language/byte/line metadata, and explicit binary, oversized/truncated (512 KiB
  preview cap, 1000 rendered lines), empty, loading, and error+Retry states; interrupted loads settle
  into a Retry message instead of spinning. **Copy content** (loaded text only) and **Copy path**
  work through Rune's clipboard and are verified in headless tests with a memory clipboard. Fetching
  uses the authenticated profile-scoped `/api/fs/read-text` route (or loopback local gateway) with
  path validation; previews are memory-only and never persisted. Includes protocol UTF-8 truncation,
  State workspace-isolation and headless Rune tests, plus a deterministic `file-preview` demo scene.
- Command-palette quality pass: deterministic fuzzy ranking with Polish diacritic folding,
  multi-token matching and stable category/title/id tie-breaks; per-profile recent commands
  (max 8 static safe `cmd.*`/`settings.*` ids, secrets/dynamic ids rejected, persisted in
  `preferences.json` and shown as a separate Recent section); `docs/action-palette.md` parity audit
  against OpenCode/upstream Hermes with explicit gaps; a `palette-light` demo scene for both-theme
  renders; large-list scoring and focus/regression tests.
- Command palette shell under `Ctrl/Cmd+P` (rebindable `command_palette` shortcut in Settings →
  Keybindings with conflict validation and reset): a modal searchable overlay with a combobox
  input, ARIA dialog/listbox/option roles, selected-row state, keyboard navigation
  (↑/↓/Tab/Home/End/Enter/Escape), mouse hover/click activation, explicit empty/no-match state,
  modal focus trap and focus restoration to the composer or Settings search. It is blocked while an
  approval/clarify decision or the connection dialog is open, renders in both themes, and has a
  deterministic `palette` demo scene. The command registry includes New chat (disabled with a
  reason while a turn is running), both sidebar toggles, transcript search, zoom in/out/reset,
  theme toggle and reconnect (disabled unless disconnected); every Settings section is reachable
  with bilingual English/Polish keywords and runs its existing `State` handler. Duplicate ids are
  rejected and disabled actions keep an explicit reason. Dynamic results come from the active
  profile only: sessions (title/id/preview, opening switches chat), projects derived from session
  working directories, profiles (switching preserves workspaces), and saved connections (metadata
  only — never URLs, tokens or headers). Selected-session actions cover rename, branch, archive,
  export, copy ID and delete (which routes through the existing destructive confirmation); a saved
  token connection missing its in-memory token opens the connection editor with a clear message
  instead of switching or showing secrets.
- Sidebar multi-select mode (`Select sessions` → checkboxes/row toggle, select-all/clear and a
  selected count): bulk **Archive**, **Export** (combined Markdown file) and **Delete** actions.
  Delete requires an inline confirmation with the selected count; each session gets its own
  outcome line and partial failures stay selected with a per-session error while successful
  sessions are still archived/deleted/exported. Selection is scoped strictly to the active
  profile's loaded sessions and clears on profile switch, session change, new chat, archive view
  or connection change; headless UI and state tests cover the bar, confirmation, demo mutations,
  export file contents and partial-failure reporting.
- Settings → Operations now has a dedicated Cron panel (`cron-panel`) rendering `cron.list`
  jobs structurally: name, schedule/frequency, next and last run, status/paused/disabled, last
  result and prompt preview, with a `cron-summary` count and explicit `cron-empty` state; demo
  fixture is deterministic and redacted, raw JSON remains available below for unsupported shapes.
- Settings → Operations now exposes module write actions through the guarded operational RPC
  router: cron job add/edit/pause/resume/remove, webhook secret rotation and inbox delivery retry,
  with required-field validation, redacted action responses and inline confirmation cards for
  destructive actions (remove job, rotate webhook secret). Logs support page-size selection
  (50/100/200), Previous/Next pagination via `logs.list` `limit`/`offset` with `has_more`/`total`
  detection, and operational responses additionally mask credential/bearer/passphrase/access-key
  fields; headless tests cover the controls, confirmation flow, validation errors and paging.
- Configurable cloud-sign-in regions (`hermes-protocol::cloud_auth`): validated region endpoint URLs
  (HTTPS outside loopback, no credentials/query/fragment, errors never echoing rejected URLs), a
  `CloudRegionDirectory` built from built-ins + `HERMES_PORTAL_BASE_URL`/`NOUS_PORTAL_BASE_URL`
  overrides + JSON config (`HERMES_RUNE_CLOUD_REGIONS`, `HERMES_RUNE_CLOUD_REGIONS_FILE` or
  `$HERMES_HOME/cloud-regions.json`) + optional portal discovery at `/api/oauth/regions`. Device
  sign-in resolves its region through this directory, and Portal tokens are mapped safely to a
  gateway session: same-origin gateway regions verify socket-ticket support, Portal tokens require
  an RFC 8693 exchange for a Hermes Cloud agent (or a clear error choosing a Gateway region), and
  missing ticket support produces a clear capability error. Tests cover mock discovery/exchange,
  validation, redaction and cross-origin refusal.
- Protocol helpers `archived_session_list_path`, `restore_session_snapshot_path`,
  `restore_session_patch_path`, `parse_restore_snapshot` and `restore_session_patch_body` centralize
  the profile-scoped REST archive/restore contract (shared by state), with unit and mock-HTTP tests
  covering auth headers, revision/generation fences, 409 failures and token redaction.
- Pinned session ordering: the session menu exposes **Move pin up** / **Move pin down** for
  pinned chats, persisting the per-profile pin order with edge/stale-id safety and headless UI
  coverage.
- Structured server-request cards: `theme.pick` accent/layout choices and `setup_beat`
  `card.options` render selectable buttons in the generic card and answer with the exact
  `ThemePickResult` / `SetupBeatResult` shapes; legacy `clarify` server requests open the existing
  clarify question card and reply with `ClarifyResult`. Protocol, state and headless UI tests cover
  option selection and clarify mapping.
- Message-level **Branch from here** action on durable user/assistant bubbles: sends the
  canonical `session.mutate` branch payload with `through_message_id`, requires inline
  confirmation while a turn is running or the composer has unsaved text, inserts/selects the
  returned branch session and keeps the original intact on cancel or gateway refusal; protocol,
  state and headless UI tests cover the flow.
- Sidebar archive manager: **Archived** toggles a separate archived-session view (active search
  hidden, empty/loading/error states, refresh and load-more pagination through the profile's
  gateway REST listing). **Restore** opens inline confirmation, then uses the fenced REST mutation
  snapshot/PATCH flow to unarchive; failures keep the archived row and display a readable alert.
  Demo fixtures support archive/restore round-trips, with state and headless UI tests.
- Sidebar session pinning: the session `···` menu offers **Pin**/**Unpin**, pinned chats
  appear in a **PINNED** section above recents with a **Pinned** badge, and the ordered per-profile
  pin list persists in safe local preferences (ids only). Stale/removed ids are ignored and
  archive/delete clear the pin; unit, state and headless UI tests cover ordering, persistence,
  profile isolation and cleanup.
- Local attachment policy (`AttachmentPolicy`) for size limits, extension allowlists and
  profile-scoped ACL checks across path/bytes/paste/drop inputs, media-source validation before
  fetch/decode and preview cleanup when removing attachments.
- Connection registry supervision per key: full lifecycle status
  (`Connecting`/`Ready`/`Closed`/`Error`) with safe `last_error` diagnostics, automatic reconnect
  with capped exponential backoff and jitter from the stored route (preserving profile and
  installing a new unique `instance` so stale notices stay on the old instance), independent of
  other entries, plus profile-preserving manual `reconnect` and clean shutdown of supervisors and
  forwarders on remove/clear.
- Settings → Connection saved connection manager: add/edit/delete local or remote connections
  (label, URL, token/login/OAuth mode, in-memory headers, optional default profile), switch the
  active connection, and import Hermes Desktop `gateway-connections.json` entries with clear
  warnings for unsupported kinds, encrypted `safeStorage` credentials or invalid URLs. Secrets
  stay in memory and never enter preferences, backups, UI text or preferences JSON.
- Chat panel width setting in Settings → Appearance: **Standard** (880 pt), **Wide** (1200 pt)
  and **Full** (available width beside sidebars) applied to transcript, search bar, composer and
  Mermaid diagram sizing, persisted as a safe preference with headless width tests.
- Extended Settings sections for notification sound, compact keybindings, interface language,
  encrypted backup preference, plugins and usage/billing alerts, stored as non-secret
  preferences with headless UI coverage.
- Configurable global shortcuts editor (`new_chat`, `transcript_search`, `zoom_in`,
  `zoom_out`, `zoom_reset`, `reconnect`): chord validation, cross-platform modifier conflict
  normalization, live KeyEvent capture into the draft, reset one/all, preference overrides,
  event matching and alert/status ARIA roles for validation feedback.
- Encrypted backup export/import and passphrase rotation in Settings → Language & backup:
  AES-256-GCM with PBKDF2-HMAC-SHA256 over only the non-secret preferences document; rotation
  re-encrypts with a fresh salt/nonce and writes atomically, passphrase fields are cleared after
  use and never persisted; tests cover roundtrip, wrong passphrase, tampering, rewrap and
  redaction.
- Billing & usage and System settings pages backed by guarded operational modules
  (`usage.*`/`billing.*`/`subscription.*`, `runtime.*`/`logs.*`/`starmap.*`) with redacted
  structured values (counter fields like `total_tokens` preserved), loading/error/empty ARIA
  states, demo fixtures and tests against two mock gateways.
- Markdown transcript support for GFM task-list checkboxes, indented nested lists, footnote
  definition blocks, literal-safe HTML text and native Mermaid diagrams via `rune-mermaid`
  (17 diagram types; real arrows/routing, node shapes, `-- text -->`/`-->|text|` edge labels,
  `<br/>` breaks, `&` chains, nested subgraphs, light/dark theming and streaming with fallback to
  source code for unsupported/invalid diagrams). Tall/wide diagrams scale down to fit the
  transcript panel width (`min_scale(0.0)`, dynamic max width) instead of clipping at the card
  edges. Clicking a diagram opens a full-window viewer like images; right-clicking offers a
  context menu with **Show diagram in sidebar** (closable right-sidebar diagram tab, rendered at
  the sidebar width) and **Open diagram**, with Escape/Close and focus restoration. Added explicit deny-all HTML tag/attribute
  policy with XSS/link sanitization tests.
- Connection registry entries now store credential-free profile metadata (REST origin, local
  HTTP access and an in-memory remote-session reference redacted in `Debug`) and route session
  lists, search, export, profile REST and media reads by profile key without mixing responses or
  using the active `State.endpoint` for inactive profiles; State no longer duplicates
  `api_origin`/`local_http` fields. Tests cover two independent REST mocks and secret redaction.
- Operations view in Settings with tabs for cron, usage/billing, logs, capabilities, messaging,
  webhooks, inbox and starmap; namespace-guarded RPC routing through the existing authenticated
  transport, loading/empty/error states, redacted credential-like fields, headless UI tests and
  protocol unit tests.
- Device-code sign-in card for Hermes Portal/cloud gateways with user code, verification link,
  polling/cancel, in-memory session installation and Gateway / Nous Portal endpoint selection
  persisted as a safe non-secret region preference.
- Hermes Portal/cloud OAuth device-flow protocol helpers: request a device code with connection
  headers, expose the user code/verification URL, poll with RFC 8628 `authorization_pending` /
  `slow_down` backoff, map terminal errors clearly, and build in-memory OAuth sessions without
  persisting or logging secrets.
- Multiple server→client requests now queue per session behind the open card and advance in
  order after answer/skip; duplicate request ids replace existing entries. Reconnect snapshots
  reconcile `open_requests` without duplicates or cross-session prompts, and a failed send keeps
  the card with its exact (secure-masked) draft so retry sends the same answer, clearing the
  draft only after success.
- Generic server→client request cards beyond approvals: secret, sudo, vault, setup, plugin,
  connection and theme requests open a card with details and a value field, answer over the
  originating socket with method-specific result shapes, and safely refuse unknown methods with
  `-32601`.
- Browser OAuth sign-in for header-protected gateways: a connection-header preflight resolves
  external identity-provider redirects from the authorize endpoint without leaking headers
  cross-origin, and gateway-hosted authorize pages surface a clear browser limitation message
  with Hermes Desktop, password and static-token fallbacks.
- Per-profile in-memory UI workspaces now snapshot/swap the full session state (sessions and
  selection, runtime/generation, transcript, draft, models, approvals, clarify, prompt queue,
  server-request cards, session search/rename/insights/rollback panels, errors and notes) across
  profile switches. State consumes the shared `ConnectionRegistry::route_notices()` stream,
  routing tagged notices by `(key, instance)` to the active UI or a saved background workspace
  and dropping stale-instance notices.
- Independent per-profile gateway connections with a shared connection registry: keyed RPC and
  server-request routing, profile-aware routed notices, and rekeying the active connection on
  profile switch without redialling while other profile connections remain live.

## [0.2.0-beta.1] - 2026-12-25

### Added

- Collapsible, resizable right-hand sidebar with tabs: defaults to an agent summary card (avatar,
  name, readiness status and the agent's description) and opens image tabs from a chat image's
  context menu; image tabs close back to the agent tab and scale to fill the sidebar's full width
  while preserving aspect ratio. The right sidebar can stretch as far as the window allows while
  the main chat column keeps at least 400 pt, and it shrinks automatically when space is needed.
  The left navigation sidebar is now collapsible as well.
- Separate `beta` release channel (`HERMES_RUNE_CHANNEL=beta`) with its own signed manifest and
  prerelease builds, independent from `stable` updates.

## [0.1.1] - 2026-12-23

### Added

- Full support for markers authored by the original Hermes Desktop client across history,
  Markdown and media:
  - reference chips (`@file:`, `@folder:`, `@url:`, `@image:`, `@tool:`, `@line:`, `@terminal:`,
    `@session:`), canonical directives (`:type[value]{name=…}`), `/skill` chips and `blob:` images
  - history cleanup for attached context, context warnings, Discord triggering notes, hidden/system
    rows, background-process heartbeats, `display_metadata.model_only`, embedded `data:image/` and
    JSON `image_url` envelopes, and `image_generate` echo deduplication
  - all gateway `display_kind` rows (`model_switch`, `auto_continue`, `personality_switch`,
    `async_delegation_complete`, `failed_turn`, `content_refused`, `plugin_card`,
    `skill_invocation`) and metadata (error surfaces, retry action, reactions, interrupted replies)
  - system rows (`slash:`, `steer:`, `review:`, usage gauges), agent-to-agent notices
  - Markdown reasoning-block stripping, citations and Gemini grounding markers, local images and
    file links, math (`$…$`, `$$…$$`, `\(...\)`, `\[...\]`), previews, plugin directives and
    `#session/` / `#media:` links
  - full `MEDIA:` / `@file:` extension support with inline local audio and video playback
- In-app Changelog and release notes, with notes embedded from this file and fetched for available
  updates; the update banner links directly to the new version's changes.
- Automated release notes extraction from `CHANGELOG.md` during publishing.

### Changed

- Prompts submitted from other clients now appear in the active transcript.
- Image attachments (pasted, dropped and restored from history) render previews in user bubbles.

### Fixed

- Fixed a UI freeze caused by an unmatched backtick in streamed Markdown text (for example while
  switching sessions during an active response).

## [0.1.0] - 2026-12-22

### Added

- Native Linux desktop client for Hermes Agent, connecting to local or remote gateways without
  installing or replacing the gateway runtime.
- Session sidebar with search, rename, branch, compact, archive, delete and slash commands.
- Streaming Markdown replies, collapsible reasoning, grouped tool calls and approval cards.
- Model picker, reasoning effort, Fast mode and per-session policy controls.
- File, drag-and-drop and clipboard image attachments.
- Multiple profiles and agents with avatars, `SOUL.md`, model pinning and configuration pages.
- Inline images and file downloads from agent replies.
- Light/Dark/System appearance, system tray, resizable sidebar and UI zoom.
- Linux user installer, signed Ed25519 update manifests, background updates and restart prompt.

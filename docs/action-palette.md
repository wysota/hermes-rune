# Action palette parity audit

This document records the parity review of Hermes Rune's `Ctrl/Cmd+P` command palette against
the action palettes in OpenCode and upstream Hermes Desktop/Webapp. The register is intentionally
limited to commands that call existing `State` handlers or documented protocol working-tree
operations; unimplemented features are listed as explicit gaps instead of being faked.

## Implemented commands

| Area | Hermes Rune palette command | OpenCode / Hermes counterpart | Handler / notes |
| --- | --- | --- | --- |
| Chat | New chat | New session | `State::new_chat`; disabled with reason while a turn is busy |
| Chat | Change model… | Model picker / switch model | `State::open_model_picker`; focused `model-search` |
| Navigation | Toggle left sidebar | Toggle sidebar | `State::toggle_left_sidebar` |
| Navigation | Toggle right sidebar | Toggle sidebar / plugins panel | `State::toggle_right_sidebar` |
| Navigation | Search transcript | Find in conversation | `State::open_transcript_search`; focused `transcript-search-input` |
| Navigation | Settings: Preferences, Connection, Models, Updates, Privacy & data, Keybindings & notifications, Language & backup, Plugins & billing, Operations, Billing & usage, System | Settings pages | `State::set_settings_section`; every section has English/Polish keywords |
| View | Zoom in / Zoom out / Reset zoom | Zoom controls | Existing `State::zoom_*` handlers and keybinding hints |
| View | Toggle light/dark theme | Theme toggle | `State::set_appearance` persisted as appearance preference |
| Connection | Reconnect gateway | Reconnect | Only enabled while disconnected in live mode; uses the keybinding hint |
| Sessions | Open session (title, id, preview) | Session switcher | Active-profile sessions only; `State::select_session` |
| Sessions | Rename / Branch / Archive / Export / Copy ID / Delete current session | Session actions | Existing `State` handlers; delete is marked destructive and routes through the existing confirmation; export opens the save dialog, copy ID copies through `Tx` |
| Projects | Project: `<folder>` | Project switcher | Derived from active-profile session `cwd`; opens the most recent session in that project |
| Profiles | Switch profile: `<label>` | Bot/profile switcher | `State::select_profile` preserves per-profile workspaces |
| Connections | Switch connection: `<label>` | Saved connection switcher | `State::switch_saved_connection`; token connections with no in-memory token open the editor in Settings → Connection with a clear message, never showing secrets |

## Ranking, recents and safety

- Fuzzy scoring is deterministic: normalized lowercase text with Polish diacritics folded
  (`ą→a`, `ć→c`, `ę→e`, `ł→l`, `ń→n`, `ó→o`, `ś→s`, `ź/ż→z`), all query tokens must match
  title/description/keywords, exact/prefix/substring scores beat keyword/description/subsequence
  matches, and ties break by enabled state, category order, normalized title and id.
- Recent commands are stored per profile in `preferences.json` as up to eight **static** command
  ids only (`cmd.*`, `settings.*`). Session/profile/connection ids and all secrets are rejected
  before persistence; recents render as a separate `Recent` section only for an empty query.
- Palette items never contain URLs, tokens, headers, cookies or passwords. Connection entries show
  metadata (label/kind/auth mode/default profile) only. Dynamic results are scoped to the active
  profile and never mix workspace session lists.
- Selection is deterministic across frames; the overlay restores focus to the composer or Settings
  search, traps focus through the modal, blocks opening behind approval/clarify/decision dialogs
  and ignores a second activation after it closes.

## Explicit parity gaps / deferred work

| Gap | Reason / disposition |
| --- | --- |
| Inline model switching, reasoning effort/fast toggles from the palette | Model picker opens the existing handler; direct per-model options and reasoning actions remain in the model pill/options UI to avoid duplicating guarded model-op flows |
| Project filtering view / opening arbitrary project folders | No project workspace browser exists yet (tracked by the right-sidebar file browser tasks); the palette opens a loaded session in the project |
| Agents management commands, MCP/plugin/theme-authoring commands | Existing panels have multi-step async flows; only Settings navigation is included until dedicated handlers are promoted |
| Operations module write actions (cron/webhooks/inbox) | Already live in Settings → Operations with confirmations; not duplicated as palette commands |
| Connection add/edit/delete/import | Kept in Settings → Connection; switching is in the palette and missing secrets lead to the editor |
| Plugin-contributed palette commands | Requires the plugin RPC/capability registry work (see backlog plugin task) |
| Terminal/editor/preview actions from OpenCode | Out of scope for the Rune desktop spike; no corresponding handlers exist |
| Live gateway session search inside the palette | The palette ranks loaded active-profile sessions; gateway search remains in the sidebar search field |

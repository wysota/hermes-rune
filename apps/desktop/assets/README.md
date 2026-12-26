# Desktop assets

- `icons/source/hermes-rune-logo.jpg` — original 2000×2000 detailed Hermes Rune logo artwork.
- `icons/source/hermes-rune-simplified.jpg` — original 2000×2000 flat small-size Hermes Rune mark.
- `icons/linux/{16,22,24,32,48,64,128,256,512}.png`, `icons/logo-64.png`,
  `icons/tray-22.png` and `icons/tray-44.png` — runtime/package icons generated from the two
  source JPEGs with `python3 scripts/gen-icons.py` (requires Pillow).
- `agent-avatars.pack` — the 256 cyanotype agent artwork cells (16×16, 96×96 px WebP each,
  length-prefixed) converted from Hermes Desktop's
  `apps/desktop/src/assets/agent-avatars-sheet.avif` in the Hermes Agent source tree. Used by
  `src/agent_avatar.rs` to render bot/agent artwork orbs with the original color masks.

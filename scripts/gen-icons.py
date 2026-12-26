#!/usr/bin/env python3
"""Generate the Hermes Rune PNG icons from the committed source artwork.

The source images live under `apps/desktop/assets/icons/source/`:
- `hermes-rune-logo.jpg` — the detailed 2000x2000 logo used for large icons and the window icon.
- `hermes-rune-simplified.jpg` — the flat 2000x2000 small-size mark used for the sidebar logo,
  tray icon and 16–32 px hicolor entries.

Requires Pillow (`pip install pillow`).
"""

from pathlib import Path
import sys

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "apps/desktop/assets/icons"
DEFAULT_SOURCE = DEFAULT_OUT / "source"

HICOLOR = {
    16: "simplified",
    22: "simplified",
    24: "simplified",
    32: "simplified",
    48: "logo",
    64: "logo",
    128: "logo",
    256: "logo",
    512: "logo",
}


def resize(source: Path, size: int) -> Image.Image:
    with Image.open(source) as image:
        rgb = image.convert("RGB").resize((size, size), Image.Resampling.LANCZOS)
        return rgb.convert("RGBA")


def main() -> int:
    out = Path(sys.argv[1] if len(sys.argv) > 1 else DEFAULT_OUT)
    source = DEFAULT_SOURCE
    logo = source / "hermes-rune-logo.jpg"
    simplified = source / "hermes-rune-simplified.jpg"
    for path in (logo, simplified):
        if not path.is_file():
            print(f"gen-icons: missing source image: {path}", file=sys.stderr)
            return 1

    linux = out / "linux"
    linux.mkdir(parents=True, exist_ok=True)
    for size, kind in HICOLOR.items():
        resize(logo if kind == "logo" else simplified, size).save(
            linux / f"{size}.png", format="PNG", optimize=True
        )

    resize(simplified, 64).save(out / "logo-64.png", format="PNG", optimize=True)
    resize(simplified, 22).save(out / "tray-22.png", format="PNG", optimize=True)
    resize(simplified, 44).save(out / "tray-44.png", format="PNG", optimize=True)
    print(f"wrote {len(HICOLOR) + 3} icons to {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

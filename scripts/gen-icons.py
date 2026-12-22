#!/usr/bin/env python3
"""Generate the Hermes Rune hicolor PNG icon set (amber badge with dark H)."""

import math
import struct
import sys
import zlib
from pathlib import Path

SIZES = (16, 22, 24, 32, 48, 64, 128, 256, 512)
AMBER = (0xFF, 0xBF, 0x00)
INK = (0x1B, 0x15, 0x00)
SAMPLES = 4


def inside_badge(x: float, y: float) -> bool:
    dx = x - 0.5
    dy = y - 0.5
    return dx * dx + dy * dy <= 0.47 * 0.47


def inside_h(x: float, y: float) -> bool:
    left = 0.30 <= x <= 0.39 and 0.24 <= y <= 0.76
    right = 0.61 <= x <= 0.70 and 0.24 <= y <= 0.76
    crossbar = 0.36 <= x <= 0.64 and 0.455 <= y <= 0.545
    return left or right or crossbar


def render(size: int) -> bytes:
    raw = bytearray()
    dim = float(size)
    samples = SAMPLES * SAMPLES
    for y in range(size):
        raw.append(0)  # PNG filter: None
        for x in range(size):
            rgb = [0.0, 0.0, 0.0]
            covered = 0
            for sy in range(SAMPLES):
                for sx in range(SAMPLES):
                    fx = (x + (sx + 0.5) / SAMPLES) / dim
                    fy = (y + (sy + 0.5) / SAMPLES) / dim
                    if not inside_badge(fx, fy):
                        continue
                    color = INK if inside_h(fx, fy) else AMBER
                    for index in range(3):
                        rgb[index] += color[index]
                    covered += 1
            if covered == 0:
                raw.extend((0, 0, 0, 0))
                continue
            raw.extend(
                (
                    round(rgb[0] / covered),
                    round(rgb[1] / covered),
                    round(rgb[2] / covered),
                    round(covered / samples * 255),
                )
            )
    return bytes(raw)


def chunk(tag: bytes, payload: bytes) -> bytes:
    return (
        struct.pack(">I", len(payload))
        + tag
        + payload
        + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF)
    )


def write_png(path: Path, size: int, pixels: bytes) -> None:
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    data = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(pixels, 9))
        + chunk(b"IEND", b"")
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def main() -> int:
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "apps/desktop/assets/icons/linux")
    for size in SIZES:
        write_png(out / f"{size}.png", size, render(size))
    write_png(out / "512.png", 512, render(512))
    print(f"wrote {len(SIZES)} icons to {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

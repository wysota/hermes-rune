#!/usr/bin/env bash
# Install Hermes Rune from the latest GitHub release into the user prefix
# (~/.local/lib/hermes-rune, symlink in ~/.local/bin, desktop entry + icons).
# Environment overrides:
#   HERMES_RUNE_REPO          GitHub owner/repo (default: wysota/hermes-rune)
#   HERMES_RUNE_MANIFEST_URL  full manifest URL (overrides HERMES_RUNE_REPO and channel URL)
#   HERMES_RUNE_CHANNEL       release channel: stable (default) or beta
set -euo pipefail

repo="${HERMES_RUNE_REPO:-wysota/hermes-rune}"
channel="${HERMES_RUNE_CHANNEL:-stable}"
if [[ -n "${HERMES_RUNE_MANIFEST_URL:-}" ]]; then
  manifest_url="$HERMES_RUNE_MANIFEST_URL"
elif [[ "$channel" == "beta" ]]; then
  manifest_url="https://github.com/$repo/releases/download/beta/latest.json"
elif [[ "$channel" == "stable" ]]; then
  manifest_url="https://github.com/$repo/releases/latest/download/latest.json"
else
  echo "install-linux: unsupported channel '$channel' (expected stable or beta)" >&2
  exit 1
fi

case "$(uname -m)" in
  x86_64 | amd64) target_key="linux-x64-zst" ;;
  aarch64 | arm64) target_key="linux-arm64-zst" ;;
  *) echo "install-linux: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

for cmd in curl python3 openssl sha256sum tar zstd; do
  command -v "$cmd" >/dev/null 2>&1 || {
    echo "install-linux: missing required command: $cmd" >&2
    exit 1
  }
done

work=$(mktemp -d "${TMPDIR:-/tmp}/hermes-rune-install.XXXXXX")
trap 'rm -rf "$work"' EXIT

echo "Downloading release manifest from $manifest_url"
curl -fsSL --retry 3 -o "$work/latest.json" "$manifest_url"

# Parse the target and verify the Ed25519 signature over the canonical rune-update tuple.
python3 - "$work/latest.json" "$channel" "$target_key" "$work" <<'PY'
import base64
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

manifest_path, channel, target_key, work = sys.argv[1:5]
manifest = json.loads(Path(manifest_path).read_text(encoding="utf-8"))
if manifest.get("schema") != 1:
    raise SystemExit("install-linux: unsupported manifest schema")
if manifest.get("app") != "hermes-rune" or manifest.get("artifact") != "desktop":
    raise SystemExit("install-linux: manifest is not for Hermes Rune")
if manifest.get("channel") != channel:
    raise SystemExit(f"install-linux: manifest channel {manifest.get('channel')!r} != {channel!r}")
release = manifest["release"]
version = release["version"]
target = release["targets"].get(target_key)
if not target:
    raise SystemExit(f"install-linux: manifest has no target {target_key}")

PUBLIC_KEY_DER = base64.b64decode("MCowBQYDK2VwAyEAy0XeFotC0MGJ5DA29B9x0rcfrlBCj/aVkWnpXS4Tshc=")
msg = b"".join(
    field.encode() + b"\x00"
    for field in [
        "rune-update-v1",
        "target",
        manifest["app"],
        manifest["artifact"],
        manifest["channel"],
        str(manifest["sequence"]),
        version,
        target_key,
        str(target["size"]),
        "sha256:" + target["sha256"].lower(),
    ]
)
work_path = Path(work)
(work_path / "pub.der").write_bytes(PUBLIC_KEY_DER)
(work_path / "msg.bin").write_bytes(msg)
(work_path / "sig.bin").write_bytes(base64.b64decode(target["signature"]))
subprocess.run(
    [
        "openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER",
        "-inkey", str(work_path / "pub.der"), "-rawin",
        "-in", str(work_path / "msg.bin"), "-sigfile", str(work_path / "sig.bin"),
    ],
    check=True,
    stdout=subprocess.DEVNULL,
)
(work_path / "target.env").write_text(
    f"version={version}\nurl={target['url']}\nsha256={target['sha256'].lower()}\nsize={target['size']}\n",
    encoding="utf-8",
)
print(f"Verified manifest signature for Hermes Rune {version} ({target_key})")
PY

# shellcheck disable=SC1091
source "$work/target.env"
expected_size="$size"
archive="$work/hermes-rune.tar.zst"
echo "Downloading Hermes Rune $version"
curl -fsSL --retry 3 -o "$archive" "$url"
actual=$(sha256sum "$archive" | awk '{print $1}')
[[ "$actual" == "$sha256" ]] || {
  echo "install-linux: sha256 mismatch (expected $sha256, got $actual)" >&2
  exit 1
}
actual_size=$(stat -c%s "$archive")
[[ "$actual_size" == "$expected_size" ]] || {
  echo "install-linux: size mismatch (expected $expected_size, got $actual_size)" >&2
  exit 1
}
mkdir -p "$work/unpacked"
if ! tar --zstd -xf "$archive" -C "$work/unpacked" 2>/dev/null; then
  zstd -dc "$archive" | tar -xf - -C "$work/unpacked"
fi
"$work/unpacked/bin/hermes-rune" --install-linux
if [[ ":$PATH:" != *":$HOME/.local/bin:"* ]]; then
  echo "Note: add $HOME/.local/bin to PATH to run 'hermes-rune' from a terminal."
fi
echo "Hermes Rune $version installed. Open it from your application menu or run 'hermes-rune'."

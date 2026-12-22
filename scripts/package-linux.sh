#!/usr/bin/env bash
# Package a release build as the self-updating Linux user-install payload:
#   hermes-rune-linux-<arch>.tar.zst
# Layout matches rune-update's unpacked Linux format: bin/hermes-rune + share/...
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${1:-$ROOT/target/release/hermes-rune}"
OUT="${2:-$ROOT/dist}"
ICONS="${HERMES_RUNE_ICONS:-$ROOT/apps/desktop/assets/icons/linux}"

test -x "$BIN" || {
  echo "package-linux: no executable at $BIN (build with: cargo build --release -p hermes-rune)" >&2
  exit 1
}
mkdir -p "$OUT"

banner=$("$BIN" --version | head -n1 | tr -d '\r')
if [[ ! "$banner" =~ ^hermes-rune\ ([^[:space:]]+)\ \(([^\)]+)\)$ ]]; then
  echo "package-linux: unexpected --version banner: $banner" >&2
  exit 1
fi
version="${BASH_REMATCH[1]}"
channel="${BASH_REMATCH[2]}"
if [[ -n "${HERMES_RUNE_VERSION:-}" && "$HERMES_RUNE_VERSION" != "$version" ]]; then
  echo "package-linux: binary version $version does not match HERMES_RUNE_VERSION=${HERMES_RUNE_VERSION}" >&2
  exit 1
fi
if [[ -n "${HERMES_RUNE_CHANNEL:-}" && "$HERMES_RUNE_CHANNEL" != "$channel" ]]; then
  echo "package-linux: binary channel $channel does not match HERMES_RUNE_CHANNEL=${HERMES_RUNE_CHANNEL}" >&2
  exit 1
fi

machine=$(uname -m)
case "$machine" in
  x86_64) arch=x64 ;;
  aarch64 | arm64) arch=arm64 ;;
  *) echo "package-linux: unsupported machine $machine" >&2; exit 1 ;;
esac

work=$(mktemp -d "${TMPDIR:-/tmp}/hermes-rune-package.XXXXXX")
trap 'rm -rf "$work"' EXIT
stage="$work/root"
desktop="$stage/share/applications/hermes-rune.desktop"
doc="$stage/share/doc/hermes-rune"

install -Dm755 "$BIN" "$stage/bin/hermes-rune"
if [[ "${HERMES_RUNE_KEEP_SYMBOLS:-0}" != "1" ]] && command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$stage/bin/hermes-rune" 2>/dev/null || true
  [[ "$("$stage/bin/hermes-rune" --version | head -n1)" == "$banner" ]] || {
    echo "package-linux: stripped binary failed --version verification" >&2
    exit 1
  }
fi

for size in 16 22 24 32 48 64 128 256 512; do
  install -Dm644 "$ICONS/${size}.png" "$stage/share/icons/hicolor/${size}x${size}/apps/hermes-rune.png"
done

mkdir -p "$stage/share/applications" "$doc"
cat > "$desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Hermes Rune
Comment=Native desktop client for Hermes Agent
Exec=hermes-rune %U
Icon=hermes-rune
StartupWMClass=hermes-rune
Categories=Development;Network;Chat;
Terminal=false
MimeType=x-scheme-handler/hermes-rune;
EOF
chmod 0644 "$desktop"
install -Dm644 "$ROOT/LICENSE" "$doc/LICENSE"

artifact="hermes-rune-linux-${arch}.tar.zst"
tmp_archive="$work/$artifact"
tar --sort=name --format=ustar --owner=0 --group=0 --numeric-owner --mtime='@0' \
  -C "$stage" -cf - bin share | zstd -19 -q --no-progress -f -o "$tmp_archive"
mv "$tmp_archive" "$OUT/$artifact"
(cd "$OUT" && sha256sum "$artifact" > "$artifact.sha256")
printf '%s\n' "$version" > "$OUT/version.txt"
printf '%s\n' "$channel" > "$OUT/channel.txt"
printf '%s\n' "$arch" > "$OUT/arch.txt"
echo "package-linux: wrote $OUT/$artifact (hermes-rune $version ($channel), linux-$arch)"

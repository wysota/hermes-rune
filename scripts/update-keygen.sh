#!/usr/bin/env bash
# Generate the Hermes Rune Ed25519 update signing key.
# Usage: scripts/update-keygen.sh <private-key-pem-path>
# Prints the raw 32-byte public key as lowercase hex for updater.rs.
set -euo pipefail

out="${1:?usage: update-keygen.sh <private-key-pem-path>}"
if [[ -e "$out" ]]; then
  echo "update-keygen: refusing to overwrite $out" >&2
  exit 1
fi
mkdir -p "$(dirname "$out")"
chmod 700 "$(dirname "$out")" 2>/dev/null || true
umask 077
openssl genpkey -algorithm ED25519 -out "$out"
chmod 600 "$out"
pub_hex=$(openssl pkey -in "$out" -pubout -outform DER | tail -c 32 | od -An -tx1 -v | tr -d ' \n')
echo "private_key: $out"
echo "public_key_hex: $pub_hex"
echo "github_secret_base64:"
base64 -w0 < "$out"; echo

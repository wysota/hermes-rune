#!/usr/bin/env python3
"""Build and Ed25519-sign a rune-update `schema: 1` latest.json manifest.

The signing tuple matches `rune_update::trust::target_signing_message`:
NUL-delimited domain/kind/app/artifact/channel/sequence/version/target_key/size/digest.
Uses the system `openssl` CLI for Ed25519 (raw sign/verify).
"""

import argparse
import base64
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def default_sequence(version: str) -> int:
    core = version.split("-", 1)[0].split("+", 1)[0]
    parts = core.split(".")
    while len(parts) < 3:
        parts.append("0")
    try:
        major, minor, patch = (int(p) for p in parts[:3])
    except ValueError as exc:
        raise SystemExit(f"make-manifest: cannot derive sequence from version {version!r}: {exc}")
    if min(major, minor, patch) < 0 or minor > 999 or patch > 999:
        raise SystemExit(
            "make-manifest: pass --sequence explicitly for versions with minor/patch > 999"
        )
    seq = major * 1_000_000 + minor * 1_000 + patch
    if seq == 0:
        seq = 1
    return seq


def canonical_message(
    app: str,
    artifact: str,
    channel: str,
    sequence: int,
    version: str,
    target_key: str,
    size: int,
    sha256_hex: str,
) -> bytes:
    fields = [
        "rune-update-v1",
        "target",
        app,
        artifact,
        channel,
        str(sequence),
        version,
        target_key,
        str(size),
        f"sha256:{sha256_hex}",
    ]
    for field in fields:
        if any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in field):
            raise SystemExit(f"make-manifest: control character in signing field {field!r}")
    return b"".join(field.encode("utf-8") + b"\x00" for field in fields)


def resolve_key(key_file: str | None, key_env: str | None) -> tuple[tempfile.TemporaryDirectory | None, Path]:
    if bool(key_file) == bool(key_env):
        raise SystemExit("make-manifest: specify exactly one of --key-file or --key-env")
    if key_file:
        path = Path(key_file)
        if not path.is_file():
            raise SystemExit(f"make-manifest: signing key not found: {path}")
        return None, path
    raw = os.environ.get(key_env, "")
    if not raw.strip():
        raise SystemExit(f"make-manifest: environment variable {key_env} is empty")
    tmp = tempfile.TemporaryDirectory(prefix="hermes-rune-sign-")
    path = Path(tmp.name) / "key.pem"
    try:
        data = base64.b64decode("".join(raw.split()), validate=True)
    except Exception as exc:
        raise SystemExit(f"make-manifest: {key_env} is not valid base64: {exc}")
    path.write_bytes(data)
    os.chmod(path, 0o600)
    return tmp, path


def sign_message(key: Path, message: bytes) -> str:
    with tempfile.TemporaryDirectory(prefix="hermes-rune-msg-") as tmp:
        msg_path = Path(tmp) / "message.bin"
        sig_path = Path(tmp) / "signature.bin"
        pub_path = Path(tmp) / "public.pem"
        msg_path.write_bytes(message)
        subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-inkey", str(key), "-rawin", "-in", str(msg_path), "-out", str(sig_path)],
            check=True,
        )
        subprocess.run(
            ["openssl", "pkey", "-in", str(key), "-pubout", "-out", str(pub_path)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        subprocess.run(
            ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", str(pub_path), "-rawin", "-in", str(msg_path), "-sigfile", str(sig_path)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        return base64.b64encode(sig_path.read_bytes()).decode("ascii")


def parse_targets(specs: list[str]) -> list[tuple[str, Path, str]]:
    targets = []
    for spec in specs:
        if "=" not in spec:
            raise SystemExit(f"make-manifest: --target must be KEY=FILE[@URL], got {spec!r}")
        key, rest = spec.split("=", 1)
        if "@" in rest:
            file_part, url = rest.rsplit("@", 1)
        else:
            file_part, url = rest, ""
        path = Path(file_part)
        if not path.is_file():
            raise SystemExit(f"make-manifest: target file not found: {path}")
        if not url:
            raise SystemExit(f"make-manifest: target {key} needs a download URL after '@'")
        targets.append((key, path, url))
    return targets


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--app", default="hermes-rune")
    parser.add_argument("--artifact", default="desktop")
    parser.add_argument("--channel", default="stable")
    parser.add_argument("--version", required=True)
    parser.add_argument("--sequence", type=int)
    parser.add_argument("--rollout", type=int, default=100)
    parser.add_argument("--required", action="store_true")
    parser.add_argument("--notes", default="")
    parser.add_argument("--notes-file")
    parser.add_argument("--target", action="append", default=[], required=True)
    parser.add_argument("--key-file")
    parser.add_argument("--key-env")
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    if not 0 <= args.rollout <= 100:
        raise SystemExit("make-manifest: --rollout must be 0..100")
    sequence = args.sequence if args.sequence is not None else default_sequence(args.version)
    if sequence <= 0:
        raise SystemExit("make-manifest: --sequence must be positive")

    notes = args.notes
    if args.notes_file:
        notes = Path(args.notes_file).read_text(encoding="utf-8")

    tmp_key, key_path = resolve_key(args.key_file, args.key_env)
    try:
        targets_doc = {}
        for key, path, url in parse_targets(args.target):
            data = path.read_bytes()
            if not data:
                raise SystemExit(f"make-manifest: empty target artifact {path}")
            digest = hashlib.sha256(data).hexdigest()
            message = canonical_message(
                args.app,
                args.artifact,
                args.channel,
                sequence,
                args.version,
                key,
                len(data),
                digest,
            )
            signature = sign_message(key_path, message)
            targets_doc[key] = {
                "url": url,
                "size": len(data),
                "sha256": digest,
                "signature": signature,
            }
    finally:
        if tmp_key is not None:
            tmp_key.cleanup()

    release = {
        "version": args.version,
        "rollout_percent": args.rollout,
    }
    if args.required:
        release["required"] = True
    if notes:
        release["notes"] = notes
    release["targets"] = targets_doc
    manifest = {
        "schema": 1,
        "app": args.app,
        "artifact": args.artifact,
        "channel": args.channel,
        "sequence": sequence,
        "release": release,
    }
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"make-manifest: wrote {out} (version {args.version}, sequence {sequence})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

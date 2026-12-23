#!/usr/bin/env python3
"""Read release notes from CHANGELOG.md for release tooling."""

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CHANGELOG = ROOT / "CHANGELOG.md"
HEADER_RE = re.compile(r"^## \[([^\]]+)\](?: - ([0-9]{4}-[0-9]{2}-[0-9]{2}))?\s*$")


def normalize_version(value: str) -> str:
    version = value.strip()
    if version.startswith(("v", "V")):
        version = version[1:]
    return version


def extract_release(text: str, version: str) -> tuple[str, str] | None:
    wanted = normalize_version(version)
    lines = text.splitlines()
    start = None
    date = ""
    for index, line in enumerate(lines):
        match = HEADER_RE.match(line)
        if not match:
            continue
        if start is not None:
            body = "\n".join(lines[start:index]).strip()
            return body, date
        if normalize_version(match.group(1)) == wanted:
            start = index + 1
            date = match.group(2) or ""
    if start is not None:
        return "\n".join(lines[start:]).strip(), date
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="Release version, with or without leading v")
    parser.add_argument("--changelog", type=Path, default=DEFAULT_CHANGELOG)
    parser.add_argument("--require-date", action="store_true", help="Fail when the section has no YYYY-MM-DD date")
    parser.add_argument("--allow-empty", action="store_true", help="Allow an empty release section")
    args = parser.parse_args()

    try:
        text = args.changelog.read_text(encoding="utf-8")
    except OSError as exc:
        print(f"changelog: cannot read {args.changelog}: {exc}", file=sys.stderr)
        return 1

    found = extract_release(text, args.version)
    if found is None:
        print(
            f"changelog: no '## [{normalize_version(args.version)}] - YYYY-MM-DD' section in {args.changelog}",
            file=sys.stderr,
        )
        return 1
    body, date = found
    if args.require_date and not date:
        print(
            f"changelog: section [{normalize_version(args.version)}] is missing its release date",
            file=sys.stderr,
        )
        return 1
    if not body and not args.allow_empty:
        print(
            f"changelog: section [{normalize_version(args.version)}] is empty",
            file=sys.stderr,
        )
        return 1
    if body:
        print(body)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

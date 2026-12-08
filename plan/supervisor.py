"""Print launch checks and pinned context-scout assignments. Reads host state only."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


PLAN = Path(__file__).resolve().parent
PROJECT = Path(os.environ.get("AIFINA_REPO_DIR", PLAN.parent)).resolve()
PACKAGES = Path(os.environ.get("AIFINA_PACKAGES_DIR", PLAN.parent.parent / "packages")).resolve()
FIRST_WAVE = ("P0.1", "P0.5", "P0.6", "P0.7")


def card_for(task):
    m = re.fullmatch(r"(P\d+\.\d+)([a-c])?", task)
    if not m:
        raise ValueError(f"Unknown task: {task}")
    base_task, slice_id = m.group(1), m.group(2)
    matches = list((PLAN / "phases").glob(f"*/{base_task}-*.md"))
    if len(matches) != 1:
        raise ValueError(f"Expected one card for {base_task}, found {len(matches)}")
    return matches[0], base_task, slice_id


def bases(task, source):
    if task.startswith("P0."):
        field = next((line for line in source.splitlines() if "**Repository / Cell**" in line), "")
        names = re.search(r"`packages/(\{[^}]+\}|[\w-]+)`", field)
        if not names:
            raise ValueError(f"Missing package names for {task}")
        paths = [PACKAGES / name for name in names[1].strip("{}").split(",")]
    else:
        paths = [PROJECT]
    result = {}
    for path in paths:
        path = path.resolve()
        root = subprocess.check_output(["git", "-C", path, "rev-parse", "--show-toplevel"], text=True).strip()
        if path != Path(root).resolve():
            raise ValueError(f"{path} does not have a separate repository")
        result[str(path)] = subprocess.check_output(
            ["git", "-C", path, "rev-parse", "--verify", "HEAD^{commit}"], text=True
        ).strip()
    return result


def preflight():
    required = ("git", "rg", "agy", "codex", "bwrap", "node")
    tools = {name: shutil.which(name) for name in required}
    wave = {}
    for task in FIRST_WAVE:
        try:
            wave[task] = {"bases": bases(task, card_for(task)[0].read_text())}
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            wave[task] = {"error": str(error)}
    print(json.dumps({"tools": tools, "first_wave": wave}, ensure_ascii=False, indent=2))
    return int(any(not found for found in tools.values()) or any("error" in row for row in wave.values()))


def scout_prompt(task):
    card, base_task, slice_id = card_for(task)
    raw = card.read_bytes()
    source = raw.decode("utf-8")
    start = re.search(r"^## 1\.", source, re.MULTILINE)
    end = re.search(r"^## 3\.", source, re.MULTILINE)
    if not start or not end:
        raise ValueError(f"Missing §1–2 in {card.name}")
    manifest_match = re.search(r"^## Slice Manifest\b[\s\S]*?(?=^## |\Z)", source, re.MULTILINE)
    pins = bases(base_task, source)
    rel_path = card.relative_to(PLAN.parent)
    if slice_id:
        print(f"Stage 0 / {base_task}{slice_id} (SLICE {slice_id}) / read-only. Plan card: {rel_path}")
    else:
        print(f"Stage 0 / {base_task} / read-only. Plan card: {rel_path}")
    print("card_sha256", hashlib.sha256(raw).hexdigest())
    print(
        "MANDATORY OVERRIDE: Read plan/00-ARCHITECTURE-OVERRIDE.md and plan/specs/v2/01..08 first. "
        "Apply its stack (Thick Unified Rust Core + Thin Flutter Desktop/Mobile + Thin React 19 Web), "
        "Reuse First, prefixed ULID, Money {minor, currency}, and Universal tax/packs boundaries "
        "when translating any legacy Dart-server/FFI paths in this card."
    )
    print("Inspect these pinned repository snapshots:")
    for path, sha in pins.items():
        print(path, sha)
    if slice_id:
        delta_note = (
            f"Run a delta verification at HEAD listing exact live path:line signatures newly merged by prior slice(s) ({'a' if slice_id == 'b' else 'a/b'}). "
            if slice_id in ("b", "c")
            else ""
        )
        print(
            f"ACTIVE_SLICE: {slice_id}. Inspect ONLY ## Slice Manifest, §1, and §2{slice_id} (plus §6{slice_id} boundary notes). "
            f"{delta_note}"
            "Verify EDIT paths, CREATE parents, symbols, tests, dependency pins, migration or schema versions, and the fixture/runner each check needs. "
            "Mark anything belonging to later slices as DEFERRED_TO_SLICE(<next>) — NEVER report future-slice items as Blockers or Unknowns. "
            "Return a short Markdown brief with path:line evidence, minimal test commands with working directories, and actionable Unknowns. "
            "Stay within 4500 output tokens."
        )
    else:
        print(
            "Use §1 and exact locations in §2. Verify EDIT paths, CREATE parents, symbols, tests, "
            "dependency pins, migration or schema versions, and the fixture/runner each check needs. "
            "Mark future outputs EXPECTED_FROM(task). Return a short Markdown brief with path:line "
            "evidence, minimal test commands with working directories and actionable Unknowns. "
            "Identify blockers separately. Stay within 8000 output tokens."
        )
    if manifest_match and (manifest_match.start() < start.start() or manifest_match.start() >= end.start()):
        print(manifest_match.group(0).strip())
    print(source[start.start():end.start()].strip())
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("preflight", help="inspect launch tools and first-wave repository HEADs")
    commands.add_parser("scout-prompt", help="emit §1–2 and live repository pins").add_argument("task")
    args = parser.parse_args()
    return preflight() if args.command == "preflight" else scout_prompt(args.task)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))

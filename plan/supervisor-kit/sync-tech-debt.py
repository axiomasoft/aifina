#!/usr/bin/env python3
"""AiFina 2.0 PASS-2 TECH_DEBT.md & PASS2-EXECUTION-QUEUE.md synchronization tool.

Usage:
  sync-tech-debt.py --audit
  sync-tech-debt.py --slice W6.6c --sha 4f9a5dec --lines L261,L262 [--status CLOSED|DEV-HARDENED] [--dry-run|--apply]
  sync-tech-debt.py --backfill-from-progress [--dry-run|--apply]

Notes:
  - Line numbers (L<N>) refer to 1-indexed line numbers in TECH_DEBT.md and matching
    `L<N>` tags in plan/PASS2-EXECUTION-QUEUE.md.
  - Default mode is --dry-run (read-only); pass --apply to write files.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from pathlib import Path

DEFAULT_REPO = Path("/home/vostrikov/projects/aifina")
DEFAULT_STATE = Path(
    os.environ.get(
        "AIFINA_SUPERVISOR_STATE_DIR",
        "/home/vostrikov/.local/state/aifina-supervisor",
    )
)

PASS2_TAG_RE = re.compile(r"\[PASS-2(?::[^\]]*)?\]")
CLOSED_TAG_RE = re.compile(r"\[PASS-2:\s*(CLOSED|DEV-HARDENED)\b")
PROGRESS_SLICE_RE = re.compile(
    r"^-\s+\[PASS-2:\s*(HARDENED|DEV-HARDENED)\]\s+(W\d+\.\d+[a-z]?)(?:\s*\(([^)]*)\))?"
)
SHA_RE = re.compile(r"\bsha=([0-9a-f]{7,40})\b")
LINE_TOKEN_RE = re.compile(r"\bL(\d{1,4})(?:-(dev|wasm|static))?\b")


def parse_line_list(raw: str) -> list[int]:
    out: list[int] = []
    for tok in re.split(r"[\s,/]+", raw.strip()):
        if not tok:
            continue
        m = re.fullmatch(r"L?(\d+)", tok, re.IGNORECASE)
        if not m:
            raise ValueError(f"Invalid line token: {tok!r} (expected L<num> or <num>)")
        n = int(m.group(1))
        if n not in out:
            out.append(n)
    return out


def parse_progress(progress_path: Path) -> tuple[list[dict], list[str]]:
    entries: list[dict] = []
    seen_slices: dict[str, list[str]] = {}
    duplicates: list[str] = []

    for lineno, line in enumerate(progress_path.read_text(encoding="utf-8").splitlines(), 1):
        m = PROGRESS_SLICE_RE.match(line.strip())
        if not m:
            continue
        status_raw, slice_id, paren = m.groups()
        sha_m = SHA_RE.search(line)
        sha = sha_m.group(1) if sha_m else None
        paren = paren or ""
        full_lines: list[int] = []
        partial_lines: list[tuple[int, str]] = []
        for lm in LINE_TOKEN_RE.finditer(paren):
            lnum = int(lm.group(1))
            qual = lm.group(2)
            if qual or "dev-hardened" in paren.lower() or status_raw == "DEV-HARDENED":
                partial_lines.append((lnum, qual or "dev-hardened"))
            else:
                full_lines.append(lnum)
        entry = {
            "lineno": lineno,
            "slice": slice_id,
            "status": status_raw,
            "sha": (sha or "HEAD")[:8],
            "full_lines": full_lines,
            "partial_lines": partial_lines,
            "raw": line.strip(),
        }
        entries.append(entry)
        seen_slices.setdefault(slice_id, []).append(f"L{lineno}(sha={entry['sha']})")

    for sl, refs in seen_slices.items():
        if len(refs) > 1:
            duplicates.append(f"{sl}: {', '.join(refs)}")
    return entries, duplicates


def apply_updates(
    td_lines: list[str],
    q_lines: list[str],
    updates: list[tuple[str, str, int, str]],
    force_status: bool = False,
) -> tuple[list[str], list[str], list[str], list[str]]:
    """Apply (slice_id, sha, line_num, status) updates to TECH_DEBT and QUEUE lines."""
    td_out = list(td_lines)
    q_out = list(q_lines)
    changes: list[str] = []
    warnings: list[str] = []

    for slice_id, sha, lnum, status in updates:
        if lnum < 1 or lnum > len(td_out):
            warnings.append(f"L{lnum} ({slice_id}): out of range (TECH_DEBT.md has {len(td_out)} lines)")
            continue
        cur = td_out[lnum - 1]
        if not PASS2_TAG_RE.search(cur):
            warnings.append(f"L{lnum} ({slice_id}): no [PASS-2] marker on line -> {cur[:80]!r}")
            continue

        existing = CLOSED_TAG_RE.search(cur)
        if existing:
            if existing.group(1) == "CLOSED" and status == "DEV-HARDENED" and not force_status:
                continue
            if slice_id in cur and existing.group(1) == status:
                continue

        new_tag = f"[PASS-2: {status} {slice_id} sha={sha[:8]}]"
        updated = PASS2_TAG_RE.sub(new_tag, cur, count=1)
        if updated != cur:
            td_out[lnum - 1] = updated
            changes.append(f"TECH_DEBT.md:L{lnum} -> {new_tag}")

        # Update matching queue checkbox (`- [ ] \`L<num>\``)
        q_pat = re.compile(rf"^(-\s+\[)([ x])(\]\s+`L{lnum}`)(.*)$")
        for qi, qline in enumerate(q_out):
            qm = q_pat.match(qline)
            if not qm:
                continue
            prefix, mark, tag_part, rest = qm.groups()
            if status == "CLOSED":
                annot = f" *(closed {slice_id} sha={sha[:8]})*"
                if mark != "x" or slice_id not in rest:
                    clean_rest = re.sub(r"\s*\*\((?:closed|dev-hardened)[^)]*\)\*\s*$", "", rest)
                    q_out[qi] = f"{prefix}x{tag_part}{clean_rest}{annot}"
                    changes.append(f"PASS2-EXECUTION-QUEUE.md:L{qi+1} (`L{lnum}`) -> [x] {slice_id}")
            else:
                annot = f" *(dev-hardened {slice_id} sha={sha[:8]})*"
                if (mark == " " and slice_id not in rest) or (force_status and mark == "x"):
                    clean_rest = re.sub(r"\s*\*\((?:closed|dev-hardened)[^)]*\)\*\s*$", "", rest)
                    q_out[qi] = f"{prefix} {tag_part}{clean_rest}{annot}"
                    changes.append(f"PASS2-EXECUTION-QUEUE.md:L{qi+1} (`L{lnum}`) -> [ ] dev-hardened {slice_id}")
            break

    return td_out, q_out, changes, warnings


def cmd_audit(repo: Path, state: Path) -> int:
    td_path = repo / "TECH_DEBT.md"
    q_path = repo / "plan" / "PASS2-EXECUTION-QUEUE.md"
    prog_path = state / "PROGRESS.md"

    td_lines = td_path.read_text(encoding="utf-8").splitlines()
    q_lines = q_path.read_text(encoding="utf-8").splitlines()

    td_closed = sum(1 for l in td_lines if "[PASS-2: CLOSED" in l)
    td_dev = sum(1 for l in td_lines if "[PASS-2: DEV-HARDENED" in l)
    td_open = sum(1 for l in td_lines if "[PASS-2]" in l)

    q_done = sum(1 for l in q_lines if re.match(r"^- \[x\] `L\d+`", l))
    q_open = sum(1 for l in q_lines if re.match(r"^- \[ \] `L\d+`", l))

    entries, duplicates = parse_progress(prog_path)

    print("=== PASS-2 TECH_DEBT & QUEUE AUDIT ===")
    print(f"TECH_DEBT.md          : total={td_closed + td_dev + td_open} | CLOSED={td_closed} | DEV-HARDENED={td_dev} | OPEN={td_open}")
    print(f"PASS2-EXECUTION-QUEUE : total={q_done + q_open} | checked[x]={q_done} | open[ ]={q_open}")
    print(f"PROGRESS.md PASS-2    : {len(entries)} entries ({len(duplicates)} duplicate slice IDs)")
    if duplicates:
        for d in duplicates:
            print(f"  DUPLICATE PROGRESS ENTRY: {d}")

    unclosed_full: list[str] = []
    unannotated_partial: list[str] = []
    unmapped_slices: list[str] = []

    for e in entries:
        if not e["full_lines"] and not e["partial_lines"]:
            unmapped_slices.append(f"{e['slice']} (sha={e['sha']}, no L-refs in PROGRESS.md)")
            continue
        for lnum in e["full_lines"]:
            if 1 <= lnum <= len(td_lines) and "[PASS-2: CLOSED" not in td_lines[lnum - 1]:
                unclosed_full.append(f"L{lnum} <- {e['slice']} (sha={e['sha']})")
        for lnum, qual in e["partial_lines"]:
            if 1 <= lnum <= len(td_lines) and not CLOSED_TAG_RE.search(td_lines[lnum - 1]):
                unannotated_partial.append(f"L{lnum} ({qual}) <- {e['slice']} (sha={e['sha']})")

    print(f"\nBacklog — merged slices with STILL-OPEN TECH_DEBT lines (full close): {len(unclosed_full)}")
    for item in unclosed_full:
        print(f"  - {item}")
    print(f"Backlog — merged slices with partial/dev-hardened TECH_DEBT lines   : {len(unannotated_partial)}")
    for item in unannotated_partial:
        print(f"  - {item}")
    print(f"Merged slices lacking L<num> tags in PROGRESS.md (check specs)      : {len(unmapped_slices)}")
    for item in unmapped_slices:
        print(f"  - {item}")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Sync TECH_DEBT.md and PASS2-EXECUTION-QUEUE.md")
    ap.add_argument("--repo", type=Path, default=DEFAULT_REPO)
    ap.add_argument("--state-dir", type=Path, default=DEFAULT_STATE)
    ap.add_argument("--audit", action="store_true", help="Print backlog audit and exit")
    ap.add_argument("--backfill-from-progress", action="store_true", help="Sync all merged L-refs found in PROGRESS.md")
    ap.add_argument("--slice", help="Slice ID (e.g. W6.6c)")
    ap.add_argument("--sha", help="Merged commit SHA")
    ap.add_argument("--lines", help="Comma-separated TECH_DEBT.md line numbers (e.g. L261,L262)")
    ap.add_argument("--status", choices=["CLOSED", "DEV-HARDENED"], default="CLOSED")
    ap.add_argument("--force-status", action="store_true", help="Allow downgrading CLOSED -> DEV-HARDENED")
    ap.add_argument("--apply", action="store_true", help="Write changes to disk (default is dry-run)")
    ap.add_argument("--dry-run", action="store_true", help="Preview changes without writing")
    args = ap.parse_args()

    if args.audit:
        return cmd_audit(args.repo, args.state_dir)

    td_path = args.repo / "TECH_DEBT.md"
    q_path = args.repo / "plan" / "PASS2-EXECUTION-QUEUE.md"
    td_lines = td_path.read_text(encoding="utf-8").splitlines()
    q_lines = q_path.read_text(encoding="utf-8").splitlines()

    updates: list[tuple[str, str, int, str]] = []
    if args.backfill_from_progress:
        entries, _ = parse_progress(args.state_dir / "PROGRESS.md")
        # Prefer latest entry per slice if duplicated (e.g. W5.6b)
        by_slice: dict[str, dict] = {}
        for e in entries:
            by_slice[e["slice"]] = e
        for e in by_slice.values():
            for lnum in e["full_lines"]:
                updates.append((e["slice"], e["sha"], lnum, "CLOSED"))
            for lnum, _ in e["partial_lines"]:
                updates.append((e["slice"], e["sha"], lnum, "DEV-HARDENED"))
    elif args.slice and args.sha and args.lines:
        for lnum in parse_line_list(args.lines):
            updates.append((args.slice, args.sha, lnum, args.status))
    else:
        ap.error("Specify --audit, --backfill-from-progress, or (--slice, --sha, --lines)")

    td_new, q_new, changes, warnings = apply_updates(td_lines, q_lines, updates, force_status=args.force_status)

    for w in warnings:
        print(f"WARN: {w}", file=sys.stderr)

    mode = "APPLY" if args.apply and not args.dry_run else "DRY-RUN"
    print(f"[{mode}] {len(changes)} change(s):")
    for c in changes:
        print(f"  {c}")

    if mode == "APPLY" and changes:
        if td_new != td_lines:
            td_path.write_text("\n".join(td_new) + "\n", encoding="utf-8")
        if q_new != q_lines:
            q_path.write_text("\n".join(q_new) + "\n", encoding="utf-8")
        print("SYNC_TECH_DEBT: WRITTEN")
    elif not changes:
        print("SYNC_TECH_DEBT: NO_CHANGES")
    else:
        print("SYNC_TECH_DEBT: DRY_RUN_ONLY (pass --apply to write)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

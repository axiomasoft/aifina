import argparse
from collections import Counter
import subprocess
import sys


SDK_BASE = "2d9604c322e0855604971210f9c59010aecc79f3"
TREES = ("packages", "contracts", "tools")


def matches(repo, revision):
    # Missing inputs are errors even when the remaining trees contain no matches.
    for path in TREES:
        subprocess.run(["git", "-C", repo, "cat-file", "-e", f"{revision}:{path}"], check=True)
    result = subprocess.run(
        ["git", "-C", repo, "grep", "--no-color", "-I", "-i", "-F", "-z", "-e",
         "aifina", revision, "--", *TREES],
        stdout=subprocess.PIPE,
    )
    if result.returncode not in (0, 1):
        raise RuntimeError(f"git grep exited with {result.returncode} for {revision}")
    rows = Counter()
    prefix = revision.encode() + b":"
    # With -z, the pathname ends at NUL and the matching source line at LF.
    data = result.stdout
    pos = 0
    while pos < len(data):
        end_path = data.index(b"\0", pos)
        end_line = data.index(b"\n", end_path + 1)
        path = data[pos:end_path]
        if not path.startswith(prefix):
            raise ValueError(f"Unexpected git grep path: {path!r}")
        rows[(path[len(prefix):], data[end_path + 1:end_line])] += 1
        pos = end_line + 1
    return rows


def main():
    parser = argparse.ArgumentParser(description="Check product neutrality of a committed erp-sdk candidate")
    parser.add_argument("repo", help="erp-sdk checkout containing the reviewed baseline commit")
    parser.add_argument("candidate", nargs="?", default="HEAD")
    args = parser.parse_args()
    sha = subprocess.check_output(
        ["git", "-C", args.repo, "rev-parse", "--verify", "--end-of-options",
         args.candidate + "^{commit}"], text=True
    ).strip()
    forbidden = matches(args.repo, sha) - matches(args.repo, SDK_BASE)
    for (path, line), count in sorted(forbidden.items()):
        print(f"+{count} {path.decode(errors='replace')}: {line.decode(errors='replace')}", file=sys.stderr)
    return int(bool(forbidden))


if __name__ == "__main__":
    sys.exit(main())

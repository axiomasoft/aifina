#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf 'Usage: %s [--effort low|medium|high|xhigh] [--spec <file>] [--stage1-report <file>] <linked-worktree> <review-inputs> [--probe]\n' "$0" >&2
  exit 2
}

effort="${CODEX_REASONING_EFFORT:-medium}"
spec_file=""
stage1_file=""
positional=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --effort)
      [[ $# -ge 2 ]] || usage
      effort="$2"
      shift 2
      ;;
    --spec)
      [[ $# -ge 2 ]] || usage
      spec_file="$2"
      shift 2
      ;;
    --stage1-report)
      [[ $# -ge 2 ]] || usage
      stage1_file="$2"
      shift 2
      ;;
    -h|--help)
      usage
      ;;
    *)
      positional+=("$1")
      shift
      ;;
  esac
done

case "$effort" in
  low|medium|high|xhigh) ;;
  *)
    printf 'Invalid effort: %s (expected low|medium|high|xhigh)\n' "$effort" >&2
    exit 2
    ;;
esac

if (( ${#positional[@]} < 2 || ${#positional[@]} > 3 )); then
  usage
fi

worktree=$(realpath -- "${positional[0]}")
inputs=$(realpath -- "${positional[1]}")
mode=${positional[2]:-}
auth_source="${CODEX_HOME:-$HOME/.codex}/auth.json"
codex_bin=$(realpath -- "$(command -v codex)")

[[ -f "$worktree/.git" && ! -L "$worktree/.git" ]]
[[ -d "$inputs" ]]
[[ "$mode" == --probe || -z "$mode" && -r "$inputs/prompt.md" ]]

review_state=$(mktemp -d)
trap 'rm -rf -- "$review_state"' EXIT
if [[ -r "$auth_source" ]]; then
  install -m 600 -- "$auth_source" "$review_state/auth.json"
fi

dns_file=$(realpath /etc/resolv.conf)
sandbox=(
  bwrap --die-with-parent --unshare-pid
  --ro-bind /usr /usr
  --ro-bind /etc /etc
  --ro-bind "$dns_file" "$dns_file"
  --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64
  --proc /proc --dev /dev --tmpfs /tmp
  --ro-bind "$worktree" /tmp/worktree
  --ro-bind /dev/null /tmp/worktree/.git
  --ro-bind "$inputs" /tmp/review-inputs
)
# Optional explicit read-only binds when invoked standalone without run-review.sh pre-staging
if [[ -n "$spec_file" && -r "$spec_file" && ! -e "$inputs/spec.md" ]]; then
  sandbox+=(--ro-bind "$(realpath -- "$spec_file")" /tmp/review-inputs/spec.md)
fi
if [[ -n "$stage1_file" && -r "$stage1_file" && ! -e "$inputs/stage1-report.md" ]]; then
  sandbox+=(--ro-bind "$(realpath -- "$stage1_file")" /tmp/review-inputs/stage1-report.md)
fi
sandbox+=(
  --bind "$review_state" /review-home
  --ro-bind "${codex_bin%/*}" /tmp/codex-bin
  --setenv HOME /review-home --setenv CODEX_HOME /review-home
  --setenv PATH /usr/bin:/bin --setenv TMPDIR /tmp
  --chdir /tmp/worktree
)
# Retain only the expected auth and network environment at the exec boundary.
exec_sandbox() (
  for name in $(compgen -e); do
    case "$name" in
      PATH|OPENAI_API_KEY|HTTPS_PROXY|HTTP_PROXY|ALL_PROXY|NO_PROXY|https_proxy|http_proxy|all_proxy|no_proxy) ;;
      *) unset "$name" 2>/dev/null || true ;;
    esac
  done
  exec "${sandbox[@]}" "$@"
)

if [[ "$mode" == --probe ]]; then
  exec_sandbox /bin/sh -eu -c '
    test -c /tmp/worktree/.git
    test ! -w /tmp/worktree
    test ! -w /tmp/review-inputs
    test -w "$CODEX_HOME"
    ! git rev-parse --git-dir >/dev/null 2>&1
    /tmp/codex-bin/codex --version
    /tmp/codex-bin/codex login status
    getent ahosts api.openai.com >/dev/null
  '
else
  exec_sandbox /tmp/codex-bin/codex exec --skip-git-repo-check --ephemeral \
    --ignore-user-config --ignore-rules --dangerously-bypass-approvals-and-sandbox \
    -m gpt-6.3-astra -c "model_reasoning_effort=\"${effort}\"" \
    - < "$inputs/prompt.md"
fi

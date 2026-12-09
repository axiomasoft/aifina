#!/usr/bin/env bash
# Prepares a GitHub-hosted runner for the aifina-parser-sandbox worker (README.md, parser
# worker section): bubblewrap, unprivileged user namespaces, and a cgroup v2 subtree with
# the `pids` and `memory` controllers delegated to the runner user.
#   sandbox-host.sh            set up the host (the job sets AIFINA_CGROUP_LEAF_BASE=<base>)
#   sandbox-host.sh --enter    move the calling shell into the delegated subtree
# The delegated base holds no processes itself (cgroup v2 "no internal processes" rule):
# test processes live in <base>/runner and the worker creates its leaves beside it, so
# every migration stays inside a subtree the runner user owns.
set -euo pipefail

base="${AIFINA_CGROUP_LEAF_BASE:?set AIFINA_CGROUP_LEAF_BASE to the cgroup v2 directory to delegate}"

if [[ "${1:-}" == "--enter" ]]; then
  echo "$PPID" | sudo tee "$base/runner/cgroup.procs" >/dev/null
  exit 0
fi

sudo apt-get update -qq
sudo apt-get install -y -qq --no-install-recommends bubblewrap
# Ubuntu 24.04+ confines unprivileged user namespaces through AppArmor, which bwrap needs.
if [[ -e /proc/sys/kernel/apparmor_restrict_unprivileged_userns ]]; then
  sudo sysctl -q -w kernel.apparmor_restrict_unprivileged_userns=0
fi
sudo mkdir -p "$base/runner"
echo "+pids +memory" | sudo tee "$base/cgroup.subtree_control" >/dev/null
sudo chown -R "$(id -u):$(id -g)" "$base"
bwrap --version

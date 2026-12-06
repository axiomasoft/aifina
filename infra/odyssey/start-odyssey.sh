#!/bin/sh
# =============================================================================
# AiFina 2.0 — Fail-Closed Odyssey Config Renderer & Launcher
# =============================================================================
# Renders operator-supplied SCRAM-SHA-256 role passwords into a mode-0600
# runtime config before launching `/app/odyssey` as unprivileged `odyssey`.
# Fails closed if any required password environment variable is unset/empty.
# =============================================================================
set -eu

TEMPLATE="${ODYSSEY_CONFIG_TEMPLATE:-/etc/odyssey/odyssey.conf.in}"
RENDERED="${ODYSSEY_CONFIG_RENDERED:-/tmp/odyssey.conf}"

if [ -z "${AIFINA_RUNTIME_PASSWORD:-}" ]; then
    echo "FATAL: AIFINA_RUNTIME_PASSWORD must be set for Odyssey startup" >&2
    exit 1
fi
if [ -z "${AIFINA_WORKER_PASSWORD:-}" ]; then
    echo "FATAL: AIFINA_WORKER_PASSWORD must be set for Odyssey startup" >&2
    exit 1
fi
if [ ! -r "$TEMPLATE" ]; then
    echo "FATAL: Odyssey config template not readable: $TEMPLATE" >&2
    exit 1
fi

awk '
function escape_odyssey(s,    out, i, c) {
    out = ""
    for (i = 1; i <= length(s); i++) {
        c = substr(s, i, 1)
        if (c == "\\" || c == "\"") {
            out = out "\\" c
        } else {
            out = out c
        }
    }
    return out
}
function replace_lit(line, needle, repl,    pos, out, nlen) {
    out = ""
    nlen = length(needle)
    while ((pos = index(line, needle)) > 0) {
        out = out substr(line, 1, pos - 1) repl
        line = substr(line, pos + nlen)
    }
    return out line
}
BEGIN {
    rt_pw = escape_odyssey(ENVIRON["AIFINA_RUNTIME_PASSWORD"])
    wk_pw = escape_odyssey(ENVIRON["AIFINA_WORKER_PASSWORD"])
}
{
    line = replace_lit($0, "__AIFINA_RUNTIME_PASSWORD__", rt_pw)
    line = replace_lit(line, "__AIFINA_WORKER_PASSWORD__", wk_pw)
    print line
}
' "$TEMPLATE" > "$RENDERED"

chmod 0600 "$RENDERED"
chown odyssey:odyssey "$RENDERED"
exec gosu odyssey /app/odyssey "$RENDERED"

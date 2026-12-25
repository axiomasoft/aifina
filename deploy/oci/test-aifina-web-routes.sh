#!/usr/bin/env bash
set -euo pipefail

# Regression check for single-origin SPA vs API/asset route separation in Containerfile.aifina-web.
# When AIFINA_UPSTREAM_URL is set, proxies against that live aifina-server upstream;
# otherwise starts a minimal loopback stub upstream only to verify nginx forwarding & status preservation.
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONTAINERFILE="${REPO_ROOT}/deploy/oci/Containerfile.aifina-web"
DIST_DIR="${REPO_ROOT}/apps/aifina-web/dist"
IMAGE="docker.io/nginxinc/nginx-unprivileged:1.27-alpine"

TMP_DIR="$(mktemp -d)"
CID=""
CID_DOWN=""
STUB_PID=""
cleanup() {
  if [[ -n "${CID}" ]]; then
    docker rm -f "${CID}" >/dev/null 2>&1 || true
  fi
  if [[ -n "${CID_DOWN}" ]]; then
    docker rm -f "${CID_DOWN}" >/dev/null 2>&1 || true
  fi
  if [[ -n "${STUB_PID}" ]]; then
    kill "${STUB_PID}" >/dev/null 2>&1 || true
    wait "${STUB_PID}" 2>/dev/null || true
  fi
  rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

awk '
  /cat <<\x27EOF\x27 > \/etc\/nginx\/conf\.d\/default\.conf/ { in_conf=1; next }
  in_conf && /^EOF$/ { in_conf=0; next }
  in_conf { print }
' "${CONTAINERFILE}" > "${TMP_DIR}/default.conf"

if [[ ! -s "${TMP_DIR}/default.conf" ]]; then
  echo "FAIL: could not extract nginx config from ${CONTAINERFILE}" >&2
  exit 1
fi

# Static structural checks (always run even without Docker image).
grep -q "limit_except GET HEAD" "${TMP_DIR}/default.conf"
grep -q "location ~ \^/(?:api|mcp|ws|healthz|readyz)(?:/|\$)" "${TMP_DIR}/default.conf"
grep -q "proxy_pass \$aifina_api_upstream;" "${TMP_DIR}/default.conf"
grep -q "proxy_intercept_errors off;" "${TMP_DIR}/default.conf"
grep -q "proxy_set_header Host \$http_host;" "${TMP_DIR}/default.conf"
grep -q "default_type application/problem+json;" "${TMP_DIR}/default.conf"
grep -q "aifina.infra.upstream_unavailable" "${TMP_DIR}/default.conf"
grep -q "location \^~ /assets/" "${TMP_DIR}/default.conf"
grep -q "try_files \$uri =404;" "${TMP_DIR}/default.conf"
# Ensure no unconditional 404 stub remains for /api.
if grep -q "aifina.route.not_found" "${TMP_DIR}/default.conf"; then
  echo "FAIL: unconditional 404 stub must not shadow live API routes" >&2
  exit 1
fi

if [[ ! -f "${DIST_DIR}/index.html" ]]; then
  echo "FAIL: ${DIST_DIR}/index.html not found; build apps/aifina-web first" >&2
  exit 1
fi

mkdir -p "${TMP_DIR}/html/embed" "${TMP_DIR}/api-up" "${TMP_DIR}/api-down"
cp -R "${DIST_DIR}/." "${TMP_DIR}/html/"
printf 'console.log("embed");\n' > "${TMP_DIR}/html/embed/bundle.js"

LIVE_UPSTREAM="${AIFINA_UPSTREAM_URL:-}"
if [[ -z "${LIVE_UPSTREAM}" ]]; then
  # Pick a free port and launch a tiny stdlib HTTP server to verify verbatim proxy forwarding.
  PORT_FILE="${TMP_DIR}/stub_port"
  node -e '
    const http = require("node:http");
    const fs = require("node:fs");
    const server = http.createServer((req, res) => {
      if (req.url === "/api/v1/ui/shell" && req.method === "GET") {
        if (!req.headers.authorization && !req.headers.cookie) {
          res.writeHead(401, {"Content-Type": "application/problem+json", "X-Request-Id": "req_stub_401"});
          res.end(JSON.stringify({status: 401, code: "aifina.auth.unauthenticated"}));
          return;
        }
        res.writeHead(200, {"Content-Type": "application/json", "X-Request-Id": "req_stub_200"});
        res.end(JSON.stringify({active: null, destinations: []}));
        return;
      }
      if (req.url === "/api/v1/auth/bff/session" && req.method === "POST") {
        if (req.headers.origin === "https://evil.invalid") {
          res.writeHead(403, {"Content-Type": "application/problem+json"});
          res.end(JSON.stringify({status: 403, code: "aifina.auth.csrf_rejected", detail: "ORIGIN_MISMATCH"}));
          return;
        }
        res.writeHead(401, {"Content-Type": "application/problem+json"});
        res.end(JSON.stringify({status: 401, code: "aifina.auth.unauthenticated"}));
        return;
      }
      if (req.url === "/readyz" && req.method === "GET") {
        res.writeHead(200, {"Content-Type": "application/json"});
        res.end(JSON.stringify({ready: true}));
        return;
      }
      if (req.url === "/healthz" && req.method === "GET") {
        res.writeHead(200, {"Content-Type": "application/json"});
        res.end(JSON.stringify({ok: true}));
        return;
      }
      res.writeHead(404, {"Content-Type": "application/problem+json"});
      res.end(JSON.stringify({status: 404, code: "aifina.resource.not_found"}));
    });
    server.listen(0, "127.0.0.1", () => {
      fs.writeFileSync(process.argv[1], String(server.address().port));
    });
  ' "${PORT_FILE}" &
  STUB_PID=$!
  for _ in $(seq 1 30); do
    if [[ -s "${PORT_FILE}" ]]; then break; fi
    sleep 0.1
  done
  STUB_PORT="$(cat "${PORT_FILE}")"
  LIVE_UPSTREAM="http://127.0.0.1:${STUB_PORT}"
fi

# Note: --network=host allows container nginx to reach loopback upstream directly in local CI.
printf 'set $aifina_api_upstream "%s";\n' "${LIVE_UPSTREAM}" > "${TMP_DIR}/api-up/upstream.conf"
printf 'set $aifina_api_upstream "http://127.0.0.1:1";\n' > "${TMP_DIR}/api-down/upstream.conf"
# Rewrite listen port for host-network test so we never collide with host 8080.
LISTEN_PORT="$(node -e 'const n=require("node:net"),s=n.createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close();});')"
DOWN_PORT="$(node -e 'const n=require("node:net"),s=n.createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close();});')"
sed "s/listen 8080;/listen 127.0.0.1:${LISTEN_PORT};/" "${TMP_DIR}/default.conf" > "${TMP_DIR}/default-up.conf"
sed "s/listen 8080;/listen 127.0.0.1:${DOWN_PORT};/" "${TMP_DIR}/default.conf" > "${TMP_DIR}/default-down.conf"
chmod -R a+rX "${TMP_DIR}"

CID="$(docker run -d --rm --network=host \
  -v "${TMP_DIR}/default-up.conf:/etc/nginx/conf.d/default.conf:ro" \
  -v "${TMP_DIR}/api-up:/etc/nginx/aifina-api:ro" \
  -v "${TMP_DIR}/html:/usr/share/nginx/html:ro" \
  "${IMAGE}")"

docker exec "${CID}" nginx -t

BASE="http://127.0.0.1:${LISTEN_PORT}"
for _ in $(seq 1 30); do
  if curl -fsS -o /dev/null "${BASE}/" 2>/dev/null; then
    break
  fi
  sleep 0.2
done

check_route() {
  local method="$1"
  local path="$2"
  local expected_code="$3"
  local expected_ct="$4"
  shift 4 || true
  local got
  if [[ "${method}" == "HEAD" ]]; then
    got="$(curl -sSI "$@" -o /dev/null -w "%{http_code} %{content_type}" "${BASE}${path}")"
  else
    got="$(curl -sS -X "${method}" "$@" -o /dev/null -w "%{http_code} %{content_type}" "${BASE}${path}")"
  fi
  local code="${got%% *}"
  local ct="${got#* }"
  if [[ "${code}" != "${expected_code}" ]]; then
    echo "FAIL: ${method} ${path} -> got '${got}', expected code '${expected_code}' ct '*${expected_ct}*'" >&2
    exit 1
  fi
  if [[ -n "${expected_ct}" && "${ct}" != *"${expected_ct}"* ]]; then
    echo "FAIL: ${method} ${path} -> got '${got}', expected ct '*${expected_ct}*'" >&2
    exit 1
  fi
  echo "OK: ${method} ${path} -> ${got}"
}

check_route GET "/" "200" "text/html"
check_route GET "/docs/primary/doc_01J00000000000000000000001" "200" "text/html"
check_route GET "/api-docs" "200" "text/html"
check_route HEAD "/docs/primary/doc_01J00000000000000000000001" "200" "text/html"
check_route POST "/docs/primary/doc_01J00000000000000000000001" "403" "text/html"
# Live API routes must preserve provider status & JSON content-type (never shadow with 404 or SPA HTML).
check_route GET "/api/v1/ui/shell" "401" "json"
check_route POST "/api/v1/auth/bff/session" "403" "json" -H "Origin: https://evil.invalid"
check_route POST "/api/v1/auth/bff/session" "401" "json"
# Nonexistent API route must preserve 404 (never 200 text/html).
NONEXIST_OUT="$(curl -sS -o /dev/null -w "%{http_code} %{content_type}" "${BASE}/api/v1/nonexistent")"
NONEXIST_CODE="${NONEXIST_OUT%% *}"
if [[ "${NONEXIST_CODE}" != "404" || "${NONEXIST_OUT}" == *"text/html"* ]]; then
  echo "FAIL: GET /api/v1/nonexistent -> got '${NONEXIST_OUT}', expected 404 non-HTML" >&2
  exit 1
fi
echo "OK: GET /api/v1/nonexistent -> ${NONEXIST_OUT}"
check_route GET "/healthz" "200" "json"
check_route GET "/readyz" "200" "json"
check_route GET "/assets/app-missing.js" "404" "text/html"
check_route GET "/embed/missing.js" "404" "text/html"
check_route GET "/missing-dict.json" "404" "text/html"
check_route GET "/session.js" "200" "javascript"
check_route GET "/embed/bundle.js" "200" "javascript"

# Confirm server-level security headers survive inside regex API location and SPA location.
HEADERS_API="$(curl -sSI "${BASE}/api/v1/ui/shell" | tr -d '\r')"
echo "${HEADERS_API}" | grep -qi "^content-security-policy:"
echo "${HEADERS_API}" | grep -qi "^x-content-type-options: nosniff"
HEADERS_SPA="$(curl -sSI "${BASE}/docs/primary/doc_01J00000000000000000000001" | tr -d '\r')"
echo "${HEADERS_SPA}" | grep -qi "^content-security-policy:"
echo "${HEADERS_SPA}" | grep -qi "^x-content-type-options: nosniff"

# Negative test: unreachable upstream returns 503 application/problem+json, NEVER 200 HTML.
CID_DOWN="$(docker run -d --rm --network=host \
  -v "${TMP_DIR}/default-down.conf:/etc/nginx/conf.d/default.conf:ro" \
  -v "${TMP_DIR}/api-down:/etc/nginx/aifina-api:ro" \
  -v "${TMP_DIR}/html:/usr/share/nginx/html:ro" \
  "${IMAGE}")"
BASE_DOWN="http://127.0.0.1:${DOWN_PORT}"
for _ in $(seq 1 30); do
  if curl -fsS -o /dev/null "${BASE_DOWN}/" 2>/dev/null; then
    break
  fi
  sleep 0.2
done
DOWN_OUT="$(curl -sS -o /dev/null -w "%{http_code} %{content_type}" "${BASE_DOWN}/api/v1/ui/shell")"
if [[ "${DOWN_OUT}" != "503 application/problem+json"* ]]; then
  echo "FAIL: unreachable upstream -> got '${DOWN_OUT}', expected '503 application/problem+json'" >&2
  exit 1
fi
echo "OK: unreachable upstream GET /api/v1/ui/shell -> ${DOWN_OUT}"

echo "PASS: all aifina-web nginx gateway route separation checks succeeded."

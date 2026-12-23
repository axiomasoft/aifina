#!/usr/bin/env bash
set -euo pipefail

# Regression check for SPA vs API/asset route separation in Containerfile.aifina-web.
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONTAINERFILE="${REPO_ROOT}/deploy/oci/Containerfile.aifina-web"
DIST_DIR="${REPO_ROOT}/apps/aifina-web/dist"
IMAGE="docker.io/nginxinc/nginx-unprivileged:1.27-alpine"

TMP_DIR="$(mktemp -d)"
CID=""
cleanup() {
  if [[ -n "${CID}" ]]; then
    docker rm -f "${CID}" >/dev/null 2>&1 || true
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
grep -q "default_type application/problem+json;" "${TMP_DIR}/default.conf"
grep -q "location \^~ /assets/" "${TMP_DIR}/default.conf"
grep -q "try_files \$uri =404;" "${TMP_DIR}/default.conf"

if [[ ! -f "${DIST_DIR}/index.html" ]]; then
  echo "FAIL: ${DIST_DIR}/index.html not found; build apps/aifina-web first" >&2
  exit 1
fi

mkdir -p "${TMP_DIR}/html/embed"
cp -R "${DIST_DIR}/." "${TMP_DIR}/html/"
printf 'console.log("embed");\n' > "${TMP_DIR}/html/embed/bundle.js"
chmod -R a+rX "${TMP_DIR}"

CID="$(docker run -d --rm -p 127.0.0.1::8080 \
  -v "${TMP_DIR}/default.conf:/etc/nginx/conf.d/default.conf:ro" \
  -v "${TMP_DIR}/html:/usr/share/nginx/html:ro" \
  "${IMAGE}")"

docker exec "${CID}" nginx -t

HOST_PORT="$(docker port "${CID}" 8080/tcp | head -n 1 | awk -F: '{print $NF}')"
BASE="http://127.0.0.1:${HOST_PORT}"

# Wait until nginx accepts connections.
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
  local got
  if [[ "${method}" == "HEAD" ]]; then
    got="$(curl -sSI -o /dev/null -w "%{http_code} %{content_type}" "${BASE}${path}")"
  else
    got="$(curl -sS -X "${method}" -o /dev/null -w "%{http_code} %{content_type}" "${BASE}${path}")"
  fi
  local code="${got%% *}"
  local ct="${got#* }"
  if [[ "${code}" != "${expected_code}" || "${ct}" != *"${expected_ct}"* ]]; then
    echo "FAIL: ${method} ${path} -> got '${got}', expected '${expected_code} *${expected_ct}*'" >&2
    exit 1
  fi
  echo "OK: ${method} ${path} -> ${got}"
}

check_route GET "/" "200" "text/html"
check_route GET "/docs/primary/doc_01J00000000000000000000001" "200" "text/html"
check_route GET "/api-docs" "200" "text/html"
check_route HEAD "/docs/primary/doc_01J00000000000000000000001" "200" "text/html"
check_route POST "/docs/primary/doc_01J00000000000000000000001" "403" "text/html"
check_route GET "/api/v1/ui/shell" "404" "application/problem+json"
check_route GET "/api/v1/nonexistent" "404" "application/problem+json"
check_route POST "/api/v1/auth/bff/session" "404" "application/problem+json"
check_route POST "/mcp/v1" "404" "application/problem+json"
check_route GET "/ws/stream" "404" "application/problem+json"
check_route GET "/healthz" "404" "application/problem+json"
check_route GET "/readyz" "404" "application/problem+json"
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

echo "PASS: all aifina-web nginx route separation checks succeeded."

#!/bin/sh
# Run as the host service account with the deployment environment loaded.
set -eu
umask 077
cd "$(dirname "$0")"
: "${DP_DSN_TEMPLATE:?}" "${MIGRATION_DSN_TEMPLATE:?}"
mkdir -p run/caddy run/deployer "${AXIOMA_HOST_DIR:?}"
jq -cn --arg ref "${SERVER_IMAGE:?}" '
  [{product_code:"aifina",image_ref:$ref,base_domain:"aifina.ru",
    env_prefix:"AIFINA_",control_plane_schema:"aifina_cp",
    env_template:{DP_POD_ID:"{instance}",BIND_ADDR:"0.0.0.0:8080"},
    port:8080,health_program:"/usr/local/bin/aifina-server",health_argument:"--healthcheck"}]
' > "$AXIOMA_HOST_DIR/release_allowlist.json"
jq -cn --arg portal "${PORTAL_KEY_HEX:?}" --argjson keys "${LICENSE_KEYS_JSON:?}" \
  --arg dir "$PWD" --arg runtime "$AXIOMA_HOST_DIR/{database}/runtime.env" '
  {portal_key:$portal,license_keys:$keys,network:"axioma-dedicated",
   caddy_socket:($dir+"/run/caddy/admin.sock"),runtime_env:$runtime,
   template_db:"dedicated_template",dp_dsn:env.DP_DSN_TEMPLATE,migration_dsn:env.MIGRATION_DSN_TEMPLATE}
' > "$AXIOMA_HOST_DIR/host.json"

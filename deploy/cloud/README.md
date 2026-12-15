# Single-host dedicated deployment

Use a Linux cgroups v2 host with rootless Docker. Deploy the agent as the Docker service user.
Keep its state on persistent disk outside the PG restore set. Only the portal and agent share
`run/deployer`. Only the agent and Caddy share `run/caddy`. Set group access and socket umask
for those accounts. Keep the portal hostname reserved in the portal's domain registry.

1. Supply `POSTGRES_PASSWORD`, a digest-pinned `PORTAL_HOST_IMAGE` from `apps/portal-host`,
   its `portal.env`, and the DNS-01 `CF_API_TOKEN`. Point the wildcard DNS record to this host.
2. Export absolute `AXIOMA_HOST_DIR`, `AXIOMA_HOST_SOCKET` (this directory's `run/deployer/agent.sock`),
   the portal Ed25519 public key `PORTAL_KEY_HEX`, `LICENSE_KEYS_JSON` (key ID to base64 public key),
   `SERVER_IMAGE` (aifina-server repository plus `@sha256:` digest), and direct PG DSNs
   `AXIOMA_HOST_CP_DSN`, `DP_DSN_TEMPLATE`, `MIGRATION_DSN_TEMPLATE`. The latter two contain
   literal `{database}` for the runtime and migrator logins. Run `./configure-host.sh`.
3. Run `docker compose up -d --build`. Apply the standard control-plane migrations and
   `placement.sql` to `control`. Create an empty, fully migrated `dedicated_template`
   owned by the host login (CREATEDB and membership in aifina_cp_runtime). Close its sessions.
   Run `docker compose exec -u postgres tenant-postgres pgbackrest --stanza=dedicated stanza-create`
   and schedule full backups with the same invocation ending in `--type=full backup`.
4. Start `aifina-host-deployer`. For each reservation register its account and dedicated pod
   (pod ID equals instance ID) in CP. Stage the server's environment and keys under
   `$AXIOMA_HOST_DIR/<lowercase instance ID>/`. The agent passes `runtime.env` and mounts that
   directory read-only at `/run/axioma` for UID 65532. Use the container PG hostname
   `tenant-postgres` and the lowercase instance ID as database name.
5. POST signed commands to `/v1/deploy` over the Unix socket in the order shown in
   `provisioning_saga_and_pitr.rs`. Send the same operation ID on retries. Apply a first
   entitlement through the portal after placement. For existing accounts placement queues
   the current snapshot automatically. The agent launches two replicas and checks each
   before publishing the route. Caddy resumes its saved routes after restart.

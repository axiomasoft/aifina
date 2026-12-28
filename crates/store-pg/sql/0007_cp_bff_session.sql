-- Apply as CP migrator before routing traffic. Drain process-local readers first.
BEGIN;
CREATE TABLE IF NOT EXISTS aifina_cp.bff_session (
    session_id text PRIMARY KEY,
    cookie_digest bytea UNIQUE NOT NULL,
    origin text NOT NULL,
    org_id text NOT NULL,
    tenant_id text NOT NULL,
    pod_id text NOT NULL,
    placement_epoch bigint NOT NULL,
    claims text NOT NULL,
    expires_at bigint NOT NULL,
    revoked_at bigint
);
ALTER TABLE aifina_cp.bff_session OWNER TO aifina_cp_owner;
REVOKE ALL ON aifina_cp.bff_session FROM PUBLIC, aifina_cp_runtime, cp_entitlement_applier;
GRANT SELECT, INSERT, UPDATE(revoked_at) ON aifina_cp.bff_session TO aifina_cp_runtime;
COMMIT;

//! Licensing migrations installed separately from organization-scoped accounting tables.
const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS public.lic_seat_pools (
    tenant_id               TEXT        NOT NULL CHECK(tenant_id ~ '^ten_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    instance_id             TEXT        NOT NULL, -- inst_01J... (в Cloud: 'cloud-global')
    product_code            TEXT        NOT NULL DEFAULT 'core',
    max_concurrent_seats    BIGINT     NOT NULL CHECK (max_concurrent_seats >= 1),
    slot_salt               BYTEA       NOT NULL,
    reserved_priority_seats INTEGER     NOT NULL DEFAULT 0 CHECK (reserved_priority_seats >= 0),
    lease_ttl_sec           INTEGER     NOT NULL DEFAULT 150 CHECK (lease_ttl_sec BETWEEN 90 AND 600),
    heartbeat_interval_sec  INTEGER     NOT NULL DEFAULT 35 CHECK (heartbeat_interval_sec BETWEEN 15 AND 120),
    heartbeat_jitter_sec    INTEGER     NOT NULL DEFAULT 5 CHECK (heartbeat_jitter_sec BETWEEN 0 AND 15),
    multi_device_policy     TEXT        NOT NULL DEFAULT 'allocate_new'
                                        CHECK (multi_device_policy IN ('allocate_new', 'take_oldest_out', 'prohibited')),
    envelope_seq            BIGINT      NOT NULL DEFAULT 0,
    pool_epoch              BIGINT      NOT NULL DEFAULT 1,
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, instance_id, product_code),
    CHECK (reserved_priority_seats < max_concurrent_seats OR max_concurrent_seats = 1),
    CHECK (lease_ttl_sec >= (heartbeat_interval_sec + heartbeat_jitter_sec) * 3 + 15)
);

CREATE TABLE IF NOT EXISTS public.lic_seat_leases (
    lease_id                TEXT        PRIMARY KEY CHECK (lease_id ~ '^lse_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id               TEXT        NOT NULL,
    instance_id             TEXT        NOT NULL,
    product_code            TEXT        NOT NULL DEFAULT 'core',
    principal_id            TEXT        NOT NULL, -- usr_01J... / act_01J...
    slot_key                TEXT        NOT NULL,
    execution_context_id    TEXT        NOT NULL,
    client_kind             TEXT        NOT NULL CHECK (client_kind IN ('flutter_desktop', 'flutter_mobile', 'web_browser', 'kiosk_pos')),
    slot_class              TEXT        NOT NULL DEFAULT 'standard' CHECK (slot_class IN ('standard', 'priority', 'kiosk_pos')),
    priority_tier           SMALLINT    NOT NULL DEFAULT 0,
    status                  TEXT        NOT NULL CHECK (status IN ('active', 'soft_evict_pending', 'released', 'expired', 'evicted')),
    lease_token_hash        BYTEA       NOT NULL,
    fencing_seq             BIGINT      NOT NULL DEFAULT 1,
    takeover_count_60s      SMALLINT    NOT NULL DEFAULT 0,
    acquired_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_heartbeat_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_user_activity_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at              TIMESTAMPTZ NOT NULL,
    released_at             TIMESTAMPTZ,
    eviction_reason         TEXT,
    FOREIGN KEY (tenant_id, instance_id, product_code)
        REFERENCES lic_seat_pools (tenant_id, instance_id, product_code) ON DELETE CASCADE
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_lic_seat_leases_live_slot
    ON lic_seat_leases (tenant_id, instance_id, product_code, slot_key)
    WHERE status IN ('active', 'soft_evict_pending');

CREATE TABLE IF NOT EXISTS public.lic_seat_audit_log (
    audit_id                TEXT        PRIMARY KEY CHECK (audit_id ~ '^sau_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id               TEXT        NOT NULL,
    instance_id             TEXT        NOT NULL,
    product_code            TEXT        NOT NULL,
    event_type              TEXT        NOT NULL,
    lease_id                TEXT,
    principal_id            TEXT        NOT NULL,
    slot_key                TEXT        NOT NULL,
    active_seats_after      INTEGER     NOT NULL,
    max_seats_snapshot      BIGINT     NOT NULL,
    actor_principal_id      TEXT,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- The runtime can see only the current org. Expose one tenant total to the local license store.
DROP POLICY IF EXISTS lic_count_active ON public.core_organization;
CREATE POLICY lic_count_active ON public.core_organization FOR SELECT TO aifina_owner
 USING (tenant_account_id = (SELECT NULLIF(current_setting('axioma.tenant_id',true),'')));
CREATE OR REPLACE FUNCTION axioma.lic_active_org_count() RETURNS bigint
 LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog AS $$
 SELECT count(*) FROM public.core_organization WHERE deleted_at IS NULL AND write_fence_state='ACTIVE'
 AND tenant_account_id=NULLIF(current_setting('axioma.tenant_id',true),'')
$$;
ALTER FUNCTION axioma.lic_active_org_count() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_active_org_count() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_active_org_count() TO axioma_app;
CREATE INDEX IF NOT EXISTS lic_slot_history ON lic_seat_audit_log(tenant_id,instance_id,product_code,slot_key,created_at);
"#;

/// Install paired policies using the account GUC. The SDK org policy uses a different GUC.
pub fn postgres() -> String {
    let mut ddl = TABLES.to_owned();
    for name in crate::rls_manifest::SEAT_TABLES {
        let grants = if name == "lic_seat_audit_log" {
            "SELECT,INSERT"
        } else {
            "SELECT,INSERT,UPDATE"
        };
        let predicate = "tenant_id = (SELECT NULLIF(current_setting('axioma.tenant_id',true),''))";
        ddl.push_str(&format!("
ALTER TABLE public.{name} OWNER TO aifina_owner;
ALTER TABLE public.{name} ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.{name} FORCE ROW LEVEL SECURITY;
REVOKE ALL ON public.{name} FROM PUBLIC,axioma_app,aifina_runtime,aifina_worker;
GRANT {grants} ON public.{name} TO axioma_app;
DROP POLICY IF EXISTS seat_access ON public.{name};
DROP POLICY IF EXISTS seat_fence ON public.{name};
CREATE POLICY seat_access ON public.{name} AS PERMISSIVE FOR ALL TO axioma_app,aifina_migrator USING ({predicate}) WITH CHECK ({predicate});
CREATE POLICY seat_fence ON public.{name} AS RESTRICTIVE FOR ALL TO axioma_app,aifina_migrator USING ({predicate}) WITH CHECK ({predicate});
"));
    }
    ddl
}

/// Local-only autosaves never enter the business command outbox.
pub const SQLITE:&str="CREATE TABLE IF NOT EXISTS client_draft_outbox(
 draft_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, org_id TEXT NOT NULL REFERENCES core_organization(id),
 principal_id TEXT NOT NULL, idempotency_key TEXT NOT NULL, payload_jcs TEXT NOT NULL,
 saved_at INTEGER NOT NULL, replayed_at INTEGER, UNIQUE(tenant_id,org_id,principal_id,idempotency_key)
) STRICT;";

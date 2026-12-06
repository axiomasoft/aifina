-- =============================================================================
-- AiFina 2.0 — Control Plane `aifina_cp` (11 Physical Tables + 2 Views)
-- Normative Sources: DDL 01 §1.1, ADR-009, ADR-011, P2.1 §3
-- =============================================================================
-- Ownership: `aifina_cp_owner` (NOLOGIN).
-- Runtime:   `aifina_cp_runtime` (LOGIN NOBYPASSRLS) — explicit column grants
--            ONLY; epoch/authority mutations run through hardened SECURITY DEFINER
--            CAS functions (`SET search_path = pg_catalog`).
-- =============================================================================

CREATE SCHEMA IF NOT EXISTS aifina_cp AUTHORIZATION aifina_cp_owner;
GRANT USAGE ON SCHEMA aifina_cp TO aifina_cp_runtime;

-- 1. L1 Client Account / Holding
CREATE TABLE IF NOT EXISTS aifina_cp.cp_tenant_account (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    owner_identity_id           TEXT COLLATE "C" NOT NULL,
    external_flex_account_uuid  TEXT COLLATE "C" UNIQUE,
    display_name                TEXT             NOT NULL,
    tier_plan                   TEXT COLLATE "C" NOT NULL
        CHECK (tier_plan IN ('START', 'STANDARD', 'PRO', 'HOLDING', 'ENTERPRISE')),
    holding_affinity_hex        TEXT COLLATE "C",
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- 2. PG 19 Data Plane Pod Catalog (Shared Pods & Dedicated DBs)
CREATE TABLE IF NOT EXISTS aifina_cp.cp_pod_catalog (
    pod_id                      TEXT COLLATE "C" PRIMARY KEY,
    tier_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (tier_kind IN ('SHARED_POD', 'DEDICATED_DB')),
    region_code                 TEXT COLLATE "C" NOT NULL DEFAULT 'ru-msk',
    odyssey_rw_endpoint         TEXT COLLATE "C" NOT NULL,
    odyssey_ro_endpoint         TEXT COLLATE "C" NOT NULL,
    direct_pg_migrator_dsn_ref  TEXT COLLATE "C" NOT NULL,
    capacity_max_orgs           INTEGER          NOT NULL CHECK (capacity_max_orgs > 0),
    active_orgs_count           INTEGER          NOT NULL DEFAULT 0 CHECK (active_orgs_count >= 0),
    approx_journal_lines        BIGINT           NOT NULL DEFAULT 0 CHECK (approx_journal_lines >= 0),
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('ONLINE_ACCEPTING', 'ONLINE_DRAINING', 'MAINTENANCE', 'DECOMMISSIONED')),
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- 3. L2 Organization Placement & Fencing Registry (+ view `cp_org_placement`)
CREATE TABLE IF NOT EXISTS aifina_cp.cp_tenant_placement (
    org_id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_account_id           TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE RESTRICT,
    pod_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_pod_catalog (pod_id) ON DELETE RESTRICT,
    db_name                     TEXT COLLATE "C" NOT NULL,
    affinity_bucket             INTEGER          NOT NULL DEFAULT 0 CHECK (affinity_bucket BETWEEN 0 AND 1023),
    quota_rank                  INTEGER          NOT NULL DEFAULT 100 CHECK (quota_rank >= 1),
    placement_epoch             BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    freeze_state                TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (freeze_state IN ('ACTIVE', 'MIGRATING_FENCED', 'EVACUATED', 'ARCHIVED')),
    approx_fin_lines            BIGINT           NOT NULL DEFAULT 0,
    approx_storage_bytes        BIGINT           NOT NULL DEFAULT 0,
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cp_tenant_placement_acct_idx
    ON aifina_cp.cp_tenant_placement (tenant_account_id, quota_rank, org_id);
CREATE INDEX IF NOT EXISTS cp_tenant_placement_pod_idx
    ON aifina_cp.cp_tenant_placement (pod_id, freeze_state);

CREATE OR REPLACE VIEW aifina_cp.cp_org_placement AS
SELECT org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank,
       placement_epoch, freeze_state AS placement_state, approx_fin_lines, approx_storage_bytes, updated_at
FROM aifina_cp.cp_tenant_placement;

-- 4. Online ModeMigration Job Log
CREATE TABLE IF NOT EXISTS aifina_cp.cp_mode_migration_job (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    migration_kind              TEXT COLLATE "C" NOT NULL
        CHECK (migration_kind IN (
            'SHARED_TO_DEDICATED', 'DEDICATED_TO_SHARED',
            'CLOUD_TO_ONPREM', 'ONPREM_TO_CLOUD', 'STANDALONE_TO_CLOUD'
        )),
    source_pod_id               TEXT COLLATE "C" REFERENCES aifina_cp.cp_pod_catalog (pod_id),
    target_pod_id               TEXT COLLATE "C" REFERENCES aifina_cp.cp_pod_catalog (pod_id),
    source_epoch                BIGINT           NOT NULL,
    target_epoch                BIGINT           NOT NULL CHECK (target_epoch = source_epoch + 1),
    snapshot_digest             TEXT COLLATE "C",
    cutoff_wal_lsn              TEXT COLLATE "C",
    cutoff_cdc_seq              BIGINT,
    ledger_dr_cr_verified       BOOLEAN          NOT NULL DEFAULT FALSE,
    state                       TEXT COLLATE "C" NOT NULL
        CHECK (state IN ('SEEDING', 'CDC_CATCHUP', 'WRITE_FENCED_CUTOVER', 'SUCCEEDED', 'ABORTED_ROLLED_BACK')),
    fence_duration_ms           INTEGER          CHECK (fence_duration_ms IS NULL OR fence_duration_ms >= 0),
    started_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    completed_at                TIMESTAMPTZ,
    error_detail                TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS cp_mode_migration_one_active_uq
    ON aifina_cp.cp_mode_migration_job (org_id)
    WHERE state IN ('SEEDING', 'CDC_CATCHUP', 'WRITE_FENCED_CUTOVER');
CREATE INDEX IF NOT EXISTS cp_mode_migration_org_idx
    ON aifina_cp.cp_mode_migration_job (org_id, started_at DESC);

-- 5. L0 Partner Firm
CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_firm (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    owner_identity_id           TEXT COLLATE "C" NOT NULL,
    slug                        TEXT COLLATE "C" NOT NULL UNIQUE,
    brand_name                  TEXT             NOT NULL,
    custom_domain               TEXT COLLATE "C" UNIQUE,
    dtcg_brand_tokens_jcs       TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    wholesale_tariffler_sub_id  TEXT COLLATE "C",
    affinity_bucket             INTEGER          NOT NULL CHECK (affinity_bucket BETWEEN 0 AND 1023),
    staff_epoch                 BIGINT           NOT NULL DEFAULT 1 CHECK (staff_epoch >= 1),
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('ACTIVE', 'SUSPENDED', 'TERMINATED')),
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- 6. L0 Partner Staff
CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_staff (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    identity_id                 TEXT COLLATE "C" NOT NULL,
    conveyor_role               TEXT COLLATE "C" NOT NULL
        CHECK (conveyor_role IN (
            'BANK_OPERATOR', 'PRIMARY_DOCS_OPERATOR', 'PRIMARY_OPERATOR',
            'PAYROLL_SPECIALIST', 'TAX_REVIEWER', 'LEAD_ACCOUNTANT'
        )),
    assignment_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (assignment_epoch >= 1),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'SUSPENDED', 'TERMINATED')),
    revoked_at                  TIMESTAMPTZ,
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    UNIQUE (partner_firm_id, identity_id)
);
CREATE INDEX IF NOT EXISTS cp_partner_staff_active_idx
    ON aifina_cp.cp_partner_staff (partner_firm_id, status, identity_id);

-- 7. Partner Pool Assignment
CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_pool_assignment (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    staff_id                    TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_staff (id) ON DELETE CASCADE,
    pool_code                   TEXT COLLATE "C" NOT NULL,
    client_org_id               TEXT COLLATE "C"
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE CASCADE,
    conveyor_role               TEXT COLLATE "C" NOT NULL
        CHECK (conveyor_role IN (
            'BANK_OPERATOR', 'PRIMARY_DOCS_OPERATOR', 'PRIMARY_OPERATOR',
            'PAYROLL_SPECIALIST', 'TAX_REVIEWER', 'LEAD_ACCOUNTANT'
        )),
    assignment_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (assignment_epoch >= 1),
    engagement_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1),
    is_active                   BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cp_partner_pool_staff_org_idx
    ON aifina_cp.cp_partner_pool_assignment (partner_firm_id, staff_id, is_active, client_org_id);

-- 8. Partner Client Grant (with single ACTIVE grant per org_id)
CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_client_grant (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE RESTRICT,
    tenant_account_id           TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE RESTRICT,
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    workspace_mode              TEXT COLLATE "C" NOT NULL
        CHECK (workspace_mode IN ('COLLABORATIVE', 'DIRECTOR_READONLY', 'OUTSOURCER_ONLY')),
    funding_mode                TEXT COLLATE "C" NOT NULL
        CHECK (funding_mode IN ('direct', 'self_pay')),
    mchd_registry_guid          TEXT COLLATE "C",
    conveyor_pools_json         JSONB            NOT NULL DEFAULT '{}'::jsonb,
    engagement_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1),
    staff_epoch_snapshot        BIGINT           NOT NULL DEFAULT 1,
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('ACTIVE', 'TERMINATED_BY_CLIENT_HANDOVER', 'TERMINATED_BY_PARTNER')),
    handover_grace_until        TIMESTAMPTZ,
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    terminated_at               TIMESTAMPTZ
);
CREATE UNIQUE INDEX IF NOT EXISTS cp_partner_grant_active_org_uq
    ON aifina_cp.cp_partner_client_grant (org_id)
    WHERE (status = 'ACTIVE');
CREATE INDEX IF NOT EXISTS cp_partner_grant_firm_idx
    ON aifina_cp.cp_partner_client_grant (partner_firm_id, status, org_id);

-- 9. Partner Client Radar (0 raw PII)
CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_client_radar (
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE CASCADE,
    org_display_name            TEXT             NOT NULL,
    tax_regime_code             TEXT COLLATE "C" NOT NULL,
    is_archived                 BOOLEAN          NOT NULL DEFAULT FALSE,
    urgency_score               INTEGER          NOT NULL DEFAULT 0,
    source_hlc                  TEXT COLLATE "C" NOT NULL,
    bank_statement_lag_days     INTEGER          NOT NULL DEFAULT 0,
    ens_free_saldo_minor        BIGINT           NOT NULL DEFAULT 0,
    unposted_edo_ocr_count      INTEGER          NOT NULL DEFAULT 0,
    payroll_next_ens_due_on     TEXT COLLATE "C",
    fns_demand_min_workdays     INTEGER,
    usn_20m_threshold_bps       INTEGER          NOT NULL DEFAULT 0,
    preclose_light              TEXT COLLATE "C" NOT NULL DEFAULT 'GREEN'
        CHECK (preclose_light IN ('GREEN', 'YELLOW', 'RED')),
    mtd_uho_count               INTEGER          NOT NULL DEFAULT 0,
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    PRIMARY KEY (partner_firm_id, org_id)
);
CREATE INDEX IF NOT EXISTS cp_partner_radar_board_covering_idx
    ON aifina_cp.cp_partner_client_radar (partner_firm_id, is_archived, urgency_score DESC, org_id);

-- 10. Runtime Authority Crypto Anchor
CREATE TABLE IF NOT EXISTS aifina_cp.cp_runtime_authority_ledger (
    org_id                      TEXT COLLATE "C" PRIMARY KEY
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    pod_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_pod_catalog (pod_id) ON DELETE RESTRICT,
    placement_epoch             BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    active_writer_lineage_id    TEXT COLLATE "C" NOT NULL,
    previous_writer_lineage_id  TEXT COLLATE "C",
    expected_writer_epoch       BIGINT           NOT NULL DEFAULT 1 CHECK (expected_writer_epoch >= 1),
    effect_lease_epoch          BIGINT           NOT NULL DEFAULT 1 CHECK (effect_lease_epoch >= 1),
    high_water_effect_seq       BIGINT           NOT NULL DEFAULT 0 CHECK (high_water_effect_seq >= 0),
    high_water_journal_seq      BIGINT           NOT NULL DEFAULT 0 CHECK (high_water_journal_seq >= 0),
    high_water_doc_number_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    high_water_hlc              TEXT COLLATE "C" NOT NULL,
    fenced_pitr_quarantine      BOOLEAN          NOT NULL DEFAULT FALSE,
    last_dr_promoted_at         TIMESTAMPTZ,
    last_token_issued_at        TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- 11. Account Entitlement (.axlic v1 + view `cp_entitlement_cache`)
CREATE TABLE IF NOT EXISTS aifina_cp.cp_account_entitlement (
    tenant_account_id           TEXT COLLATE "C" PRIMARY KEY
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    last_accepted_envelope_seq  BIGINT           NOT NULL DEFAULT 0 CHECK (last_accepted_envelope_seq >= 0),
    payload_sha256              TEXT COLLATE "C" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    envelope_jcs                TEXT COLLATE "C" NOT NULL,
    ed25519_signature_hex       TEXT COLLATE "C" NOT NULL,
    plane_a_state               TEXT COLLATE "C" NOT NULL
        CHECK (plane_a_state IN (
            'VALID', 'EXPIRING_WARN', 'GRACE', 'LEGACY_STATUTORY_COMPLETION',
            'READ_ONLY_EXPIRED', 'READ_ONLY_OVER_QUOTA', 'ENVELOPE_CONFLICT_QUARANTINE', 'TAMPER_FAIL_CLOSED'
        )),
    paid_through_period         TEXT COLLATE "C" CHECK (paid_through_period IS NULL OR paid_through_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    slot_paid_through_jcs       TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (slot_paid_through_jcs::jsonb IS NOT NULL),
    plane_b_updates_until       TEXT COLLATE "C",
    plane_c_active_slots_json   JSONB            NOT NULL DEFAULT '["app:accounting"]'::jsonb,
    tariffler_policy_epoch      BIGINT           NOT NULL DEFAULT 0 CHECK (tariffler_policy_epoch >= 0),
    max_active_orgs             INTEGER          NOT NULL DEFAULT 1 CHECK (max_active_orgs >= 1),
    max_concurrent_seats        INTEGER          NOT NULL DEFAULT 1 CHECK (max_concurrent_seats >= 1),
    monthly_ai_credits_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (monthly_ai_credits_minor >= 0),
    grace_until                 TIMESTAMPTZ,
    verified_at                 TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE OR REPLACE VIEW aifina_cp.cp_entitlement_cache AS
SELECT p.org_id, e.*
FROM aifina_cp.cp_tenant_placement p
JOIN aifina_cp.cp_account_entitlement e ON e.tenant_account_id = p.tenant_account_id;

-- =============================================================================
-- Ownership & Hardened Column-Scoped Privileges (NO table-wide UPDATE!)
-- =============================================================================
ALTER TABLE aifina_cp.cp_tenant_account           OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_pod_catalog              OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_tenant_placement         OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_mode_migration_job       OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_firm             OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_staff            OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_pool_assignment  OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_client_grant     OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_client_radar     OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_runtime_authority_ledger OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_account_entitlement      OWNER TO aifina_cp_owner;
ALTER VIEW  aifina_cp.cp_org_placement            OWNER TO aifina_cp_owner;
ALTER VIEW  aifina_cp.cp_entitlement_cache        OWNER TO aifina_cp_owner;

REVOKE ALL ON ALL TABLES IN SCHEMA aifina_cp FROM PUBLIC, aifina_cp_runtime;

GRANT SELECT, INSERT ON ALL TABLES IN SCHEMA aifina_cp TO aifina_cp_runtime;
GRANT SELECT ON aifina_cp.cp_org_placement, aifina_cp.cp_entitlement_cache TO aifina_cp_runtime;

-- Explicit permitted column UPDATE grants (never table-wide UPDATE where epochs exist)
GRANT UPDATE (
    owner_identity_id, external_flex_account_uuid, display_name,
    tier_plan, holding_affinity_hex, updated_at
) ON aifina_cp.cp_tenant_account TO aifina_cp_runtime;

GRANT UPDATE (
    odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref,
    capacity_max_orgs, active_orgs_count, approx_journal_lines, status, updated_at
) ON aifina_cp.cp_pod_catalog TO aifina_cp_runtime;

-- Placement routing & fence columns (`pod_id`, `db_name`, `freeze_state`, `placement_epoch`)
-- MUST be mutated exclusively through `aifina_cp.cp_cas_placement(...)` (SECURITY DEFINER CAS).
GRANT UPDATE (
    affinity_bucket, quota_rank,
    approx_fin_lines, approx_storage_bytes, updated_at
) ON aifina_cp.cp_tenant_placement TO aifina_cp_runtime;

GRANT UPDATE (
    snapshot_digest, cutoff_wal_lsn, cutoff_cdc_seq, ledger_dr_cr_verified,
    state, fence_duration_ms, completed_at, error_detail
) ON aifina_cp.cp_mode_migration_job TO aifina_cp_runtime;

GRANT UPDATE (
    owner_identity_id, slug, brand_name, custom_domain, dtcg_brand_tokens_jcs,
    wholesale_tariffler_sub_id, affinity_bucket, status, updated_at
) ON aifina_cp.cp_partner_firm TO aifina_cp_runtime;

GRANT UPDATE (conveyor_role, status, revoked_at)
    ON aifina_cp.cp_partner_staff TO aifina_cp_runtime;

GRANT UPDATE (pool_code, client_org_id, conveyor_role, is_active)
    ON aifina_cp.cp_partner_pool_assignment TO aifina_cp_runtime;

GRANT UPDATE (
    workspace_mode, funding_mode, mchd_registry_guid, conveyor_pools_json,
    status, handover_grace_until, terminated_at
) ON aifina_cp.cp_partner_client_grant TO aifina_cp_runtime;

GRANT UPDATE (
    org_display_name, tax_regime_code, is_archived, urgency_score, source_hlc,
    bank_statement_lag_days, ens_free_saldo_minor, unposted_edo_ocr_count,
    payroll_next_ens_due_on, fns_demand_min_workdays, usn_20m_threshold_bps,
    preclose_light, mtd_uho_count, updated_at
) ON aifina_cp.cp_partner_client_radar TO aifina_cp_runtime;

-- cp_runtime_authority_ledger & cp_account_entitlement have ZERO direct UPDATE/DELETE for runtime!

-- =============================================================================
-- Monotonic Epoch Guards & Hardened SECURITY DEFINER CAS Functions
-- =============================================================================
CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_placement_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.placement_epoch < OLD.placement_epoch THEN
        RAISE EXCEPTION 'ERR_CP_EPOCH_ROLLBACK: placement_epoch cannot decrease (% -> %)',
            OLD.placement_epoch, NEW.placement_epoch USING ERRCODE = '55000';
    END IF;
    IF (NEW.pod_id IS DISTINCT FROM OLD.pod_id
        OR NEW.db_name IS DISTINCT FROM OLD.db_name
        OR NEW.freeze_state IS DISTINCT FROM OLD.freeze_state)
       AND NEW.placement_epoch <= OLD.placement_epoch THEN
        RAISE EXCEPTION 'ERR_CP_PLACEMENT_CAS_REQUIRED: mutating pod_id/db_name/freeze_state requires monotonic placement_epoch increment (% -> %)',
            OLD.placement_epoch, NEW.placement_epoch USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_placement_monotonic() OWNER TO aifina_cp_owner;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_partner_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.staff_epoch < OLD.staff_epoch THEN
        RAISE EXCEPTION 'ERR_CP_EPOCH_ROLLBACK: staff_epoch cannot decrease (% -> %)',
            OLD.staff_epoch, NEW.staff_epoch USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_partner_monotonic() OWNER TO aifina_cp_owner;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_authority_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.placement_epoch < OLD.placement_epoch
       OR NEW.expected_writer_epoch < OLD.expected_writer_epoch
       OR NEW.effect_lease_epoch < OLD.effect_lease_epoch THEN
        RAISE EXCEPTION 'ERR_CP_AUTHORITY_ROLLBACK: authority epochs are strictly monotonic'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_authority_monotonic() OWNER TO aifina_cp_owner;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.last_accepted_envelope_seq < OLD.last_accepted_envelope_seq THEN
        RAISE EXCEPTION 'ERR_CP_ENTITLEMENT_ROLLBACK: last_accepted_envelope_seq cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic() OWNER TO aifina_cp_owner;

DROP TRIGGER IF EXISTS trg_cp_placement_monotonic ON aifina_cp.cp_tenant_placement;
CREATE TRIGGER trg_cp_placement_monotonic
    BEFORE UPDATE ON aifina_cp.cp_tenant_placement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_placement_monotonic();

DROP TRIGGER IF EXISTS trg_cp_partner_monotonic ON aifina_cp.cp_partner_firm;
CREATE TRIGGER trg_cp_partner_monotonic
    BEFORE UPDATE ON aifina_cp.cp_partner_firm
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_partner_monotonic();

DROP TRIGGER IF EXISTS trg_cp_authority_monotonic ON aifina_cp.cp_runtime_authority_ledger;
CREATE TRIGGER trg_cp_authority_monotonic
    BEFORE UPDATE ON aifina_cp.cp_runtime_authority_ledger
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_authority_monotonic();

DROP TRIGGER IF EXISTS trg_cp_entitlement_monotonic ON aifina_cp.cp_account_entitlement;
CREATE TRIGGER trg_cp_entitlement_monotonic
    BEFORE UPDATE ON aifina_cp.cp_account_entitlement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic();

CREATE OR REPLACE FUNCTION aifina_cp.cp_cas_placement(
    p_org_id            TEXT,
    p_expected_epoch    BIGINT,
    p_new_pod_id        TEXT,
    p_new_db_name       TEXT,
    p_new_freeze_state  TEXT DEFAULT 'ACTIVE'
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_epoch BIGINT;
BEGIN
    UPDATE aifina_cp.cp_tenant_placement
    SET pod_id          = p_new_pod_id,
        db_name         = p_new_db_name,
        placement_epoch = p_expected_epoch + 1,
        freeze_state    = p_new_freeze_state,
        updated_at      = now()
    WHERE org_id = p_org_id
      AND placement_epoch = p_expected_epoch
    RETURNING placement_epoch INTO v_next_epoch;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: placement CAS failed for org % at expected epoch %',
            p_org_id, p_expected_epoch USING ERRCODE = '40001';
    END IF;
    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_partner_staff_epoch(
    p_partner_firm_id TEXT,
    p_expected_epoch  BIGINT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_epoch BIGINT;
BEGIN
    UPDATE aifina_cp.cp_partner_firm
    SET staff_epoch = p_expected_epoch + 1,
        updated_at  = now()
    WHERE id = p_partner_firm_id
      AND staff_epoch = p_expected_epoch
    RETURNING staff_epoch INTO v_next_epoch;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: staff_epoch CAS failed for firm % at expected epoch %',
            p_partner_firm_id, p_expected_epoch USING ERRCODE = '40001';
    END IF;
    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_writer_epoch(
    p_org_id                    TEXT,
    p_expected_placement_epoch  BIGINT,
    p_expected_writer_epoch     BIGINT,
    p_new_lineage_id            TEXT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_writer BIGINT;
BEGIN
    UPDATE aifina_cp.cp_runtime_authority_ledger
    SET previous_writer_lineage_id = active_writer_lineage_id,
        active_writer_lineage_id   = p_new_lineage_id,
        expected_writer_epoch      = p_expected_writer_epoch + 1,
        last_token_issued_at       = now(),
        updated_at                 = now()
    WHERE org_id = p_org_id
      AND placement_epoch = p_expected_placement_epoch
      AND expected_writer_epoch = p_expected_writer_epoch
      AND fenced_pitr_quarantine = FALSE
    RETURNING expected_writer_epoch INTO v_next_writer;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_WRITER_EPOCH_CAS: authority CAS failed for org %', p_org_id
            USING ERRCODE = '55000';
    END IF;
    RETURN v_next_writer;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_writer_epoch(TEXT, BIGINT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_writer_epoch(TEXT, BIGINT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_writer_epoch(TEXT, BIGINT, BIGINT, TEXT) TO aifina_cp_runtime;

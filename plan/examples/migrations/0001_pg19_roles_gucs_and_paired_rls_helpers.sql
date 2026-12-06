-- =============================================================================
-- AiFina 2.0 — Reference Migration 0001 (`aifina-store-pg`, sqlx 0.9, PG 19.0)
-- Cluster Roles, Guard Role (`axioma_ledger_guard`), Schemas (`ext`, `axioma`),
-- 1-RTT 8-GUC Accessors, Write-Admission Guard & Paired FORCE RLS Installer
-- Normative Sources: ADR-004, ADR-008..010, ADR-012, DDL 00 (§3–§4), specs/v2/01
-- =============================================================================
-- Execution Mode: Direct TCP :5432 under cluster bootstrap / migration coordinator
-- (bypasses Odyssey). Runtime/Worker pools NEVER connect as table owner or superuser.
-- =============================================================================

BEGIN;

-- -----------------------------------------------------------------------------
-- 1. PostgreSQL 19.0 Cluster Roles (Strict Ownership, Guard & Execution Split)
-- -----------------------------------------------------------------------------
DO $$
BEGIN
    -- 1.1 Schema & table owners (NOLOGIN: direct network connections impossible)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_owner') THEN
        CREATE ROLE aifina_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_cp_owner') THEN
        CREATE ROLE aifina_cp_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.2 Runtime RLS target role alias (consumed by crates/aifina-authz & crates/aifina-store-pg)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        CREATE ROLE axioma_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.3 Accounting & Statutory Invariant Guard Role (ADR-009, OPUS-Z1-03):
    -- Owns SECURITY DEFINER invariant triggers (I1 dual-balance, I3 storno ceiling,
    -- period lock, open-item delta & 152-FZ/402-FZ hold guards). Bound by paired
    -- `axg_guard_tenant` (RESTRICTIVE) + `axg_guard_scope` (PERMISSIVE FOR ALL) so
    -- cross-direction / sensitive legs within the active `org_id` are visible to
    -- triggers while cross-tenant access remains physically impossible (`NOBYPASSRLS`).
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_ledger_guard') THEN
        CREATE ROLE axioma_ledger_guard NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.4 Data Plane Migration Coordinator (Direct TCP :5432, DDL & PG 19 REPACK CONCURRENTLY)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        CREATE ROLE aifina_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.5 Data Plane OLTP Runtime (Yandex Odyssey 1.3+ transaction pool, NOBYPASSRLS)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_runtime') THEN
        CREATE ROLE aifina_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.6 Data Plane Batch Worker (Bank statements, marketplace reports, MonthCloseDAG, NOBYPASSRLS)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_worker') THEN
        CREATE ROLE aifina_worker LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.7 HA Streaming WAL & Standby Replicator (PG 19 WAIT FOR LSN support)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_replicator') THEN
        CREATE ROLE aifina_replicator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE REPLICATION NOBYPASSRLS;
    END IF;
END
$$;

GRANT aifina_owner        TO aifina_migrator;
GRANT axioma_ledger_guard TO aifina_migrator;
GRANT axioma_app          TO aifina_runtime;
GRANT axioma_app          TO aifina_worker;

-- Migration coordinator guardrails
ALTER ROLE aifina_migrator SET TimeZone = 'UTC';
ALTER ROLE aifina_migrator SET lock_timeout = '5s';
ALTER ROLE aifina_migrator SET statement_timeout = '300s';

-- Noisy Neighbor Shield: OLTP runtime & Batch worker pools (ADR-010 §3)
ALTER ROLE aifina_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_runtime SET jit = 'off';
ALTER ROLE aifina_runtime SET statement_timeout = '5s';
ALTER ROLE aifina_runtime SET idle_in_transaction_session_timeout = '10s';
ALTER ROLE aifina_runtime SET lock_timeout = '2s';
ALTER ROLE aifina_runtime SET temp_file_limit = '256MB';
ALTER ROLE aifina_runtime SET search_path = public, axioma, ext;

ALTER ROLE aifina_worker SET TimeZone = 'UTC';
ALTER ROLE aifina_worker SET jit = 'off';
ALTER ROLE aifina_worker SET statement_timeout = '30s';
ALTER ROLE aifina_worker SET idle_in_transaction_session_timeout = '15s';
ALTER ROLE aifina_worker SET lock_timeout = '2s';
ALTER ROLE aifina_worker SET temp_file_limit = '512MB';
ALTER ROLE aifina_worker SET search_path = public, axioma, ext;

DO $$
BEGIN
    IF current_setting('server_version_num')::INTEGER >= 170000 THEN
        EXECUTE 'ALTER ROLE aifina_runtime SET transaction_timeout = ''15s''';
        EXECUTE 'ALTER ROLE aifina_worker  SET transaction_timeout = ''120s''';
    END IF;
END
$$;

-- -----------------------------------------------------------------------------
-- 2. Isolated Schemas (ext & axioma) and Extensions (btree_gist, pg_trgm)
-- -----------------------------------------------------------------------------
CREATE SCHEMA IF NOT EXISTS ext    AUTHORIZATION aifina_owner;
CREATE SCHEMA IF NOT EXISTS axioma AUTHORIZATION aifina_owner;

CREATE EXTENSION IF NOT EXISTS btree_gist WITH SCHEMA ext;
CREATE EXTENSION IF NOT EXISTS pg_trgm    WITH SCHEMA ext;

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;
GRANT USAGE ON SCHEMA ext    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;
GRANT USAGE ON SCHEMA axioma TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;
GRANT CREATE ON SCHEMA public TO aifina_owner, aifina_migrator;
GRANT CREATE ON SCHEMA axioma TO aifina_owner, axioma_ledger_guard, aifina_migrator;

-- -----------------------------------------------------------------------------
-- 3. 1-RTT 8-GUC Transaction Prologue Readers (STABLE PARALLEL SAFE -> InitPlan)
-- -----------------------------------------------------------------------------
-- Every `aifina-store-pg` `TenantTx` (`sqlx 0.9`) executes as its first statement inside BEGIN ... COMMIT:
--   SET LOCAL statement_timeout = '15000ms';
--   SELECT
--     set_config('axioma.tenant_id',             $1, true),
--     set_config('axioma.org_id',                $2, true),
--     set_config('axioma.actor_id',              $3, true),
--     set_config('axioma.active_persona',        $4, true),
--     set_config('axioma.visible_direction_ids', $5, true),
--     set_config('axioma.read_sensitive',        $6, true),
--     set_config('axioma.sandbox',               $7, true),
--     set_config('axioma.placement_epoch',       $8, true),
--     CASE WHEN $9::boolean THEN pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0)) END;
--
-- System worker convention (MonthCloseDAG, outbox, statement reconcile):
--   actor_id = 'sys:<worker_name>', active_persona = 'system_worker',
--   visible_direction_ids = '*', read_sensitive = 'true', sandbox = 'false'
--   (for delegated user jobs `run_as`, PDP re-evaluates the principal's current
--    active grants + pool assignment epoch immediately before setting GUCs).
--
-- Wrapping calls as uncorrelated scalar subqueries `(SELECT axioma.current_org_id())`
-- and `(SELECT axioma.visible_direction_ids())` inside RLS policies forces the
-- PostgreSQL planner to evaluate each GUC once per query via InitPlan instead of
-- once per scanned tuple (without unsafe LEAKPROOF claims under NOSUPERUSER).
-- -----------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION axioma.current_tenant_id()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.tenant_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_org_id()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_actor_id()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.actor_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_active_persona()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.active_persona', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.visible_direction_ids()
RETURNS TEXT[]
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT COALESCE(
        ARRAY(
            SELECT btrim(tok) COLLATE "C"
            FROM unnest(string_to_array(COALESCE(current_setting('axioma.visible_direction_ids', true), ''), ',')) AS tok
            WHERE btrim(tok) <> ''
        ),
        ARRAY[]::TEXT[]
    );
$$;

CREATE OR REPLACE FUNCTION axioma.scope_all_directions()
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT ('*' COLLATE "C") = ANY(axioma.visible_direction_ids());
$$;

CREATE OR REPLACE FUNCTION axioma.direction_allowed(p_direction_id TEXT)
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN p_direction_id IS NULL THEN TRUE
        WHEN axioma.scope_all_directions() THEN TRUE
        ELSE (p_direction_id COLLATE "C") = ANY(axioma.visible_direction_ids())
    END;
$$;

CREATE OR REPLACE FUNCTION axioma.can_read_sensitive()
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT COALESCE(NULLIF(btrim(current_setting('axioma.read_sensitive', true)), ''), 'false') = 'true';
$$;

CREATE OR REPLACE FUNCTION axioma.is_sandbox()
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT COALESCE(NULLIF(btrim(current_setting('axioma.sandbox', true)), ''), 'false') = 'true';
$$;

CREATE OR REPLACE FUNCTION axioma.current_placement_epoch()
RETURNS BIGINT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN COALESCE(NULLIF(btrim(current_setting('axioma.placement_epoch', true)), ''), '0') ~ '^[0-9]{1,18}$'
            THEN COALESCE(NULLIF(btrim(current_setting('axioma.placement_epoch', true)), ''), '0')::BIGINT
        ELSE 0::BIGINT
    END;
$$;

-- Pure SQL IMMUTABLE ISO-8601 calendar validator ('YYYY-MM-DD') usable in CHECK constraints
CREATE OR REPLACE FUNCTION axioma.is_valid_iso_date(p_val TEXT)
RETURNS BOOLEAN
LANGUAGE sql
IMMUTABLE STRICT PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN p_val !~ '^[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])$' THEN FALSE
        ELSE (
            WITH parts AS (
                SELECT
                    substring(p_val, 1, 4)::INTEGER AS y,
                    substring(p_val, 6, 2)::INTEGER AS m,
                    substring(p_val, 9, 2)::INTEGER AS d
            )
            SELECT CASE
                WHEN y < 1900 OR y > 2999 THEN FALSE
                WHEN m IN (4, 6, 9, 11) AND d > 30 THEN FALSE
                WHEN m = 2 AND d > CASE
                    WHEN (y % 4 = 0 AND y % 100 <> 0) OR (y % 400 = 0) THEN 29
                    ELSE 28
                END THEN FALSE
                ELSE TRUE
            END
            FROM parts
        )
    END;
$$;

-- Pure SQL IMMUTABLE ISO-8601 date parser ('YYYY-MM-DD' -> DATE; NULL -> NULL via STRICT)
-- Required for GiST EXCLUDE index expressions (`text::date` is STABLE in PostgreSQL due to DateStyle).
CREATE OR REPLACE FUNCTION axioma.parse_iso_date(p_val TEXT)
RETURNS DATE
LANGUAGE sql
IMMUTABLE STRICT PARALLEL SAFE
AS $$
    SELECT make_date(
        substring(p_val, 1, 4)::INTEGER,
        substring(p_val, 6, 2)::INTEGER,
        substring(p_val, 9, 2)::INTEGER
    );
$$;

-- SDK compatibility aliases in schema `public` (DDL 00 §3.2)
CREATE OR REPLACE FUNCTION public.app_tenant_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_tenant_id(); $$;

CREATE OR REPLACE FUNCTION public.app_org_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_org_id(); $$;

CREATE OR REPLACE FUNCTION public.app_actor_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_actor_id(); $$;

CREATE OR REPLACE FUNCTION public.app_active_persona()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_active_persona(); $$;

CREATE OR REPLACE FUNCTION public.app_direction_allowed(p_direction_id TEXT)
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.direction_allowed(p_direction_id); $$;

CREATE OR REPLACE FUNCTION public.app_can_read_sensitive()
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.can_read_sensitive(); $$;

CREATE OR REPLACE FUNCTION public.app_is_sandbox()
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.is_sandbox(); $$;

CREATE OR REPLACE FUNCTION public.app_placement_epoch()
RETURNS BIGINT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_placement_epoch(); $$;

ALTER FUNCTION axioma.current_tenant_id()          OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_org_id()             OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_actor_id()           OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_active_persona()     OWNER TO aifina_owner;
ALTER FUNCTION axioma.visible_direction_ids()      OWNER TO aifina_owner;
ALTER FUNCTION axioma.scope_all_directions()       OWNER TO aifina_owner;
ALTER FUNCTION axioma.direction_allowed(TEXT)      OWNER TO aifina_owner;
ALTER FUNCTION axioma.can_read_sensitive()         OWNER TO aifina_owner;
ALTER FUNCTION axioma.is_sandbox()                 OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_placement_epoch()    OWNER TO aifina_owner;
ALTER FUNCTION axioma.is_valid_iso_date(TEXT)      OWNER TO aifina_owner;
ALTER FUNCTION axioma.parse_iso_date(TEXT)         OWNER TO aifina_owner;

ALTER FUNCTION public.app_tenant_id()              OWNER TO aifina_owner;
ALTER FUNCTION public.app_org_id()                 OWNER TO aifina_owner;
ALTER FUNCTION public.app_actor_id()               OWNER TO aifina_owner;
ALTER FUNCTION public.app_active_persona()         OWNER TO aifina_owner;
ALTER FUNCTION public.app_direction_allowed(TEXT)  OWNER TO aifina_owner;
ALTER FUNCTION public.app_can_read_sensitive()     OWNER TO aifina_owner;
ALTER FUNCTION public.app_is_sandbox()             OWNER TO aifina_owner;
ALTER FUNCTION public.app_placement_epoch()        OWNER TO aifina_owner;

-- -----------------------------------------------------------------------------
-- 4. Paired RESTRICTIVE + PERMISSIVE FORCE RLS Installer (Premortem K4 Guard)
-- -----------------------------------------------------------------------------
-- Boolean evaluation in PostgreSQL RLS:
--   VISIBLE = (P_1 OR ... OR P_m) AND (R_1 AND ... AND R_k)
-- `install_paired_force_rls` atomically installs:
--   - `axg_tenant` (RESTRICTIVE) + `axg_scope_{select,insert,update,delete}` (PERMISSIVE)
--     for `axioma_app` (enforcing org_id, InitPlan direction scope, vertical
--     `is_sensitive` symmetry on SELECT/INSERT/UPDATE, auditor read-only guard,
--     and `axioma.is_sandbox()` write rejection on production tables);
--   - `axg_guard_tenant` (RESTRICTIVE FOR ALL) + `axg_guard_scope` (PERMISSIVE FOR ALL)
--     for `axioma_ledger_guard` (`FOR ALL` is mandatory in PostgreSQL so `SELECT ... FOR SHARE`
--     and `ON CONFLICT DO UPDATE` inside SECURITY DEFINER triggers never fail-open or return 0 rows).
-- -----------------------------------------------------------------------------

CREATE OR REPLACE PROCEDURE axioma.install_paired_force_rls(
    p_schema_name       TEXT,
    p_table_name        TEXT,
    p_org_column        TEXT    DEFAULT 'org_id',
    p_direction_column  TEXT    DEFAULT NULL,
    p_sensitive_column  TEXT    DEFAULT NULL,
    p_worm_append_only  BOOLEAN DEFAULT FALSE,
    p_allow_delete      BOOLEAN DEFAULT FALSE,
    p_allow_in_sandbox  BOOLEAN DEFAULT FALSE
)
LANGUAGE plpgsql
AS $$
DECLARE
    v_fqn               TEXT := format('%I.%I', p_schema_name, p_table_name);
    v_org_col           TEXT := format('%I', p_org_column);
    v_dir_predicate     TEXT := 'TRUE';
    v_sens_predicate    TEXT := 'TRUE';
    v_sandbox_write_ok  TEXT := 'NOT (SELECT axioma.is_sandbox())';
    v_select_using      TEXT;
    v_insert_check      TEXT;
    v_update_using      TEXT;
    v_update_check      TEXT;
    v_delete_using      TEXT;
BEGIN
    IF p_direction_column IS NOT NULL THEN
        v_dir_predicate := format(
            '(%I IS NULL OR (SELECT axioma.scope_all_directions()) OR %I = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))',
            p_direction_column, p_direction_column
        );
    END IF;

    IF p_sensitive_column IS NOT NULL THEN
        v_sens_predicate := format('(NOT %I OR (SELECT axioma.can_read_sensitive()))', p_sensitive_column);
    END IF;

    IF p_allow_in_sandbox THEN
        v_sandbox_write_ok := 'TRUE';
    END IF;

    -- 1. Enforce non-runtime ownership and privilege surface
    EXECUTE format('ALTER TABLE %s OWNER TO aifina_owner', v_fqn);
    EXECUTE format('REVOKE ALL ON TABLE %s FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker', v_fqn);

    IF p_worm_append_only THEN
        EXECUTE format('GRANT SELECT, INSERT ON TABLE %s TO axioma_app', v_fqn);
        EXECUTE format('GRANT SELECT ON TABLE %s TO axioma_ledger_guard', v_fqn);
    ELSE
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE %s TO axioma_app', v_fqn);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE ON TABLE %s TO axioma_ledger_guard', v_fqn);
    END IF;

    -- 2. Enable and FORCE Row-Level Security even for table-affiliated roles
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', v_fqn);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', v_fqn);

    -- 3. Clean up legacy/bootstrap policies idempotently
    EXECUTE format('DROP POLICY IF EXISTS bootstrap_scope_all ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS tenant_scope        ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_tenant          ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_select    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_insert    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_update    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_delete    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_guard_tenant    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_guard_scope     ON %s', v_fqn);

    -- 4. Application RESTRICTIVE + PERMISSIVE policies (`axioma_app`)
    EXECUTE format(
        'CREATE POLICY axg_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_app '
        'USING (%s = (SELECT axioma.current_org_id())) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col, v_org_col
    );

    v_select_using := format(
        '(SELECT axioma.current_actor_id()) IS NOT NULL AND %s AND %s',
        v_dir_predicate, v_sens_predicate
    );

    v_insert_check := format(
        '(SELECT axioma.current_actor_id()) IS NOT NULL '
        'AND COALESCE((SELECT axioma.current_active_persona()), '''') <> ''external_auditor'' '
        'AND %s AND %s AND %s',
        v_sandbox_write_ok, v_dir_predicate, v_sens_predicate
    );

    IF p_worm_append_only THEN
        v_update_using := 'FALSE';
        v_update_check := 'FALSE';
        v_delete_using := 'FALSE';
    ELSE
        v_update_using := format(
            '(SELECT axioma.current_actor_id()) IS NOT NULL '
            'AND COALESCE((SELECT axioma.current_active_persona()), '''') <> ''external_auditor'' '
            'AND %s AND %s AND %s',
            v_sandbox_write_ok, v_dir_predicate, v_sens_predicate
        );
        v_update_check := format(
            '%s = (SELECT axioma.current_org_id()) AND %s AND %s AND %s',
            v_org_col, v_sandbox_write_ok, v_dir_predicate, v_sens_predicate
        );
        IF p_allow_delete THEN
            v_delete_using := v_update_using;
        ELSE
            v_delete_using := 'FALSE';
        END IF;
    END IF;

    EXECUTE format(
        'CREATE POLICY axg_scope_select ON %s AS PERMISSIVE FOR SELECT TO axioma_app USING (%s)',
        v_fqn, v_select_using
    );
    EXECUTE format(
        'CREATE POLICY axg_scope_insert ON %s AS PERMISSIVE FOR INSERT TO axioma_app WITH CHECK (%s)',
        v_fqn, v_insert_check
    );
    EXECUTE format(
        'CREATE POLICY axg_scope_update ON %s AS PERMISSIVE FOR UPDATE TO axioma_app USING (%s) WITH CHECK (%s)',
        v_fqn, v_update_using, v_update_check
    );
    EXECUTE format(
        'CREATE POLICY axg_scope_delete ON %s AS PERMISSIVE FOR DELETE TO axioma_app USING (%s)',
        v_fqn, v_delete_using
    );

    -- 5. Paired Invariant Guard policies (`axioma_ledger_guard`):
    -- Strictly locked to `axioma.current_org_id()`, bypassing only direction/sensitivity filters.
    EXECUTE format(
        'CREATE POLICY axg_guard_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_ledger_guard '
        'USING (%s = (SELECT axioma.current_org_id())) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col, v_org_col
    );
    EXECUTE format(
        'CREATE POLICY axg_guard_scope ON %s AS PERMISSIVE FOR ALL TO axioma_ledger_guard '
        'USING ((SELECT axioma.current_org_id()) IS NOT NULL) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col
    );
END;
$$;

ALTER PROCEDURE axioma.install_paired_force_rls(TEXT, TEXT, TEXT, TEXT, TEXT, BOOLEAN, BOOLEAN, BOOLEAN)
    OWNER TO aifina_owner;

-- -----------------------------------------------------------------------------
-- 5. Baseline Root & Reference Tables + Unified Write-Admission Helper
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.ref_currency (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    code                    TEXT COLLATE "C" NOT NULL UNIQUE CHECK (length(code) = 3),
    numeric_code            TEXT COLLATE "C" NOT NULL CHECK (length(numeric_code) = 3),
    minor_exponent          BIGINT           NOT NULL CHECK (minor_exponent BETWEEN 0 AND 4),
    rounding_mode_amount    TEXT COLLATE "C" NOT NULL
        CHECK (rounding_mode_amount IN ('HALF_UP', 'HALF_EVEN', 'FLOOR', 'CEIL', 'WHOLE_UNIT_HALF_UP')),
    rounding_mode_price     TEXT COLLATE "C" NOT NULL
        CHECK (rounding_mode_price IN ('HALF_UP', 'HALF_EVEN', 'FLOOR', 'CEIL', 'WHOLE_UNIT_HALF_UP')),
    created_at              BIGINT           NOT NULL
);
ALTER TABLE public.ref_currency OWNER TO aifina_owner;
GRANT SELECT ON public.ref_currency TO axioma_app, axioma_ledger_guard;

CREATE TABLE IF NOT EXISTS public.core_organization (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at              BIGINT           NOT NULL,
    name                    TEXT             NOT NULL,
    country_jurisdiction_id TEXT COLLATE "C" NOT NULL,
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    self_party_id           TEXT COLLATE "C",
    org_kind                TEXT COLLATE "C" NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT COLLATE "C",
    placement_epoch         BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    write_fence_state       TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (write_fence_state IN ('ACTIVE', 'DRAINING_FREEZE', 'MOVED_READ_ONLY', 'ARCHIVED_READ_ONLY')),
    settings                TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (settings::jsonb IS NOT NULL),
    period_locked_until     BIGINT,
    deleted_at              BIGINT,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
);

-- Root organization uses `id` as its tenant key under paired FORCE RLS
CALL axioma.install_paired_force_rls('public', 'core_organization', 'id', NULL, NULL, FALSE, FALSE, FALSE);

-- Guard monotonic `placement_epoch` & prevent unilateral rollback of `period_locked_until`
CREATE OR REPLACE FUNCTION axioma.fn_guard_core_organization_invariants()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.placement_epoch < OLD.placement_epoch THEN
        RAISE EXCEPTION 'ERR_PLACEMENT_EPOCH_ROLLBACK: cannot decrease placement_epoch (% -> %)',
            OLD.placement_epoch, NEW.placement_epoch
            USING ERRCODE = '55000';
    END IF;

    IF OLD.period_locked_until IS NOT NULL
       AND (NEW.period_locked_until IS NULL OR NEW.period_locked_until < OLD.period_locked_until) THEN
        RAISE EXCEPTION 'ERR_PERIOD_LOCK_WATERMARK_ROLLBACK: period_locked_until is monotonic; use fin_period_lock DualControl reopen'
            USING ERRCODE = '55000';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_core_organization_invariants() OWNER TO aifina_owner;

CREATE TRIGGER trg_core_organization_invariants
    BEFORE UPDATE ON public.core_organization
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_core_organization_invariants();

-- Unified DB-level write admission check (verifies write fence + placement_epoch fence)
CREATE OR REPLACE FUNCTION axioma.assert_write_admission(p_org_id TEXT)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_state         TEXT;
    v_org_epoch     BIGINT;
    v_guc_epoch     BIGINT := axioma.current_placement_epoch();
BEGIN
    IF axioma.is_sandbox() THEN
        RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session'
            USING ERRCODE = '42501';
    END IF;

    SELECT write_fence_state, placement_epoch
    INTO v_state, v_org_epoch
    FROM public.core_organization
    WHERE id = p_org_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_NOT_FOUND_OR_TENANT_MISMATCH: org %', p_org_id
            USING ERRCODE = '42501';
    END IF;

    IF v_state <> 'ACTIVE' THEN
        RAISE EXCEPTION 'ERR_WRITE_FENCE_CLOSED: org % write_fence_state is %', p_org_id, v_state
            USING ERRCODE = '55000';
    END IF;

    IF v_guc_epoch > 0 AND v_guc_epoch <> v_org_epoch THEN
        RAISE EXCEPTION 'ERR_PLACEMENT_EPOCH_STALE: session epoch % <> org epoch %', v_guc_epoch, v_org_epoch
            USING ERRCODE = '55000';
    END IF;
END;
$$;
ALTER FUNCTION axioma.assert_write_admission(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.assert_write_admission(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

COMMIT;

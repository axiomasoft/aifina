-- =============================================================================
-- AiFina 2.0 — Migration 0002 (`infra/pg19/migrations/`)
-- 8-GUC `STABLE PARALLEL SAFE` InitPlan Helpers, ISO Date Helpers, WORM &
-- Temporal Supersede Guards, 8-Parameter Paired `FORCE RLS` Installer, and
-- `axioma.assert_write_admission`.
-- Normative Sources: DDL 00 (§3.2, §4, §5.3-5.4), ADR-010, P2.2 §3.1, Material #23
-- =============================================================================
-- Execution Mode: Direct TCP :5432 under migration coordinator (`aifina_migrator` /
-- `aifina_owner`). Strictly idempotent; 0 session-level SET; 0 hardcoded passwords.
-- =============================================================================

BEGIN;

-- -----------------------------------------------------------------------------
-- 1. 8-GUC Transaction-Local Accessors (`STABLE PARALLEL SAFE` -> PG 19 InitPlan)
-- -----------------------------------------------------------------------------
-- Ordered `axioma.*` GUCs set via 1-RTT `set_config(..., true)` in `TenantTx`:
--   $1 axioma.tenant_id
--   $2 axioma.org_id
--   $3 axioma.actor_id
--   $4 axioma.active_persona
--   $5 axioma.visible_direction_ids
--   $6 axioma.read_sensitive
--   $7 axioma.sandbox
--   $8 axioma.placement_epoch
-- `NULLIF(current_setting(..., true), '') COLLATE "C"` normalizes BOTH unset and
-- reset empty-string custom GUCs to NULL -> 100% fail-closed (`UNKNOWN -> FALSE`).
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

-- Empty or unset `axioma.visible_direction_ids` yields `ARRAY[]::TEXT[]` and NEVER expands to `*`.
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

-- Driven strictly by boolean GUC `axioma.read_sensitive` (0 hardcoded persona names).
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

-- Pure SQL IMMUTABLE ISO-8601 calendar date validator ('YYYY-MM-DD') for CHECK constraints (`T09`).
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

-- Pure SQL IMMUTABLE ISO-8601 date parser for GiST EXCLUDE index expressions (`T11`).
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

-- SDK compatibility aliases in schema `public` (`DDL 00 §3.2`).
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
-- 2. WORM Append-Only & Bitemporal Supersede-Only Trigger Guards (`DDL 00 §5.3-5.4`)
-- -----------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION axioma.fn_worm_append_only_guard()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: % on append-only table %.% is strictly prohibited (402-FZ / INV-FIN-01)',
        TG_OP, TG_TABLE_SCHEMA, TG_TABLE_NAME
        USING ERRCODE = '55000';
END;
$$;
ALTER FUNCTION axioma.fn_worm_append_only_guard() OWNER TO aifina_owner;
GRANT EXECUTE ON FUNCTION axioma.fn_worm_append_only_guard()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.fn_enforce_temporal_supersede_only()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_old_stripped JSONB := (to_jsonb(OLD) - 'superseded_by_id') - 'superseded_at';
    v_new_stripped JSONB := (to_jsonb(NEW) - 'superseded_by_id') - 'superseded_at';
BEGIN
    IF OLD.superseded_by_id IS NOT NULL
       OR NEW.superseded_by_id IS NULL
       OR NEW.superseded_at IS NULL
       OR v_old_stripped IS DISTINCT FROM v_new_stripped THEN
        RAISE EXCEPTION 'ERR_TEMPORAL_UPDATE_FORBIDDEN: only NULL -> (superseded_by_id, superseded_at) transition is allowed on %.%',
            TG_TABLE_SCHEMA, TG_TABLE_NAME
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_temporal_supersede_only() OWNER TO aifina_owner;
GRANT EXECUTE ON FUNCTION axioma.fn_enforce_temporal_supersede_only()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.fn_guard_shared_global_row_immutable()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF OLD.org_id IS NULL THEN
        RAISE EXCEPTION 'ERR_SHARED_GLOBAL_ROW_IMMUTABLE: % on global shared row (org_id IS NULL) in %.% is prohibited',
            TG_OP, TG_TABLE_SCHEMA, TG_TABLE_NAME
            USING ERRCODE = '42501';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_shared_global_row_immutable() OWNER TO aifina_owner;
GRANT EXECUTE ON FUNCTION axioma.fn_guard_shared_global_row_immutable()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

-- T12 End-of-Batch Dual-Balance (`I1a + I1b`) & Post-Seal Append Guard (`fin_entry_seal`)
CREATE OR REPLACE FUNCTION axioma.fn_enforce_journal_entry_dual_balance()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_entry             RECORD;
    v_line_count        BIGINT;
    v_missing_av        BIGINT;
    v_book_mismatch     BIGINT;
    v_synthetic_count   BIGINT;
    v_sens_true_count   BIGINT;
    v_sens_false_count  BIGINT;
    v_bal_dr            NUMERIC;
    v_bal_cr            NUMERIC;
    v_off_dr            NUMERIC;
    v_off_cr            NUMERIC;
BEGIN
    SELECT id, book_code
    INTO v_entry
    FROM public.fin_journal_entry
    WHERE org_id = NEW.org_id AND id = NEW.entry_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_LEDGER_ENTRY_MISSING: seal target % not found in fin_journal_entry',
            NEW.entry_id
            USING ERRCODE = '23514';
    END IF;

    SELECT
        COUNT(*),
        COUNT(*) FILTER (WHERE av.id IS NULL),
        COUNT(*) FILTER (WHERE l.book_code <> v_entry.book_code),
        COUNT(*) FILTER (WHERE av.id IS NOT NULL AND NOT av.is_postable),
        COUNT(*) FILTER (WHERE l.is_sensitive_entry),
        COUNT(*) FILTER (WHERE NOT l.is_sensitive_entry),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'credit'), 0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'credit'), 0)
    INTO
        v_line_count, v_missing_av, v_book_mismatch, v_synthetic_count,
        v_sens_true_count, v_sens_false_count,
        v_bal_dr, v_bal_cr, v_off_dr, v_off_cr
    FROM public.fin_journal_line l
    LEFT JOIN public.fin_account_version av
      ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = NEW.org_id
      AND l.entry_id = NEW.entry_id;

    IF v_line_count < 2 THEN
        RAISE EXCEPTION 'ERR_LEDGER_MIN_LINES: entry % has % lines (minimum 2 required)',
            NEW.entry_id, v_line_count
            USING ERRCODE = '23514';
    END IF;

    IF v_missing_av > 0 THEN
        RAISE EXCEPTION 'ERR_ACCOUNT_VERSION_MISSING: entry % references missing fin_account_version',
            NEW.entry_id
            USING ERRCODE = '23514';
    END IF;

    IF v_book_mismatch > 0 THEN
        RAISE EXCEPTION 'ERR_LEDGER_BOOK_MISMATCH: entry % contains lines from another book_code',
            NEW.entry_id
            USING ERRCODE = '23514';
    END IF;

    IF v_synthetic_count > 0 THEN
        RAISE EXCEPTION 'SYNTHETIC_ACCOUNT_POSTING: entry % posts to non-postable account',
            NEW.entry_id
            USING ERRCODE = '23514';
    END IF;

    IF v_sens_true_count > 0 AND v_sens_false_count > 0 THEN
        RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY: entry % mixes sensitive and non-sensitive legs',
            NEW.entry_id
            USING ERRCODE = '23514';
    END IF;

    IF v_bal_dr <> v_bal_cr THEN
        RAISE EXCEPTION 'ERR_I1A_BALANCE_MISMATCH: entry % balance Dr=% <> Cr=%',
            NEW.entry_id, v_bal_dr, v_bal_cr
            USING ERRCODE = '23514';
    END IF;

    IF v_off_dr <> v_off_cr THEN
        RAISE EXCEPTION 'ERR_I1B_OFFBALANCE_MISMATCH: entry % off_balance Dr=% <> Cr=%',
            NEW.entry_id, v_off_dr, v_off_cr
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_journal_entry_dual_balance() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_journal_entry_dual_balance() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_enforce_journal_entry_dual_balance()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.fn_forbid_line_append_after_seal()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.fin_entry_seal s
        WHERE s.org_id = NEW.org_id AND s.entry_id = NEW.entry_id
    ) THEN
        RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED: cannot append lines to sealed entry %', NEW.entry_id
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_forbid_line_append_after_seal() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_forbid_line_append_after_seal() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_forbid_line_append_after_seal()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

-- -----------------------------------------------------------------------------
-- 3. 8-Parameter Paired `ENABLE + FORCE RLS` Installer (`Premortem K4` Guard)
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

    -- 1. Enforce non-runtime ownership and least-privilege surface
    EXECUTE format('ALTER TABLE %s OWNER TO aifina_owner', v_fqn);
    EXECUTE format('REVOKE ALL ON TABLE %s FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker', v_fqn);

    IF p_worm_append_only THEN
        EXECUTE format('GRANT SELECT, INSERT ON TABLE %s TO axioma_app', v_fqn);
        EXECUTE format('GRANT SELECT ON TABLE %s TO axioma_ledger_guard', v_fqn);
    ELSE
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE %s TO axioma_app', v_fqn);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE ON TABLE %s TO axioma_ledger_guard', v_fqn);
    END IF;

    -- 2. Enable and FORCE Row-Level Security
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', v_fqn);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', v_fqn);

    -- 3. Drop previous policies idempotently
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
        'AND COALESCE((SELECT axioma.current_active_persona()), '''') NOT IN (''external_auditor'', ''builtin.auditor'') '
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
            'AND COALESCE((SELECT axioma.current_active_persona()), '''') NOT IN (''external_auditor'', ''builtin.auditor'') '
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

    -- 5. Paired Invariant Guard policies (`axioma_ledger_guard`, STRICTLY FOR ALL for `SELECT ... FOR SHARE`!)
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
-- 4. Baseline Root Tables & Unified Write-Admission Helper (`assert_write_admission`)
-- -----------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS public.ref_currency (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
REVOKE ALL ON TABLE public.ref_currency FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
GRANT SELECT ON TABLE public.ref_currency TO axioma_app, axioma_ledger_guard;

CREATE TABLE IF NOT EXISTS public.core_organization (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at              BIGINT           NOT NULL,
    name                    TEXT COLLATE "C" NOT NULL,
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
    entity_timezone         TEXT COLLATE "C" NOT NULL DEFAULT 'UTC',
    region_pod              TEXT COLLATE "C",
    search_norm             TEXT COLLATE "C" NOT NULL DEFAULT '',
    _unknown_fields         TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (_unknown_fields::jsonb IS NOT NULL),
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
);

CALL axioma.install_paired_force_rls('public', 'core_organization', 'id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE OR REPLACE FUNCTION axioma.fn_guard_core_organization_invariants()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.write_fence_state IS DISTINCT FROM OLD.write_fence_state
       OR NEW.placement_epoch IS DISTINCT FROM OLD.placement_epoch THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('org:' || NEW.id, 0));
    END IF;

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

DROP TRIGGER IF EXISTS trg_core_organization_invariants ON public.core_organization;
CREATE TRIGGER trg_core_organization_invariants
    BEFORE UPDATE ON public.core_organization
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_core_organization_invariants();

-- Deadlock-free write admission guard: acquires shared org advisory lock (re-entrant with
-- TenantTx 1-RTT prologue), then reads core_organization via fresh MVCC SELECT (no FOR SHARE
-- row lock cycle with UPDATE core_organization -> BEFORE UPDATE exclusive advisory lock).
CREATE OR REPLACE FUNCTION axioma.assert_write_admission(p_org_id TEXT)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_state     TEXT;
    v_org_epoch BIGINT;
    v_guc_epoch BIGINT := axioma.current_placement_epoch();
BEGIN
    IF axioma.is_sandbox() THEN
        RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session'
            USING ERRCODE = '42501';
    END IF;

    PERFORM pg_advisory_xact_lock_shared(hashtextextended('org:' || p_org_id, 0));

    SELECT write_fence_state, placement_epoch
    INTO v_state, v_org_epoch
    FROM public.core_organization
    WHERE id = p_org_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_NOT_FOUND_OR_TENANT_MISMATCH: org %', p_org_id
            USING ERRCODE = '42501';
    END IF;

    IF v_state <> 'ACTIVE' THEN
        RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: org % write_fence_state is %', p_org_id, v_state
            USING ERRCODE = '55000';
    END IF;

    IF v_guc_epoch <= 0 OR v_guc_epoch <> v_org_epoch THEN
        RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: session epoch % <> org epoch %', v_guc_epoch, v_org_epoch
            USING ERRCODE = '55000';
    END IF;
END;
$$;
ALTER FUNCTION axioma.assert_write_admission(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.assert_write_admission(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

COMMIT;

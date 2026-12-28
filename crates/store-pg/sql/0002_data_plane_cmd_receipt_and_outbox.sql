-- =============================================================================
-- AiFina 2.0 — Data Plane Idempotency (`cmd_receipt`) & Transactional Outbox (`sys_outbox`)
-- Normative Sources: DDL 00 §1.2 (T14), DDL 01 §2.2 (#15), Material #23 §2.4
-- =============================================================================

-- Ensure axioma.assert_write_admission serializes with local fence transitions (FOR SHARE on
-- core_organization -> pg_advisory_xact_lock_shared) and rejects missing/stale epochs with
-- SQLSTATE 55000 AXIOMA_PLACEMENT_FENCED.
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

    -- Deadlock-free serialization with concurrent `UPDATE core_organization` fence transitions:
    -- 1. Acquire `pg_advisory_xact_lock_shared('org:' || p_org_id)` (re-entrant with TenantTx Stmt 1).
    -- 2. Read `core_organization` via plain MVCC SELECT (fresh READ COMMITTED snapshot AFTER lock).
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

-- Harden core_organization fence/epoch trigger so any local freeze/epoch change takes the
-- matching exclusive advisory lock after PostgreSQL acquires the row update lock.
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
        RAISE EXCEPTION 'ERR_PERIOD_LOCK_WATERMARK_ROLLBACK: period_locked_until is monotonic'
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

-- =============================================================================
-- Data Plane `cmd_receipt` (PG 19 T14 ON CONFLICT DO SELECT FOR UPDATE)
-- =============================================================================
CREATE TABLE IF NOT EXISTS public.cmd_receipt (
    id                      TEXT COLLATE "C" NOT NULL
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL,
    command_type            TEXT COLLATE "C" NOT NULL,
    idempotency_key         TEXT COLLATE "C" NOT NULL,
    payload_sha256          TEXT COLLATE "C" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    status                  TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('IN_PROGRESS', 'COMMITTING', 'AMBIGUOUS', 'COMPLETED')),
    lease_token             TEXT COLLATE "C",
    lease_until_epoch_secs  BIGINT,
    status_code             BIGINT,
    result_json             TEXT COLLATE "C",
    commit_wal_lsn          TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL DEFAULT (FLOOR(EXTRACT(EPOCH FROM now()) * 1000))::BIGINT,
    updated_at              BIGINT           NOT NULL DEFAULT (FLOOR(EXTRACT(EPOCH FROM now()) * 1000))::BIGINT,
    PRIMARY KEY (org_id, idempotency_key),
    UNIQUE (org_id, id)
);

ALTER TABLE public.cmd_receipt
    ADD COLUMN IF NOT EXISTS commit_wal_lsn TEXT COLLATE "C";
ALTER TABLE public.cmd_receipt
    ADD COLUMN IF NOT EXISTS updated_at BIGINT NOT NULL DEFAULT (FLOOR(EXTRACT(EPOCH FROM now()) * 1000))::BIGINT;

-- Upgrade legacy R1 `cmd_receipt` tables in-place (`TIMESTAMPTZ -> BIGINT` epoch-ms and
-- `INTEGER -> BIGINT` status_code) cleanly and idempotently before applying RLS.
DO $$
DECLARE
    v_col TEXT;
    v_ty  REGTYPE;
BEGIN
    FOREACH v_col IN ARRAY ARRAY['created_at', 'updated_at'] LOOP
        SELECT a.atttypid::regtype
        INTO v_ty
        FROM pg_catalog.pg_attribute a
        WHERE a.attrelid = 'public.cmd_receipt'::regclass
          AND a.attname = v_col
          AND a.attnum > 0
          AND NOT a.attisdropped;

        IF v_ty IN ('timestamp with time zone'::regtype, 'timestamp without time zone'::regtype) THEN
            EXECUTE format(
                'ALTER TABLE public.cmd_receipt ALTER COLUMN %I DROP DEFAULT',
                v_col
            );
            EXECUTE format(
                'ALTER TABLE public.cmd_receipt ALTER COLUMN %I TYPE BIGINT USING (FLOOR(EXTRACT(EPOCH FROM %I) * 1000))::BIGINT',
                v_col, v_col
            );
            EXECUTE format(
                'ALTER TABLE public.cmd_receipt ALTER COLUMN %I SET DEFAULT (FLOOR(EXTRACT(EPOCH FROM now()) * 1000))::BIGINT',
                v_col
            );
        END IF;
    END LOOP;

    SELECT a.atttypid::regtype
    INTO v_ty
    FROM pg_catalog.pg_attribute a
    WHERE a.attrelid = 'public.cmd_receipt'::regclass
      AND a.attname = 'status_code'
      AND a.attnum > 0
      AND NOT a.attisdropped;

    IF v_ty = 'integer'::regtype THEN
        ALTER TABLE public.cmd_receipt
            ALTER COLUMN status_code TYPE BIGINT USING status_code::BIGINT;
    END IF;
END;
$$;

CALL axioma.install_paired_force_rls('public', 'cmd_receipt', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- =============================================================================
-- Data Plane `sys_outbox` (Transactional JCS Event Outbox with xid8 Ordering)
-- =============================================================================
CREATE TABLE IF NOT EXISTS public.sys_outbox (
    event_id                TEXT COLLATE "C" PRIMARY KEY
        CHECK (event_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL,
    topic                   TEXT COLLATE "C" NOT NULL,
    payload_jcs             TEXT COLLATE "C" NOT NULL CHECK (payload_jcs::jsonb IS NOT NULL),
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'PENDING'
        CHECK (status IN ('PENDING', 'DISPATCHING', 'SENT', 'DEAD_LETTER')),
    occurred_at_ms          BIGINT           NOT NULL,
    created_at_ms           BIGINT           NOT NULL,
    tx_xid                  xid8             NOT NULL DEFAULT pg_current_xact_id()
);

ALTER TABLE public.sys_outbox
    ADD COLUMN IF NOT EXISTS tx_xid xid8 NOT NULL DEFAULT pg_current_xact_id();

CREATE INDEX IF NOT EXISTS sys_outbox_pending_idx
    ON public.sys_outbox (org_id, status, event_id);

CREATE INDEX IF NOT EXISTS sys_outbox_pending_tx_idx
    ON public.sys_outbox (org_id, status, tx_xid, event_id);

CALL axioma.install_paired_force_rls('public', 'sys_outbox', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- Studio uses the existing receipt CAS and outbox with a distinct overlay topic.
-- Keep axg_tenant and the normal production policies. Only authenticated publishers
-- can create overlay rows. A branch cannot read, update or relabel the other's rows.
DO $$
DECLARE
    rel TEXT;
    discriminator TEXT;
    scope TEXT;
    editor TEXT := '(SELECT axioma.is_sandbox()) AND (SELECT axioma.current_actor_id()) IS NOT NULL
        AND (SELECT axioma.current_active_persona()) IN (''org_admin'', ''instance_admin'')';
BEGIN
    FOREACH rel IN ARRAY ARRAY['cmd_receipt','sys_outbox'] LOOP
        discriminator := CASE WHEN rel = 'cmd_receipt' THEN 'command_type' ELSE 'topic' END;
        scope := format('(%I IN (''studio.overlay.schema.publish'', ''studio.overlay.schema.preview'',
            ''studio.overlay.schema.rollback'', ''studio.overlay.record.create'', ''studio.overlay.link.create''))
            = (SELECT axioma.is_sandbox())', discriminator);
        EXECUTE format('DROP POLICY IF EXISTS studio_branch ON public.%I', rel);
        EXECUTE format('CREATE POLICY studio_branch ON public.%I AS RESTRICTIVE FOR ALL TO axioma_app
            USING (%s) WITH CHECK (%s)', rel, scope, scope);
        EXECUTE format('DROP POLICY IF EXISTS studio_overlay_insert ON public.%I', rel);
        EXECUTE format('CREATE POLICY studio_overlay_insert ON public.%I FOR INSERT TO axioma_app
            WITH CHECK (%s)', rel, editor);
    END LOOP;
    DROP POLICY IF EXISTS studio_overlay_cas ON public.cmd_receipt;
    EXECUTE format('CREATE POLICY studio_overlay_cas ON public.cmd_receipt FOR UPDATE TO axioma_app
        USING (%s) WITH CHECK (%s)', editor, editor);
END;
$$;

-- =============================================================================
-- Data Plane `custody_blob` (Shared WORM / CAS File Custody Across Peers/Restarts)
-- =============================================================================
CREATE TABLE IF NOT EXISTS public.custody_blob (
    org_id                  TEXT COLLATE "C" NOT NULL,
    blob_ref                TEXT COLLATE "C" NOT NULL
        CHECK (blob_ref ~ '^vault://sha256/[0-9a-f]{64}$'),
    sha256_hex              TEXT COLLATE "C" NOT NULL
        CHECK (sha256_hex ~ '^[0-9a-f]{64}$'),
    content_type            TEXT COLLATE "C" NOT NULL,
    size_bytes              BIGINT           NOT NULL CHECK (size_bytes >= 0),
    payload_bytes           BYTEA            NOT NULL,
    hold_mode               TEXT COLLATE "C"
        CHECK (hold_mode IS NULL OR hold_mode IN ('WORM_RETENTION', 'LEGAL_HOLD')),
    retain_until_epoch_secs BIGINT,
    created_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, blob_ref)
);

CALL axioma.install_paired_force_rls('public', 'custody_blob', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

GRANT SELECT, INSERT, UPDATE ON TABLE public.cmd_receipt, public.sys_outbox
    TO axioma_app, aifina_runtime, aifina_worker;
GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE public.custody_blob
    TO axioma_app, aifina_runtime, aifina_worker;

CREATE TABLE IF NOT EXISTS public.fin_journal_line_classification (
    org_id                  TEXT COLLATE "C" NOT NULL,
    entry_id                TEXT COLLATE "C" NOT NULL,
    is_executive_secret     BOOLEAN          NOT NULL DEFAULT FALSE,
    executive_resource_type TEXT COLLATE "C",
    executive_resource_id   TEXT COLLATE "C",
    PRIMARY KEY (org_id, entry_id)
);

ALTER TABLE public.fin_journal_line_classification
    ADD COLUMN IF NOT EXISTS executive_resource_type TEXT COLLATE "C";

CALL axioma.install_paired_force_rls('public', 'fin_journal_line_classification', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

GRANT SELECT, INSERT, UPDATE ON TABLE public.fin_journal_line_classification
    TO axioma_app, aifina_runtime, aifina_worker;

DO $$
BEGIN
    IF to_regclass('public.authz_read_audit') IS NOT NULL THEN
        GRANT INSERT ON TABLE public.authz_read_audit TO axioma_ledger_guard;
    END IF;
    IF to_regclass('public.authz_ability') IS NOT NULL THEN
        INSERT INTO public.authz_ability
            (id, created_at, version, key, source, resource_type, action,
             sensitivity, risk_class, ai_forbidden, title, status)
        VALUES
            ('abi_01J00000000000000000000066', 0, 1, 'payroll.sensitive.read', 'core',
             'pay_gl_subledger_link', 'read', 'executive_payroll', 'tier_0_read', FALSE,
             'Sensitive Payroll Read', 'active')
        ON CONFLICT DO NOTHING;
    END IF;
    IF to_regclass('public.authz_rules_version') IS NOT NULL THEN
        CREATE UNIQUE INDEX IF NOT EXISTS authz_rules_version_org_version_uq
            ON public.authz_rules_version (org_id, version);
    END IF;
END
$$;

CREATE OR REPLACE FUNCTION axioma.fn_record_authz_read_audit(
    p_id TEXT,
    p_created_at BIGINT,
    p_org_id TEXT,
    p_user_id TEXT,
    p_actor_kind TEXT,
    p_initiator_user_id TEXT,
    p_resource_type TEXT,
    p_resource_id TEXT,
    p_sensitivity TEXT,
    p_channel TEXT,
    p_row_count BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF axioma.current_org_id() IS NULL OR p_org_id <> axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_TENANT_MISMATCH: authz_read_audit org_id mismatch'
            USING ERRCODE = '42501';
    END IF;
    INSERT INTO public.authz_read_audit
        (id, created_at, org_id, version, user_id, actor_kind, initiator_user_id,
         resource_type, resource_id, sensitivity, occurred_at, channel, row_count)
    VALUES
        (p_id, p_created_at, p_org_id, 1, p_user_id, p_actor_kind, p_initiator_user_id,
         p_resource_type, p_resource_id, p_sensitivity, p_created_at, p_channel, p_row_count);
END;
$$;
ALTER FUNCTION axioma.fn_record_authz_read_audit(TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT)
    OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_record_authz_read_audit(TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_record_authz_read_audit(TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT)
    TO axioma_app, aifina_runtime, aifina_worker;

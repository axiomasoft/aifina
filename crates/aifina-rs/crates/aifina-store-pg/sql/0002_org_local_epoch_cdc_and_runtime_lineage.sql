-- =============================================================================
-- AiFina 2.0 — P2.3 Data Plane: Local Placement Epoch, CDC Log, Runtime Lineage,
-- Per-Tenant Sync Sequence, External Effect Intent, Write Admission & CDC Triggers
-- Normative Sources: P2.3 §3.1, Material #23 §2.1, DDL 00 §3.2
-- =============================================================================

-- 1. Per-org local placement epoch & cutover fence state
CREATE TABLE IF NOT EXISTS public.sys_org_local_epoch (
    org_id          TEXT COLLATE "C" PRIMARY KEY,
    active_epoch    BIGINT NOT NULL DEFAULT 1 CHECK (active_epoch >= 1),
    write_fenced    BOOLEAN NOT NULL DEFAULT FALSE,
    cdc_capture_on  BOOLEAN NOT NULL DEFAULT FALSE,
    fenced_reason   TEXT COLLATE "C",
    updated_at      BIGINT NOT NULL
);
CALL axioma.install_paired_force_rls('public', 'sys_org_local_epoch', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 2. Per-org CDC capture log (out-of-order commits handled via applied_at IS NULL)
CREATE TABLE IF NOT EXISTS public.sys_migration_cdc_log (
    cdc_seq             BIGINT GENERATED ALWAYS AS IDENTITY,
    org_id              TEXT COLLATE "C" NOT NULL,
    table_name          TEXT COLLATE "C" NOT NULL,
    op_kind             TEXT COLLATE "C" NOT NULL CHECK (op_kind IN ('I', 'U', 'D')),
    pk_tuple_jcs        TEXT COLLATE "C" NOT NULL CHECK (pk_tuple_jcs::jsonb IS NOT NULL),
    row_payload_jcs     TEXT COLLATE "C" CHECK (row_payload_jcs IS NULL OR row_payload_jcs::jsonb IS NOT NULL),
    old_row_payload_jcs TEXT COLLATE "C" CHECK (old_row_payload_jcs IS NULL OR old_row_payload_jcs::jsonb IS NOT NULL),
    recorded_at         BIGINT NOT NULL,
    applied_at          BIGINT,
    PRIMARY KEY (org_id, cdc_seq)
);
CREATE INDEX IF NOT EXISTS idx_sys_migration_cdc_log_seq
    ON public.sys_migration_cdc_log (org_id, cdc_seq ASC);
CREATE INDEX IF NOT EXISTS idx_sys_migration_cdc_log_unapplied
    ON public.sys_migration_cdc_log (org_id, cdc_seq ASC)
    WHERE applied_at IS NULL;
CALL axioma.install_paired_force_rls('public', 'sys_migration_cdc_log', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);
REVOKE UPDATE, DELETE ON TABLE public.sys_migration_cdc_log FROM axioma_app;
GRANT USAGE, SELECT ON SEQUENCE public.sys_migration_cdc_log_cdc_seq_seq
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

-- 3. Target-side idempotent CDC receipt table ((org_id, job_id, cdc_seq))
CREATE TABLE IF NOT EXISTS public.sys_migration_cdc_receipt (
    org_id        TEXT COLLATE "C" NOT NULL,
    job_id        TEXT COLLATE "C" NOT NULL,
    cdc_seq       BIGINT NOT NULL,
    applied_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, job_id, cdc_seq)
);
CALL axioma.install_paired_force_rls('public', 'sys_migration_cdc_receipt', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 4. Runtime instance lineage & reconciliation state (origin_lineage_id strictly immutable)
CREATE TABLE IF NOT EXISTS public.sys_runtime_lineage (
    org_id                    TEXT COLLATE "C" PRIMARY KEY,
    origin_lineage_id         TEXT COLLATE "C" NOT NULL,
    lineage_id                TEXT COLLATE "C" NOT NULL,
    db_writer_epoch           BIGINT NOT NULL DEFAULT 1 CHECK (db_writer_epoch >= 1),
    last_external_effect_seq  BIGINT NOT NULL DEFAULT 0 CHECK (last_external_effect_seq >= 0),
    high_water_hlc            TEXT COLLATE "C" NOT NULL DEFAULT '0',
    fenced_read_only          BOOLEAN NOT NULL DEFAULT FALSE,
    reconciliation_status     TEXT COLLATE "C" NOT NULL DEFAULT 'CLEAN'
        CHECK (reconciliation_status IN ('CLEAN', 'FENCED_RECONCILIATION_MODE', 'CLONED_INSTANCE_READ_ONLY')),
    updated_at                BIGINT NOT NULL
);
CALL axioma.install_paired_force_rls('public', 'sys_runtime_lineage', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE OR REPLACE FUNCTION axioma.fn_guard_sys_runtime_lineage()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.origin_lineage_id IS DISTINCT FROM OLD.origin_lineage_id THEN
        RAISE EXCEPTION 'ERR_ORIGIN_LINEAGE_IMMUTABLE: origin_lineage_id cannot be mutated (% -> %)',
            OLD.origin_lineage_id, NEW.origin_lineage_id
            USING ERRCODE = '55000';
    END IF;
    IF NEW.db_writer_epoch < OLD.db_writer_epoch THEN
        RAISE EXCEPTION 'ERR_WRITER_EPOCH_ROLLBACK: db_writer_epoch cannot decrease (% -> %)',
            OLD.db_writer_epoch, NEW.db_writer_epoch
            USING ERRCODE = '55000';
    END IF;
    IF NEW.last_external_effect_seq < OLD.last_external_effect_seq THEN
        RAISE EXCEPTION 'ERR_EFFECT_SEQ_ROLLBACK: last_external_effect_seq cannot decrease (% -> %)',
            OLD.last_external_effect_seq, NEW.last_external_effect_seq
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_sys_runtime_lineage() OWNER TO aifina_owner;

DROP TRIGGER IF EXISTS trg_sys_runtime_lineage_immutable_origin ON public.sys_runtime_lineage;
CREATE TRIGGER trg_sys_runtime_lineage_immutable_origin
    BEFORE UPDATE ON public.sys_runtime_lineage
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_sys_runtime_lineage();

-- 5. Per-tenant monotonic sync sequence & entity changelog (Offline Sync)
CREATE TABLE IF NOT EXISTS public.sys_tenant_sync_seq (
    org_id          TEXT COLLATE "C" PRIMARY KEY,
    last_commit_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_commit_seq >= 0)
);
CALL axioma.install_paired_force_rls('public', 'sys_tenant_sync_seq', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE TABLE IF NOT EXISTS public.sync_entity_changelog (
    org_id            TEXT COLLATE "C" NOT NULL,
    entity_table      TEXT COLLATE "C" NOT NULL,
    id                TEXT COLLATE "C" NOT NULL,
    server_commit_seq BIGINT NOT NULL,
    op_kind           TEXT COLLATE "C" NOT NULL
        CHECK (op_kind IN ('UPSERT', 'SUPERSEDE', 'TOMBSTONE_DRAFT', 'POSTED_SEAL')),
    row_version       BIGINT NOT NULL CHECK (row_version >= 1),
    payload_jcs       TEXT COLLATE "C" NOT NULL CHECK (payload_jcs::jsonb IS NOT NULL),
    updated_at_ms     BIGINT NOT NULL,
    PRIMARY KEY (org_id, id)
);
CREATE INDEX IF NOT EXISTS idx_sync_entity_changelog_cursor
    ON public.sync_entity_changelog (org_id, server_commit_seq ASC, id ASC);
CALL axioma.install_paired_force_rls('public', 'sync_entity_changelog', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 6. External effect intent ledger (DISPATCHING -> SENT | SENT_EXTERNAL_RECONCILED | QUARANTINED_AMBIGUOUS)
CREATE TABLE IF NOT EXISTS public.sys_external_effect_intent (
    org_id               TEXT COLLATE "C" NOT NULL,
    cmd_id               TEXT COLLATE "C" NOT NULL,
    idempotency_key      TEXT COLLATE "C" NOT NULL,
    effect_seq           BIGINT NOT NULL CHECK (effect_seq >= 1),
    placement_epoch      BIGINT NOT NULL CHECK (placement_epoch >= 1),
    writer_epoch         BIGINT NOT NULL CHECK (writer_epoch >= 1),
    gateway_kind         TEXT COLLATE "C" NOT NULL,
    payload_jcs          TEXT COLLATE "C" NOT NULL CHECK (payload_jcs::jsonb IS NOT NULL),
    state                TEXT COLLATE "C" NOT NULL
        CHECK (state IN ('QUEUED', 'DISPATCHING', 'SENT', 'SENT_EXTERNAL_RECONCILED', 'QUARANTINED_AMBIGUOUS')),
    external_receipt_ref TEXT COLLATE "C",
    updated_at_ms        BIGINT NOT NULL,
    PRIMARY KEY (org_id, cmd_id),
    UNIQUE (org_id, idempotency_key)
);
CALL axioma.install_paired_force_rls('public', 'sys_external_effect_intent', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 7. Unified fail-closed Write Admission (sandbox, org, placement_epoch, local fence, authority)
CREATE OR REPLACE FUNCTION axioma.assert_write_admission(p_org_id TEXT)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_state        TEXT;
    v_org_epoch    BIGINT;
    v_local_epoch  BIGINT;
    v_local_fenced BOOLEAN;
    v_auth_fenced  BOOLEAN;
    v_recon_status TEXT;
    v_guc_epoch    BIGINT := axioma.current_placement_epoch();
BEGIN
    IF axioma.is_sandbox() THEN
        RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session'
            USING ERRCODE = '42501';
    END IF;

    IF p_org_id IS NULL OR p_org_id = '' THEN
        RAISE EXCEPTION 'ERR_ORG_GUC_MISSING: axioma.org_id is required for tenant write'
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

    SELECT active_epoch, write_fenced
    INTO v_local_epoch, v_local_fenced
    FROM public.sys_org_local_epoch
    WHERE org_id = p_org_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_LOCAL_EPOCH_MISSING: missing sys_org_local_epoch for org %', p_org_id
            USING ERRCODE = '42501';
    END IF;

    IF v_local_fenced THEN
        RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: org % local write_fenced = TRUE', p_org_id
            USING ERRCODE = '55000';
    END IF;

    IF v_local_epoch <> v_org_epoch THEN
        RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: org % local epoch % <> org epoch %',
            p_org_id, v_local_epoch, v_org_epoch
            USING ERRCODE = '55000';
    END IF;

    SELECT fenced_read_only, reconciliation_status
    INTO v_auth_fenced, v_recon_status
    FROM public.sys_runtime_lineage
    WHERE org_id = p_org_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_RUNTIME_LINEAGE_MISSING: missing sys_runtime_lineage for org %', p_org_id
            USING ERRCODE = '42501';
    END IF;

    IF v_auth_fenced OR v_recon_status <> 'CLEAN' THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: org % authority fenced=% status=%',
            p_org_id, v_auth_fenced, v_recon_status
            USING ERRCODE = '55000';
    END IF;
END;
$$;
ALTER FUNCTION axioma.assert_write_admission(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.assert_write_admission(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT)
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

-- Statement-level BEFORE INSERT OR UPDATE OR DELETE guard executed in the DML statement's fresh
-- READ COMMITTED snapshot (strictly after the 1-RTT shared lock prologue).
CREATE OR REPLACE FUNCTION axioma.fn_write_admission_stmt_guard()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_TABLE_NAME = 'core_organization' AND current_user = 'axioma_ledger_guard' THEN
        RETURN NULL;
    END IF;
    IF TG_TABLE_NAME = 'core_organization' AND TG_OP = 'INSERT' THEN
        IF axioma.is_sandbox() THEN
            RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session'
                USING ERRCODE = '42501';
        END IF;
        RETURN NULL;
    END IF;
    PERFORM axioma.assert_write_admission(axioma.current_org_id());
    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_write_admission_stmt_guard() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.fn_write_admission_stmt_guard() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_write_admission_stmt_guard()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

-- 8. Row-level CDC capture trigger (atomic with source DML, captures old & new images)
CREATE OR REPLACE FUNCTION axioma.fn_capture_migration_cdc()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_org_id   TEXT;
    v_on       BOOLEAN := FALSE;
    v_op       TEXT;
    v_pk_jcs   TEXT;
    v_new_jcs  TEXT;
    v_old_jcs  TEXT;
    v_now_ms   BIGINT := (FLOOR(EXTRACT(EPOCH FROM clock_timestamp()) * 1000))::BIGINT;
    v_rec      JSONB;
    v_old_rec  JSONB;
BEGIN
    IF TG_OP = 'INSERT' THEN
        v_op := 'I';
        v_rec := to_jsonb(NEW);
        v_org_id := CASE WHEN TG_TABLE_NAME = 'core_organization' THEN v_rec->>'id' ELSE v_rec->>'org_id' END;
    ELSIF TG_OP = 'UPDATE' THEN
        v_op := 'U';
        v_rec := to_jsonb(NEW);
        v_old_rec := to_jsonb(OLD);
        v_org_id := CASE WHEN TG_TABLE_NAME = 'core_organization' THEN v_rec->>'id' ELSE v_rec->>'org_id' END;
    ELSE
        v_op := 'D';
        v_old_rec := to_jsonb(OLD);
        v_org_id := CASE WHEN TG_TABLE_NAME = 'core_organization' THEN v_old_rec->>'id' ELSE v_old_rec->>'org_id' END;
    END IF;

    IF v_org_id IS NULL THEN
        RETURN COALESCE(NEW, OLD);
    END IF;

    SELECT cdc_capture_on INTO v_on
    FROM public.sys_org_local_epoch
    WHERE org_id = v_org_id;

    IF NOT COALESCE(v_on, FALSE) THEN
        RETURN COALESCE(NEW, OLD);
    END IF;

    IF TG_TABLE_NAME = 'core_organization' THEN
        v_pk_jcs := jsonb_build_object('id', v_org_id)::text;
    ELSIF TG_TABLE_NAME = 'cmd_receipt' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'idempotency_key', COALESCE(v_rec->>'idempotency_key', v_old_rec->>'idempotency_key')
        )::text;
    ELSIF TG_TABLE_NAME = 'fin_entry_seal' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'entry_id', COALESCE(v_rec->>'entry_id', v_old_rec->>'entry_id')
        )::text;
    ELSIF TG_TABLE_NAME = 'fin_period_lock' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'book_code', COALESCE(v_rec->>'book_code', v_old_rec->>'book_code'),
            'period_id', COALESCE(v_rec->>'period_id', v_old_rec->>'period_id')
        )::text;
    ELSIF TG_TABLE_NAME = 'sys_tenant_sync_seq' THEN
        v_pk_jcs := jsonb_build_object('org_id', v_org_id)::text;
    ELSIF TG_TABLE_NAME = 'sys_outbox' THEN
        v_pk_jcs := jsonb_build_object(
            'event_id', COALESCE(v_rec->>'event_id', v_old_rec->>'event_id')
        )::text;
    ELSE
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'id', COALESCE(v_rec->>'id', v_old_rec->>'id')
        )::text;
    END IF;

    v_new_jcs := CASE WHEN v_rec IS NOT NULL THEN v_rec::text ELSE NULL END;
    v_old_jcs := CASE WHEN v_old_rec IS NOT NULL THEN v_old_rec::text ELSE NULL END;

    INSERT INTO public.sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        v_org_id, TG_TABLE_NAME, v_op, v_pk_jcs, v_new_jcs, v_old_jcs, v_now_ms
    );

    RETURN COALESCE(NEW, OLD);
END;
$$;
ALTER FUNCTION axioma.fn_capture_migration_cdc() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.fn_capture_migration_cdc() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_capture_migration_cdc()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

-- Attach statement-level write admission and row-level CDC capture to all tenant tables
DO $$
DECLARE
    v_tbl TEXT;
    v_admission_tables TEXT[] := ARRAY[
        'core_organization', 'core_membership', 'authz_role', 'authz_role_ability',
        'authz_user_role', 'authz_policy', 'authz_delegation', 'authz_resource_grant',
        'authz_sod_rule', 'authz_role_review', 'authz_read_audit', 'authz_approval',
        'authz_rules_version', 'mode_migration_run', 'sync_authority', 'cmd_receipt',
        'party_party', 'party_identifier', 'party_industry_code', 'party_status',
        'party_registration', 'cat_contract', 'ext_identity_link', 'doc_document',
        'doc_line', 'doc_draft_entry', 'doc_attachment', 'ext_field_def',
        'ext_plugin_org', 'imp_batch', 'imp_row', 'ref_article', 'ref_direction',
        'rpt_saved_view', 'rpt_run', 'rpt_rollup', 'sys_audit_record',
        'fin_account_version', 'fin_period_lock', 'fin_entry_seal', 'fin_journal_entry',
        'fin_journal_line', 'tax_filing_unit', 'tax_rule_version', 'tax_ledger_entry',
        'sys_outbox', 'custody_blob', 'sys_tenant_sync_seq', 'sync_entity_changelog'
    ];
    v_cdc_tables TEXT[] := ARRAY[
        'core_membership', 'authz_role', 'authz_role_ability', 'authz_user_role',
        'party_party', 'cat_contract', 'doc_document', 'doc_line', 'doc_draft_entry',
        'doc_attachment', 'ref_article', 'ref_direction', 'fin_account_version',
        'fin_period_lock', 'fin_entry_seal', 'fin_journal_entry', 'fin_journal_line',
        'cmd_receipt', 'sys_outbox', 'sys_tenant_sync_seq', 'sync_entity_changelog'
    ];
BEGIN
    FOREACH v_tbl IN ARRAY v_admission_tables LOOP
        IF to_regclass(format('public.%I', v_tbl)) IS NOT NULL THEN
            EXECUTE format('DROP TRIGGER IF EXISTS trg_%I_write_admission ON public.%I', v_tbl, v_tbl);
            EXECUTE format(
                'CREATE TRIGGER trg_%I_write_admission BEFORE INSERT OR UPDATE OR DELETE ON public.%I '
                'FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_write_admission_stmt_guard()',
                v_tbl, v_tbl
            );
        END IF;
    END LOOP;

    FOREACH v_tbl IN ARRAY v_cdc_tables LOOP
        IF to_regclass(format('public.%I', v_tbl)) IS NOT NULL THEN
            EXECUTE format('DROP TRIGGER IF EXISTS trg_%I_cdc_capture ON public.%I', v_tbl, v_tbl);
            EXECUTE format(
                'CREATE TRIGGER trg_%I_cdc_capture AFTER INSERT OR UPDATE OR DELETE ON public.%I '
                'FOR EACH ROW EXECUTE FUNCTION axioma.fn_capture_migration_cdc()',
                v_tbl, v_tbl
            );
        END IF;
    END LOOP;
END;
$$;

-- 9. Hardened SECURITY DEFINER coordinator helpers (strictly org-scoped via axioma.current_org_id())
CREATE OR REPLACE FUNCTION axioma.seed_org_authority_and_epoch(
    p_org_id            TEXT,
    p_active_epoch      BIGINT,
    p_origin_lineage_id TEXT,
    p_active_lineage_id TEXT,
    p_writer_epoch      BIGINT,
    p_now_ms            BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN: % <> %', p_org_id, axioma.current_org_id()
            USING ERRCODE = '42501';
    END IF;

    INSERT INTO public.sys_org_local_epoch (
        org_id, active_epoch, write_fenced, cdc_capture_on, fenced_reason, updated_at
    ) VALUES (
        p_org_id, p_active_epoch, FALSE, FALSE, NULL, p_now_ms
    )
    ON CONFLICT (org_id) DO UPDATE SET
        active_epoch = EXCLUDED.active_epoch,
        updated_at   = EXCLUDED.updated_at;

    INSERT INTO public.sys_runtime_lineage (
        org_id, origin_lineage_id, lineage_id, db_writer_epoch,
        last_external_effect_seq, high_water_hlc, fenced_read_only,
        reconciliation_status, updated_at
    ) VALUES (
        p_org_id, p_origin_lineage_id, p_active_lineage_id, p_writer_epoch,
        0, '0', FALSE, 'CLEAN', p_now_ms
    )
    ON CONFLICT (org_id) DO NOTHING;
END;
$$;
ALTER FUNCTION axioma.seed_org_authority_and_epoch(TEXT, BIGINT, TEXT, TEXT, BIGINT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.seed_org_authority_and_epoch(TEXT, BIGINT, TEXT, TEXT, BIGINT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.seed_org_authority_and_epoch(TEXT, BIGINT, TEXT, TEXT, BIGINT, BIGINT)
    TO aifina_migrator, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.set_org_cdc_capture(
    p_org_id  TEXT,
    p_enabled BOOLEAN,
    p_now_ms  BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));
    UPDATE public.sys_org_local_epoch
    SET cdc_capture_on = p_enabled,
        updated_at     = p_now_ms
    WHERE org_id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_LOCAL_EPOCH_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;
END;
$$;
ALTER FUNCTION axioma.set_org_cdc_capture(TEXT, BOOLEAN, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.set_org_cdc_capture(TEXT, BOOLEAN, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.set_org_cdc_capture(TEXT, BOOLEAN, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.set_org_write_fence(
    p_org_id           TEXT,
    p_write_fenced     BOOLEAN,
    p_org_fence_state  TEXT,
    p_reason           TEXT,
    p_now_ms           BIGINT
)
RETURNS TEXT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_lsn TEXT;
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));

    UPDATE public.core_organization
    SET write_fence_state = p_org_fence_state
    WHERE id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_NOT_FOUND: %', p_org_id USING ERRCODE = '42501';
    END IF;

    UPDATE public.sys_org_local_epoch
    SET write_fenced  = p_write_fenced,
        fenced_reason = p_reason,
        updated_at    = p_now_ms
    WHERE org_id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_LOCAL_EPOCH_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;

    SELECT pg_current_wal_insert_lsn()::text INTO v_lsn;
    RETURN v_lsn;
END;
$$;
ALTER FUNCTION axioma.set_org_write_fence(TEXT, BOOLEAN, TEXT, TEXT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.set_org_write_fence(TEXT, BOOLEAN, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.set_org_write_fence(TEXT, BOOLEAN, TEXT, TEXT, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.promote_org_local_epoch(
    p_org_id    TEXT,
    p_new_epoch BIGINT,
    p_now_ms    BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));

    UPDATE public.core_organization
    SET placement_epoch   = p_new_epoch,
        write_fence_state = 'ACTIVE'
    WHERE id = p_org_id;

    UPDATE public.sys_org_local_epoch
    SET active_epoch  = p_new_epoch,
        write_fenced  = FALSE,
        fenced_reason = NULL,
        updated_at    = p_now_ms
    WHERE org_id = p_org_id;
END;
$$;
ALTER FUNCTION axioma.promote_org_local_epoch(TEXT, BIGINT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.promote_org_local_epoch(TEXT, BIGINT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.promote_org_local_epoch(TEXT, BIGINT, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.ack_migration_cdc_batch(
    p_org_id    TEXT,
    p_cdc_seqs  BIGINT[],
    p_now_ms    BIGINT
)
RETURNS TABLE (
    cdc_seq             BIGINT,
    table_name          TEXT,
    op_kind             TEXT,
    old_row_payload_jcs TEXT,
    row_payload_jcs     TEXT
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    RETURN QUERY
    UPDATE public.sys_migration_cdc_log l
    SET applied_at = p_now_ms
    WHERE l.org_id = p_org_id
      AND l.cdc_seq = ANY(p_cdc_seqs)
      AND l.applied_at IS NULL
    RETURNING l.cdc_seq, l.table_name, l.op_kind, l.old_row_payload_jcs, l.row_payload_jcs;
END;
$$;
ALTER FUNCTION axioma.ack_migration_cdc_batch(TEXT, BIGINT[], BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.ack_migration_cdc_batch(TEXT, BIGINT[], BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.ack_migration_cdc_batch(TEXT, BIGINT[], BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.transition_runtime_lineage_dr(
    p_org_id                 TEXT,
    p_new_lineage_id         TEXT,
    p_new_writer_epoch       BIGINT,
    p_new_effect_seq         BIGINT,
    p_fenced_read_only       BOOLEAN,
    p_reconciliation_status  TEXT,
    p_now_ms                 BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    UPDATE public.sys_runtime_lineage
    SET lineage_id               = p_new_lineage_id,
        db_writer_epoch          = GREATEST(db_writer_epoch, p_new_writer_epoch),
        last_external_effect_seq = GREATEST(last_external_effect_seq, p_new_effect_seq),
        fenced_read_only         = p_fenced_read_only,
        reconciliation_status    = p_reconciliation_status,
        updated_at               = p_now_ms
    WHERE org_id = p_org_id;
END;
$$;
ALTER FUNCTION axioma.transition_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.transition_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.transition_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, BIGINT)
    TO aifina_migrator, aifina_runtime, aifina_worker;

-- Parameter privilege for scoped target-import under FORCE RLS
GRANT SET ON PARAMETER session_replication_role TO aifina_migrator;

-- Table grants for P2.3 tables
GRANT SELECT, INSERT, UPDATE ON TABLE
    public.sys_org_local_epoch,
    public.sys_runtime_lineage,
    public.sys_tenant_sync_seq,
    public.sync_entity_changelog,
    public.sys_external_effect_intent
    TO axioma_app, aifina_runtime, aifina_worker;

GRANT SELECT, INSERT ON TABLE public.sys_migration_cdc_log
    TO axioma_app, aifina_runtime, aifina_worker;

GRANT SELECT, INSERT, UPDATE ON TABLE public.sys_migration_cdc_receipt
    TO aifina_migrator, axioma_ledger_guard;

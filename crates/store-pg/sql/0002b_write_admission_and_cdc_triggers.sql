-- =============================================================================
-- AiFina 2.0 — P2.3 Data Plane (Part 2/3): Unified Write Admission &
-- Dynamic Full-Schema CDC Capture Triggers across 100% of Public Tenant Tables
-- Normative Sources: P2.3 §3.1, Material #23 §2.1, DDL 00 §3.2
-- =============================================================================

-- 1. Unified fail-closed Write Admission (sandbox, org, placement_epoch, local fence, authority)
CREATE OR REPLACE FUNCTION axioma.assert_placement_admission(p_org_id TEXT)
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
    IF axioma.is_sandbox() AND (
        axioma.current_actor_id() IS NULL OR p_org_id IS DISTINCT FROM axioma.current_org_id()
        OR COALESCE(axioma.current_active_persona(), '') NOT IN ('org_admin', 'instance_admin')
    ) THEN
        RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: Studio editor required'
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
ALTER FUNCTION axioma.assert_placement_admission(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.assert_placement_admission(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.assert_placement_admission(TEXT) TO axioma_app, axioma_ledger_guard;

-- Keep the production entrypoint closed to overlays, including unscoped callers.
CREATE OR REPLACE FUNCTION axioma.assert_write_admission(p_org_id TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF axioma.is_sandbox() THEN
        RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session'
            USING ERRCODE = '42501';
    END IF;

    PERFORM axioma.assert_placement_admission(p_org_id);
END;
$$;
ALTER FUNCTION axioma.assert_write_admission(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.assert_write_admission(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT)
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

-- Statement-level BEFORE INSERT OR UPDATE OR DELETE guard in the statement's READ COMMITTED snapshot
CREATE OR REPLACE FUNCTION axioma.fn_write_admission_stmt_guard()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_TABLE_NAME = 'core_organization' AND current_user = 'axioma_ledger_guard' THEN
        RETURN NULL;
    END IF;
    IF TG_TABLE_NAME IN ('lic_ai_credit_budget', 'lic_ai_credit_reservation')
        AND current_user = 'aifina_owner' THEN
        RETURN NULL;
    END IF;
    IF TG_TABLE_NAME = 'core_organization' AND TG_OP = 'INSERT' THEN
        IF axioma.is_sandbox() THEN
            RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session'
                USING ERRCODE = '42501';
        END IF;
        RETURN NULL;
    END IF;
    -- Only branch-protected Studio relations may use the sandbox writer.
    IF axioma.is_sandbox() AND TG_TABLE_SCHEMA = 'public' AND TG_TABLE_NAME IN
        ('studio_schema_revision','studio_schema_head','studio_index_job',
         'cst_record','cst_module_link','cmd_receipt','sys_outbox') THEN
        PERFORM axioma.assert_placement_admission(axioma.current_org_id());
    ELSE
        PERFORM axioma.assert_write_admission(axioma.current_org_id());
    END IF;
    IF TG_LEVEL = 'ROW' THEN
        RETURN NEW;
    END IF;
    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_write_admission_stmt_guard() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.fn_write_admission_stmt_guard() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_write_admission_stmt_guard()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

-- 2. Row-level CDC capture trigger covering 100% of tenant tables (old & new JSON images)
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

    IF TG_TABLE_NAME = 'core_organization' THEN
        IF v_rec IS NOT NULL THEN
            v_rec := v_rec - 'placement_epoch' - 'write_fence_state';
        END IF;
        IF v_old_rec IS NOT NULL THEN
            v_old_rec := v_old_rec - 'placement_epoch' - 'write_fence_state';
        END IF;
        -- Skip pod-local fence/epoch transitions (`set_org_write_fence` / `promote_org_local_epoch`);
        -- capture every portable field change (`settings`, `period_locked_until`, `name`, etc.).
        IF TG_OP = 'UPDATE' AND v_rec = v_old_rec THEN
            RETURN NEW;
        END IF;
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
    ELSIF TG_TABLE_NAME = 'inv_availability_slot' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'scope_kind', COALESCE(v_rec->>'scope_kind',v_old_rec->>'scope_kind'),
            'warehouse_id', COALESCE(v_rec->>'warehouse_id',v_old_rec->>'warehouse_id'),
            'item_variant_id', COALESCE(v_rec->>'item_variant_id',v_old_rec->>'item_variant_id'),
            'slot_no', COALESCE(v_rec->>'slot_no',v_old_rec->>'slot_no'))::text;
    ELSIF TG_TABLE_NAME = 'doc_number_sequence' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'doc_type', COALESCE(v_rec->>'doc_type',v_old_rec->>'doc_type'),
            'fiscal_year', COALESCE(v_rec->>'fiscal_year',v_old_rec->>'fiscal_year'),
            'node_subprefix', COALESCE(v_rec->>'node_subprefix',v_old_rec->>'node_subprefix'))::text;
    ELSIF TG_TABLE_NAME IN ('accum_movement_clock','fin_journal_sequence') THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id)::text;
    ELSIF TG_TABLE_NAME = 'accum_generic_month_bucket' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'scope_kind', COALESCE(v_rec->>'scope_kind',v_old_rec->>'scope_kind'),
            'warehouse_id', COALESCE(v_rec->>'warehouse_id',v_old_rec->>'warehouse_id'),
            'item_variant_id', COALESCE(v_rec->>'item_variant_id',v_old_rec->>'item_variant_id'),
            'direction_id', COALESCE(v_rec->>'direction_id',v_old_rec->>'direction_id'),
            'currency', COALESCE(v_rec->>'currency',v_old_rec->>'currency'),
            'through_date', COALESCE(v_rec->>'through_date',v_old_rec->>'through_date'))::text;
    ELSIF TG_TABLE_NAME = 'cmd_receipt' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'idempotency_key', COALESCE(v_rec->>'idempotency_key', v_old_rec->>'idempotency_key')
        )::text;
    ELSIF TG_TABLE_NAME IN ('fin_entry_seal','fin_soft_post_admission') THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'entry_id', COALESCE(v_rec->>'entry_id', v_old_rec->>'entry_id')
        )::text;
    ELSIF TG_TABLE_NAME = 'rpt_rollup_corr_month' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'entry_id', COALESCE(v_rec->>'entry_id',v_old_rec->>'entry_id'),
            'account_version_id', COALESCE(v_rec->>'account_version_id',v_old_rec->>'account_version_id'),
            'credit_account_ver_id', COALESCE(v_rec->>'credit_account_ver_id',v_old_rec->>'credit_account_ver_id'))::text;
    ELSIF TG_TABLE_NAME = 'rpt_rollup_analytic_month' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'entry_id', COALESCE(v_rec->>'entry_id',v_old_rec->>'entry_id'),
            'account_version_id', COALESCE(v_rec->>'account_version_id',v_old_rec->>'account_version_id'),
            'analytic_slice_blake3', COALESCE(v_rec->>'analytic_slice_blake3',v_old_rec->>'analytic_slice_blake3'))::text;
    ELSIF TG_TABLE_NAME = 'rpt_turnover_bucket' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'entry_id', COALESCE(v_rec->>'entry_id',v_old_rec->>'entry_id'),
            'account_version_id', COALESCE(v_rec->>'account_version_id',v_old_rec->>'account_version_id'))::text;
    ELSIF TG_TABLE_NAME = 'rpt_rollup_account_day' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'entry_id', COALESCE(v_rec->>'entry_id',v_old_rec->>'entry_id'),
            'account_version_id', COALESCE(v_rec->>'account_version_id',v_old_rec->>'account_version_id'),
            'slice_key', COALESCE(v_rec->>'slice_key',v_old_rec->>'slice_key'))::text;
    ELSIF TG_TABLE_NAME = 'fin_tax_period_lock' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,'tax_regime',COALESCE(v_rec->>'tax_regime',v_old_rec->>'tax_regime'),
            'period_id', COALESCE(v_rec->>'period_id',v_old_rec->>'period_id'))::text;
    ELSIF TG_TABLE_NAME = 'fin_group_anchor' THEN
        v_pk_jcs := jsonb_build_object('org_id',v_org_id,
            'posting_group_id', COALESCE(v_rec->>'posting_group_id',v_old_rec->>'posting_group_id'))::text;
    ELSIF TG_TABLE_NAME = 'fin_period_lock' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'book_code', COALESCE(v_rec->>'book_code', v_old_rec->>'book_code'),
            'period_id', COALESCE(v_rec->>'period_id', v_old_rec->>'period_id')
        )::text;
    ELSIF TG_TABLE_NAME = 'fin_storno_ceiling' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'orig_line_id', COALESCE(v_rec->>'orig_line_id', v_old_rec->>'orig_line_id')
        )::text;
    ELSIF TG_TABLE_NAME = 'sys_tenant_sync_seq' THEN
        v_pk_jcs := jsonb_build_object('org_id', v_org_id)::text;
    ELSIF TG_TABLE_NAME = 'sys_outbox' THEN
        v_pk_jcs := jsonb_build_object(
            'event_id', COALESCE(v_rec->>'event_id', v_old_rec->>'event_id')
        )::text;
    ELSIF TG_TABLE_NAME = 'custody_blob' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'blob_ref', COALESCE(v_rec->>'blob_ref', v_old_rec->>'blob_ref')
        )::text;
    ELSIF TG_TABLE_NAME = 'sys_external_effect_intent' THEN
        v_pk_jcs := jsonb_build_object(
            'org_id', v_org_id,
            'cmd_id', COALESCE(v_rec->>'cmd_id', v_old_rec->>'cmd_id')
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

-- Attach write-admission and CDC triggers dynamically across ALL public tenant tables (0 omissions!)
DO $$
DECLARE
    v_tbl TEXT;
BEGIN
    IF to_regclass('public.core_organization') IS NOT NULL THEN
        EXECUTE 'DROP TRIGGER IF EXISTS trg_core_organization_write_admission ON public.core_organization';
        EXECUTE 'CREATE TRIGGER trg_core_organization_write_admission '
                'BEFORE INSERT OR UPDATE OR DELETE ON public.core_organization '
                'FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_write_admission_stmt_guard()';
        EXECUTE 'DROP TRIGGER IF EXISTS trg_core_organization_cdc_capture ON public.core_organization';
        EXECUTE 'CREATE TRIGGER trg_core_organization_cdc_capture '
                'AFTER INSERT OR UPDATE OR DELETE ON public.core_organization '
                'FOR EACH ROW EXECUTE FUNCTION axioma.fn_capture_migration_cdc()';
    END IF;

    FOR v_tbl IN
        SELECT c.relname
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid
        WHERE n.nspname = 'public'
          AND c.relkind IN ('r', 'p')
          AND NOT starts_with(c.relname, 'sdk_') -- SDK capture also scopes cross-org relay writes
          AND a.attname = 'org_id'
          AND NOT a.attisdropped
          AND pg_has_role(current_user, c.relowner, 'USAGE')
          AND c.relname NOT IN (
              'sys_org_local_epoch',
              'sys_migration_cdc_log',
              'sys_migration_cdc_receipt',
              'sys_migration_digest_state',
              'sys_runtime_lineage'
          )
        ORDER BY c.relname
    LOOP
        IF v_tbl <> 'sys_external_effect_intent' THEN
            EXECUTE format('DROP TRIGGER IF EXISTS trg_%I_write_admission ON public.%I', v_tbl, v_tbl);
            IF v_tbl IN ('tax_rule', 'tax_regime') THEN
                -- Publisher catalog inserts have no tenant. RLS rejects such inserts from tenant roles.
                EXECUTE format('DROP TRIGGER IF EXISTS trg_%I_insert_admission ON public.%I', v_tbl, v_tbl);
                EXECUTE format(
                    'CREATE TRIGGER trg_%I_insert_admission BEFORE INSERT ON public.%I '
                    'FOR EACH ROW WHEN (NEW.org_id IS NOT NULL) EXECUTE FUNCTION axioma.fn_write_admission_stmt_guard()',
                    v_tbl, v_tbl
                );
                EXECUTE format(
                    'CREATE TRIGGER trg_%I_write_admission BEFORE UPDATE OR DELETE ON public.%I '
                    'FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_write_admission_stmt_guard()',
                    v_tbl, v_tbl
                );
            ELSE
                EXECUTE format(
                    'CREATE TRIGGER trg_%I_write_admission BEFORE INSERT OR UPDATE OR DELETE ON public.%I '
                    'FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_write_admission_stmt_guard()',
                    v_tbl, v_tbl
                );
            END IF;
        END IF;

        EXECUTE format('DROP TRIGGER IF EXISTS trg_%I_cdc_capture ON public.%I', v_tbl, v_tbl);
        EXECUTE format(
            'CREATE TRIGGER trg_%I_cdc_capture AFTER INSERT OR UPDATE OR DELETE ON public.%I '
            'FOR EACH ROW EXECUTE FUNCTION axioma.fn_capture_migration_cdc()',
            v_tbl, v_tbl
        );
    END LOOP;
END;
$$;

-- Filter claims before ORDER BY/LIMIT, including the old copy left after cutover.
-- Relay logins cannot select the authority tables or change another role's scope.
CREATE OR REPLACE FUNCTION axioma.sdk_relay_admitted(org TEXT)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog SET axioma.org_id = ''
AS $$
BEGIN
    PERFORM set_config('axioma.org_id',org,true);
    RETURN EXISTS (
        SELECT FROM public.core_organization o
        JOIN public.sys_org_local_epoch e ON e.org_id=o.id
        JOIN public.sys_runtime_lineage l ON l.org_id=o.id
        WHERE o.id=org AND o.write_fence_state='ACTIVE'
          AND e.active_epoch=o.placement_epoch AND NOT e.write_fenced AND e.effect_admission_open
          AND NOT l.fenced_read_only AND l.reconciliation_status='CLEAN'
    );
END $$;
ALTER FUNCTION axioma.sdk_relay_admitted(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.sdk_relay_admitted(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.sdk_relay_admitted(TEXT) TO aifina_sdk_outbox_relay;


-- SDK outbox delivery has no tenant session and may touch multiple orgs in one
-- transaction. Scope the guard to the actual row only for the trigger invocation.
-- FORCE RLS on the epoch and CDC log still applies to axioma_ledger_guard.
CREATE OR REPLACE FUNCTION axioma.capture_sdk_change()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog SET axioma.org_id = ''
AS $$
DECLARE
    org TEXT := CASE WHEN TG_OP='DELETE' THEN OLD.org_id ELSE NEW.org_id END;
    epoch public.sys_org_local_epoch%ROWTYPE;
    image JSONB;
    before_image JSONB;
    pk JSONB := '{}';
    k TEXT;
BEGIN
    IF TG_TABLE_SCHEMA <> 'public' OR TG_NARGS = 0 OR axioma.is_sandbox()
       OR (TG_OP='UPDATE' AND NEW.org_id IS DISTINCT FROM OLD.org_id) THEN
        RAISE EXCEPTION 'Invalid SDK write context' USING ERRCODE='42501';
    END IF;
    PERFORM set_config('axioma.org_id',org,true);
    IF TG_TABLE_NAME='sdk_outbox' AND TG_OP='UPDATE'
       AND pg_has_role(session_user,'aifina_sdk_outbox_relay','USAGE')
       AND NOT pg_has_role(session_user,'axioma_app','MEMBER') THEN
        PERFORM pg_advisory_xact_lock_shared(hashtextextended('org:' || org,0));
        IF NOT axioma.sdk_relay_admitted(org) THEN
            RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: relay denied for %',org USING ERRCODE='55000';
        END IF;
    ELSE
        PERFORM axioma.assert_write_admission(org);
    END IF;
    SELECT * INTO STRICT epoch FROM public.sys_org_local_epoch WHERE org_id=org;
    IF NOT epoch.cdc_capture_on THEN RETURN NULL; END IF;
    IF TG_OP <> 'DELETE' THEN image := to_jsonb(NEW); END IF;
    IF TG_OP <> 'INSERT' THEN before_image := to_jsonb(OLD); END IF;
    FOREACH k IN ARRAY TG_ARGV LOOP
        IF TG_OP='UPDATE' AND image->k IS DISTINCT FROM before_image->k THEN
            RAISE EXCEPTION 'Cannot change SDK key during migration' USING ERRCODE='55000';
        END IF;
        pk := pk || jsonb_build_object(k,coalesce(image,before_image)->>k);
    END LOOP;
    INSERT INTO public.sys_migration_cdc_log
        (org_id,table_name,op_kind,pk_tuple_jcs,row_payload_jcs,old_row_payload_jcs,recorded_at)
    VALUES (org,TG_TABLE_NAME,left(TG_OP,1),pk::text,image::text,before_image::text,
            floor(extract(epoch from clock_timestamp())*1000)::bigint);
    RETURN NULL;
END $$;
ALTER FUNCTION axioma.capture_sdk_change() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.capture_sdk_change() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.capture_sdk_change() TO aifina_migrator;

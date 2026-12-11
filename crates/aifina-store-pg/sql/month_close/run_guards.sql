-- PostgreSQL 19 guards for MonthCloseDAG (`fin_month_close_run` finalization & soft-post admission).

CREATE OR REPLACE FUNCTION axioma.guard_month_close_run() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_RUN_IMMUTABLE' USING ERRCODE = '23514';
    END IF;
    IF TG_OP = 'INSERT' THEN
        IF NEW.status <> 'RUNNING' OR NEW.completed_stages_jcs <> '[]' THEN
            RAISE EXCEPTION 'ERR_MONTH_CLOSE_MUST_START_RUNNING' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    -- UPDATE: RUNNING -> RUNNING (precheck/stage progress), RUNNING -> SUCCEEDED|FAILED_ROLLED_BACK, or SUCCEEDED -> SUPERSEDED
    IF OLD.status = 'RUNNING' AND NEW.status = 'RUNNING' THEN
        IF NEW.org_id IS DISTINCT FROM OLD.org_id
           OR NEW.book_code IS DISTINCT FROM OLD.book_code
           OR NEW.posting_period IS DISTINCT FROM OLD.posting_period
           OR NEW.is_year_reformation IS DISTINCT FROM OLD.is_year_reformation
           OR NEW.license_admission_epoch IS DISTINCT FROM OLD.license_admission_epoch
           OR NEW.input_fingerprint IS DISTINCT FROM OLD.input_fingerprint THEN
            RAISE EXCEPTION 'ERR_MONTH_CLOSE_IMMUTABLE_KEY' USING ERRCODE = '23514';
        END IF;
        IF NEW.completed_stages_jcs IS DISTINCT FROM OLD.completed_stages_jcs
           AND COALESCE(current_setting('axioma.month_close_stage_recording', true), '') <> NEW.id THEN
            RAISE EXCEPTION 'ERR_MONTH_CLOSE_STAGE_GUARD' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    IF OLD.status = 'RUNNING' AND NEW.status IN ('SUCCEEDED', 'FAILED_ROLLED_BACK') THEN
        IF NEW.status = 'SUCCEEDED' THEN
            IF NEW.completed_at IS NULL
               OR ABS(NEW.pbu18_identity_residual_minor) > ((NEW.pbu18_rounded_terms_count + 1) / 2)
               OR COALESCE(current_setting('axioma.month_close_finalizing', true), '') <> NEW.id THEN
                RAISE EXCEPTION 'ERR_MONTH_CLOSE_FINALIZE_GUARD' USING ERRCODE = '23514';
            END IF;
        END IF;
        RETURN NEW;
    END IF;
    IF OLD.status = 'SUCCEEDED' AND NEW.status = 'SUPERSEDED' THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'ERR_MONTH_CLOSE_INVALID_TRANSITION' USING ERRCODE = '23514';
END $$;
ALTER FUNCTION axioma.guard_month_close_run() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_month_close_run() FROM PUBLIC;
DROP TRIGGER IF EXISTS trg_guard_month_close_run ON public.fin_month_close_run;
CREATE TRIGGER trg_guard_month_close_run
    BEFORE INSERT OR UPDATE OR DELETE ON public.fin_month_close_run
    FOR EACH ROW EXECUTE FUNCTION axioma.guard_month_close_run();

CREATE OR REPLACE FUNCTION axioma.record_month_close_stage(
    p_run_id text,
    p_stage text
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_org text := current_setting('axioma.org_id');
    v_stages jsonb;
BEGIN
    IF p_stage NOT IN (
        'STAGE0_PRECHECK','STAGE1A_ASSETS','STAGE1B_PREPAID_DEFERRED','STAGE1C_VACATION_RESERVE',
        'STAGE1D_AVCO_TRUE_UP','STAGE2_FX_REVALUATION','STAGE3_DOUBTFUL_DEBT','STAGE4_NORMATIVE_EXPENSES',
        'STAGE6V_VAT_PROPORTION','STAGE5_COST_POOLS','STAGE6_ADMIN_SELLING','STAGE7_FINANCIAL_RESULT',
        'STAGE8_CURRENT_TAX','STAGE9_DEFERRED_TAX','STAGE10_FINALIZE','STAGE11_YEAR_REFORMATION'
    ) THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_INVALID_STAGE' USING ERRCODE = '23514';
    END IF;
    SELECT completed_stages_jcs::jsonb INTO v_stages
    FROM public.fin_month_close_run
    WHERE org_id = v_org AND id = p_run_id AND status = 'RUNNING'
    FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CLOSE_RUN_NOT_RUNNING' USING ERRCODE = '23514';
    END IF;
    IF NOT (v_stages ? p_stage) THEN
        v_stages := v_stages || to_jsonb(p_stage);
        PERFORM set_config('axioma.month_close_stage_recording', p_run_id, true);
        UPDATE public.fin_month_close_run
        SET completed_stages_jcs = v_stages::text
        WHERE org_id = v_org AND id = p_run_id AND status = 'RUNNING';
    END IF;
END $$;
ALTER FUNCTION axioma.record_month_close_stage(text, text) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.record_month_close_stage(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.record_month_close_stage(text, text) TO axioma_app;

CREATE OR REPLACE FUNCTION axioma.admit_close_run_entry(
    p_close_run_id text,
    p_book_code text,
    p_period_id text,
    p_entry_id text
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_org text := current_setting('axioma.org_id');
    v_actor text := current_setting('axioma.actor_id');
    v_epoch bigint;
    v_status text;
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM public.fin_month_close_run
        WHERE org_id = v_org AND id = p_close_run_id AND status = 'RUNNING'
          AND book_code = p_book_code AND posting_period = p_period_id
    ) THEN
        RAISE EXCEPTION 'ERR_CLOSE_RUN_NOT_RUNNING' USING ERRCODE = '23514';
    END IF;
    SELECT lock_status, lock_epoch INTO v_status, v_epoch
    FROM public.fin_period_lock
    WHERE org_id = v_org AND book_code = p_book_code AND period_id = p_period_id
    FOR SHARE;
    IF v_status = 'SOFT_CLOSED' THEN
        INSERT INTO public.fin_soft_post_admission
            (org_id, entry_id, book_code, period_id, actor_id, lock_epoch, close_run_id, override_reason)
        VALUES
            (v_org, p_entry_id, p_book_code, p_period_id, v_actor, v_epoch, p_close_run_id, NULL)
        ON CONFLICT (org_id, entry_id) DO NOTHING;
    ELSIF v_status IN ('HARD_CLOSED', 'BFO_APPROVED_SEALED') THEN
        RAISE EXCEPTION 'ERR_PERIOD_CLOSED' USING ERRCODE = '23514';
    END IF;
END $$;
ALTER FUNCTION axioma.admit_close_run_entry(text, text, text, text) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.admit_close_run_entry(text, text, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.admit_close_run_entry(text, text, text, text) TO axioma_app;

CREATE OR REPLACE FUNCTION axioma.finalize_month_close_run(
    p_run_id text,
    p_rounded_terms integer,
    p_residual_minor bigint,
    p_completed_at bigint
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_org text := current_setting('axioma.org_id');
    v_book text;
    v_period text;
    v_is_year_ref boolean;
    v_precheck jsonb;
    v_stages jsonb;
    v_req_stages text[] := ARRAY[
        'STAGE0_PRECHECK','STAGE1A_ASSETS','STAGE1B_PREPAID_DEFERRED','STAGE1C_VACATION_RESERVE',
        'STAGE1D_AVCO_TRUE_UP','STAGE2_FX_REVALUATION','STAGE3_DOUBTFUL_DEBT','STAGE4_NORMATIVE_EXPENSES',
        'STAGE5_COST_POOLS','STAGE6_ADMIN_SELLING','STAGE7_FINANCIAL_RESULT','STAGE8_CURRENT_TAX',
        'STAGE9_DEFERRED_TAX','STAGE10_FINALIZE'
    ];
    v_90_bu bigint;
    v_90_nu bigint;
    v_91_bu bigint;
    v_91_nu bigint;
BEGIN
    IF ABS(p_residual_minor) > ((p_rounded_terms + 1) / 2) THEN
        RAISE EXCEPTION 'ERR_PBU18_RECONCILIATION_MISMATCH' USING ERRCODE = '23514';
    END IF;
    SELECT book_code, posting_period, is_year_reformation,
           precheck_36_report_jcs::jsonb, completed_stages_jcs::jsonb
    INTO v_book, v_period, v_is_year_ref, v_precheck, v_stages
    FROM public.fin_month_close_run
    WHERE org_id = v_org AND id = p_run_id AND status = 'RUNNING'
    FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_FINALIZE_GUARD' USING ERRCODE = '23514';
    END IF;
    IF COALESCE(v_precheck->>'passed', 'false') <> 'true'
       OR COALESCE((v_precheck->>'checksEvaluated')::integer, 0) <> 36 THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_PRECHECK_INCOMPLETE' USING ERRCODE = '23514';
    END IF;
    IF NOT (v_stages ?& v_req_stages) THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_STAGES_INCOMPLETE' USING ERRCODE = '23514';
    END IF;
    IF substr(v_period, 6, 2) IN ('03', '06', '09', '12') THEN
        IF NOT (v_stages ? 'STAGE6V_VAT_PROPORTION')
           OR NOT EXISTS (
               SELECT 1 FROM public.tax_vat_170_proportion_snap
               WHERE org_id = v_org AND close_run_id = p_run_id
           )
           OR EXISTS (
               SELECT 1 FROM public.tax_vat_170_proportion_snap
               WHERE org_id = v_org AND close_run_id = p_run_id
                 AND mixed_pool_vat_19_minor > 0 AND posted_entry_id IS NULL
           ) THEN
            RAISE EXCEPTION 'ERR_MONTH_CLOSE_VAT170_MISSING' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF v_is_year_ref AND NOT (v_stages ? 'STAGE11_YEAR_REFORMATION') THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_REFORMATION_MISSING' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM public.fin_period_lock
        WHERE org_id = v_org AND book_code = v_book AND period_id = v_period AND lock_status = 'SOFT_CLOSED'
    ) THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_PERIOD_NOT_SOFT_CLOSED' USING ERRCODE = '23514';
    END IF;
    SELECT COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0),
           COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END), 0)
    INTO v_90_bu, v_90_nu
    FROM public.fin_journal_line l
    JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
    JOIN public.fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = v_org AND e.book_code = v_book AND e.posting_period = v_period AND av.code LIKE '90.%';
    SELECT COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0),
           COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END), 0)
    INTO v_91_bu, v_91_nu
    FROM public.fin_journal_line l
    JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
    JOIN public.fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = v_org AND e.book_code = v_book AND e.posting_period = v_period AND av.code LIKE '91.%';
    IF v_90_bu <> 0 OR v_90_nu <> 0 OR v_91_bu <> 0 OR v_91_nu <> 0 THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_PNL_UNCLOSED' USING ERRCODE = '23514';
    END IF;
    IF v_is_year_ref AND EXISTS (
        SELECT 1
        FROM public.fin_journal_line l
        JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
        JOIN public.fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
        WHERE l.org_id = v_org AND e.book_code = v_book
          AND e.posting_period LIKE substr(v_period, 1, 4) || '-%'
          AND (av.code LIKE '90.%' OR av.code LIKE '91.%' OR av.code LIKE '99.%')
        GROUP BY av.code
        HAVING SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) <> 0
    ) THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_REFORMATION_UNCLOSED' USING ERRCODE = '23514';
    END IF;
    -- Per-category, per-channel, per-rate separate 09/77 & TD reconciliation (no cross-category netting).
    IF EXISTS (
        SELECT 1 FROM public.tax_deferred_item_snap i
        WHERE i.org_id = v_org AND i.close_run_id = p_run_id
          AND NOT EXISTS (
              SELECT 1 FROM public.tax_deferred_balance_snap b
              WHERE b.org_id = i.org_id AND b.close_run_id = i.close_run_id
                AND b.pbu18_category = i.pbu18_category AND b.pbu18_origin = i.pbu18_origin
                AND b.profit_tax_rate_num = i.profit_tax_rate_num AND b.profit_tax_rate_den = i.profit_tax_rate_den
          )
    ) OR EXISTS (
        SELECT 1 FROM public.tax_deferred_balance_snap b
        WHERE b.org_id = v_org AND b.close_run_id = p_run_id
          AND (
              b.target_ono_77_minor <> COALESCE((
                  SELECT SUM(CASE WHEN i.deferred_tax_minor > 0 THEN i.deferred_tax_minor ELSE 0 END)
                  FROM public.tax_deferred_item_snap i
                  WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                    AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                    AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
              ), 0)
              OR b.target_ona_09_minor <> COALESCE((
                  SELECT SUM(CASE WHEN i.deferred_tax_minor < 0 THEN -i.deferred_tax_minor ELSE 0 END)
                  FROM public.tax_deferred_item_snap i
                  WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                    AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                    AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
              ), 0)
              OR b.taxable_td_sum_minor <> COALESCE((
                  SELECT SUM(CASE WHEN i.closing_td_minor > 0 THEN i.closing_td_minor ELSE 0 END)
                  FROM public.tax_deferred_item_snap i
                  WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                    AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                    AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
              ), 0)
              OR b.deductible_td_sum_minor <> COALESCE((
                  SELECT SUM(CASE WHEN i.closing_td_minor < 0 THEN -i.closing_td_minor ELSE 0 END)
                  FROM public.tax_deferred_item_snap i
                  WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                    AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                    AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
              ), 0)
              OR ((b.delta_ona_09_minor <> 0 OR b.delta_ono_77_minor <> 0) AND b.posted_entry_id IS NULL)
          )
    ) THEN
        RAISE EXCEPTION 'ERR_PBU18_AGGREGATE_MISMATCH' USING ERRCODE = '23514';
    END IF;
    PERFORM set_config('axioma.month_close_finalizing', p_run_id, true);
    UPDATE public.fin_month_close_run
    SET status = 'SUCCEEDED',
        pbu18_rounded_terms_count = p_rounded_terms,
        pbu18_identity_residual_minor = p_residual_minor,
        completed_at = p_completed_at
    WHERE org_id = v_org AND id = p_run_id AND status = 'RUNNING';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_FINALIZE_GUARD' USING ERRCODE = '23514';
    END IF;
END $$;
ALTER FUNCTION axioma.finalize_month_close_run(text, integer, bigint, bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.finalize_month_close_run(text, integer, bigint, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.finalize_month_close_run(text, integer, bigint, bigint) TO axioma_app;

CREATE OR REPLACE FUNCTION axioma.ensure_period_soft_closed_from_run(
    p_run_id text,
    p_book_code text,
    p_period_id text,
    p_now_ms bigint
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_org text := current_setting('axioma.org_id');
    v_actor text := current_setting('axioma.actor_id');
    v_status text;
    v_epoch bigint;
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM public.fin_month_close_run
        WHERE org_id = v_org AND id = p_run_id AND status = 'RUNNING'
          AND book_code = p_book_code AND posting_period = p_period_id
    ) THEN
        RAISE EXCEPTION 'ERR_CLOSE_RUN_NOT_RUNNING' USING ERRCODE = '23514';
    END IF;
    INSERT INTO public.fin_period_lock
        (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at)
    VALUES (v_org, p_book_code, p_period_id, 'OPEN', 1, v_actor, p_now_ms)
    ON CONFLICT (org_id, book_code, period_id) DO NOTHING;
    SELECT lock_status, lock_epoch INTO v_status, v_epoch
    FROM public.fin_period_lock
    WHERE org_id = v_org AND book_code = p_book_code AND period_id = p_period_id
    FOR UPDATE;
    IF v_status = 'OPEN' THEN
        UPDATE public.fin_period_lock
        SET lock_status = 'SOFT_CLOSED', lock_epoch = v_epoch + 1, updated_by = v_actor, updated_at = p_now_ms
        WHERE org_id = v_org AND book_code = p_book_code AND period_id = p_period_id;
    ELSIF v_status IN ('HARD_CLOSED', 'BFO_APPROVED_SEALED') THEN
        RAISE EXCEPTION 'ERR_PERIOD_CLOSED' USING ERRCODE = '23514';
    END IF;
END $$;
ALTER FUNCTION axioma.ensure_period_soft_closed_from_run(text, text, text, bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.ensure_period_soft_closed_from_run(text, text, text, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.ensure_period_soft_closed_from_run(text, text, text, bigint) TO axioma_app;

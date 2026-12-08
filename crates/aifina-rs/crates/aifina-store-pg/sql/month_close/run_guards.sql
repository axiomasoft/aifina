-- PostgreSQL 19 guards for MonthCloseDAG (`fin_month_close_run` finalization & soft-post admission).

CREATE OR REPLACE FUNCTION axioma.guard_month_close_run() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_MONTH_CLOSE_RUN_IMMUTABLE' USING ERRCODE = '23514';
    END IF;
    IF TG_OP = 'INSERT' THEN
        IF NEW.status <> 'RUNNING' THEN
            RAISE EXCEPTION 'ERR_MONTH_CLOSE_MUST_START_RUNNING' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    -- UPDATE: only RUNNING -> SUCCEEDED | FAILED_ROLLED_BACK, RUNNING -> RUNNING (precheck update), or SUCCEEDED -> SUPERSEDED
    IF OLD.status = 'RUNNING' AND NEW.status = 'RUNNING' THEN
        IF NEW.org_id IS DISTINCT FROM OLD.org_id
           OR NEW.book_code IS DISTINCT FROM OLD.book_code
           OR NEW.posting_period IS DISTINCT FROM OLD.posting_period
           OR NEW.input_fingerprint IS DISTINCT FROM OLD.input_fingerprint THEN
            RAISE EXCEPTION 'ERR_MONTH_CLOSE_IMMUTABLE_KEY' USING ERRCODE = '23514';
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
    v_item_sum bigint;
    v_bal_sum bigint;
BEGIN
    IF ABS(p_residual_minor) > ((p_rounded_terms + 1) / 2) THEN
        RAISE EXCEPTION 'ERR_PBU18_RECONCILIATION_MISMATCH' USING ERRCODE = '23514';
    END IF;
    SELECT COALESCE(SUM(deferred_tax_minor), 0) INTO v_item_sum
    FROM public.tax_deferred_item_snap WHERE org_id = v_org AND close_run_id = p_run_id;
    SELECT COALESCE(SUM(target_ono_77_minor - target_ona_09_minor), 0) INTO v_bal_sum
    FROM public.tax_deferred_balance_snap WHERE org_id = v_org AND close_run_id = p_run_id;
    IF v_item_sum <> v_bal_sum THEN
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

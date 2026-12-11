-- PostgreSQL 19 guards for `pay_calc_register`: GiST overlap exclusion, M1 retro ban, closed-month immutability.

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'excl_pay_calc_active_time_overlap'
    ) THEN
        ALTER TABLE public.pay_calc_register
        ADD CONSTRAINT excl_pay_calc_active_time_overlap
        EXCLUDE USING gist (
            org_id WITH =,
            employment_id WITH =,
            priority_band WITH =,
            daterange(axioma.parse_iso_date(for_start_date), axioma.parse_iso_date(for_end_date), '[]') WITH &&
        ) WHERE (component_class = 'TIME_BASED' AND NOT is_retro_delta AND NOT is_superseded);
    END IF;
END $$;

CREATE OR REPLACE FUNCTION axioma.guard_pay_calc_register() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_month text;
    v_org text;
    v_mode text;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_PAY_REGISTER_IMMUTABLE' USING ERRCODE = '23514';
    END IF;
    v_org := COALESCE(NEW.org_id, OLD.org_id);
    v_month := COALESCE(OLD.in_period_month, NEW.in_period_month);
    IF EXISTS (
        SELECT 1 FROM public.fin_period_lock
        WHERE org_id = v_org AND book_code = 'RSBU' AND period_id = v_month
          AND lock_status IN ('SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')
    ) THEN
        RAISE EXCEPTION 'ERR_PAY_PERIOD_CLOSED' USING ERRCODE = '23514';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD.in_period_month <> NEW.in_period_month OR OLD.amount_minor <> NEW.amount_minor THEN
            RAISE EXCEPTION 'ERR_PAY_REGISTER_IMMUTABLE' USING ERRCODE = '23514';
        END IF;
    END IF;
    -- M1 Lite mode rejects retro deltas & displacements; Phase 11 enables them via org_setting without DDL!
    SELECT value::jsonb->>'mode' INTO v_mode
    FROM public.org_setting
    WHERE org_id = v_org AND key = 'payroll.engine_mode';
    IF COALESCE(v_mode, 'M1_LITE') = 'M1_LITE' THEN
        IF NEW.is_retro_delta OR NEW.displaces_entry_id IS NOT NULL OR NEW.in_period_month <> NEW.for_period_month THEN
            RAISE EXCEPTION 'ERR_PAY_M1_RETRO_FORBIDDEN' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_pay_calc_register() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_pay_calc_register() FROM PUBLIC;
DROP TRIGGER IF EXISTS trg_guard_pay_calc_register ON public.pay_calc_register;
CREATE TRIGGER trg_guard_pay_calc_register
    BEFORE INSERT OR UPDATE OR DELETE ON public.pay_calc_register
    FOR EACH ROW EXECUTE FUNCTION axioma.guard_pay_calc_register();

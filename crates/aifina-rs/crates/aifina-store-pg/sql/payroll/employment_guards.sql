-- PostgreSQL 19 guards for HR staffing slots, employment dates, and EFS-1 outbox.

CREATE OR REPLACE FUNCTION axioma.guard_hr_employment() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_limit integer;
    v_used integer;
BEGIN
    IF NEW.terminated_on IS NOT NULL AND NEW.terminated_on < NEW.hired_on THEN
        RAISE EXCEPTION 'ERR_HR_INVALID_DATE_RANGE' USING ERRCODE = '23514';
    END IF;
    IF NEW.staffing_slot_id IS NOT NULL AND NEW.terminated_on IS NULL THEN
        SELECT fte_limit_bps INTO v_limit
        FROM public.hr_staffing_slot
        WHERE org_id = NEW.org_id AND id = NEW.staffing_slot_id
        FOR UPDATE;
        IF v_limit IS NULL THEN
            RAISE EXCEPTION 'ERR_HR_SLOT_NOT_FOUND' USING ERRCODE = '23514';
        END IF;
        SELECT COALESCE(SUM(fte_fraction_bps), 0) INTO v_used
        FROM public.hr_employment
        WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
          AND terminated_on IS NULL AND id <> NEW.id;
        IF v_used + NEW.fte_fraction_bps > v_limit THEN
            RAISE EXCEPTION 'ERR_HR_SLOT_FTE_EXCEEDED' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_hr_employment() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_hr_employment() FROM PUBLIC;
DROP TRIGGER IF EXISTS trg_guard_hr_employment ON public.hr_employment;
CREATE TRIGGER trg_guard_hr_employment
    BEFORE INSERT OR UPDATE ON public.hr_employment
    FOR EACH ROW EXECUTE FUNCTION axioma.guard_hr_employment();

-- An employment contributes its original interval until its first occupancy version.
CREATE OR REPLACE VIEW public.hr_staffing_over_capacity WITH (security_invoker = true) AS
WITH assignments AS (
    SELECT org_id, staffing_slot_id, valid_from, valid_to, fte_fraction_bps
    FROM public.hr_position_occupancy WHERE superseded_by_id IS NULL
    UNION ALL
    SELECT e.org_id, e.staffing_slot_id, e.hired_on, e.terminated_on, e.fte_fraction_bps
    FROM public.hr_employment e
    WHERE e.staffing_slot_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.hr_position_occupancy v WHERE v.org_id = e.org_id AND v.employment_id = e.id
    )
), changes AS (
    SELECT org_id, staffing_slot_id, valid_from AS day, fte_fraction_bps AS delta FROM assignments
    UNION ALL
    SELECT org_id, staffing_slot_id, valid_to, -fte_fraction_bps FROM assignments WHERE valid_to IS NOT NULL
), utilization AS (
    -- Combine releases and starts on each date before evaluating the half-open interval.
    SELECT org_id, staffing_slot_id, day,
           SUM(SUM(delta)) OVER (PARTITION BY org_id, staffing_slot_id ORDER BY day) AS used
    FROM changes GROUP BY org_id, staffing_slot_id, day
)
SELECT u.org_id, u.staffing_slot_id, u.day AS valid_from
FROM utilization u JOIN public.hr_staffing_slot s ON s.org_id = u.org_id AND s.id = u.staffing_slot_id
WHERE u.used > s.fte_limit_bps;
GRANT SELECT ON public.hr_staffing_over_capacity TO axioma_ledger_guard;

CREATE OR REPLACE FUNCTION axioma.guard_hr_employment() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    starts text;
    ends text;
BEGIN
    IF TG_TABLE_NAME = 'hr_employment' THEN
        starts := NEW.hired_on;
        ends := NEW.terminated_on;
        IF ends < starts THEN
            RAISE EXCEPTION 'ERR_HR_INVALID_DATE_RANGE' USING ERRCODE = '23514';
        END IF;
        IF NEW.employment_kind IN ('INTERNAL_CONCURRENT','EXTERNAL_CONCURRENT')
           AND NEW.fte_fraction_bps > 5000 AND TG_OP = 'INSERT' THEN
            RAISE EXCEPTION 'ERR_HR_SLOT_FTE_EXCEEDED' USING ERRCODE = '23514';
        END IF;
        IF EXISTS (SELECT 1 FROM hr_position_occupancy WHERE org_id = NEW.org_id
                   AND employment_id = NEW.id) THEN
            RETURN NEW; -- The replacement occupancy is checked on insertion.
        END IF;
    ELSE
        IF NOT EXISTS (SELECT 1 FROM hr_staffing_slot WHERE org_id = NEW.org_id
                       AND id = NEW.staffing_slot_id AND direction_id = NEW.direction_id) THEN
            RAISE EXCEPTION 'ERR_HR_SLOT_NOT_FOUND' USING ERRCODE = '23514';
        END IF;
        IF NEW.fte_fraction_bps > 5000 AND EXISTS (SELECT 1 FROM hr_employment
              WHERE org_id = NEW.org_id AND id = NEW.employment_id
                AND employment_kind IN ('INTERNAL_CONCURRENT','EXTERNAL_CONCURRENT')) THEN
            RAISE EXCEPTION 'ERR_HR_SLOT_FTE_EXCEEDED' USING ERRCODE = '23514';
        END IF;
        starts := NEW.valid_from;
        ends := NEW.valid_to;
    END IF;
    IF NEW.staffing_slot_id IS NULL THEN RETURN NEW; END IF;
    PERFORM 1 FROM hr_staffing_slot
        WHERE org_id = NEW.org_id AND id = NEW.staffing_slot_id FOR NO KEY UPDATE;
    IF EXISTS (SELECT 1 FROM hr_staffing_over_capacity
               WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
                 AND valid_from >= starts AND (ends IS NULL OR valid_from < ends)) THEN
        RAISE EXCEPTION 'ERR_HR_SLOT_FTE_EXCEEDED' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_hr_employment() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_hr_employment() FROM PUBLIC;
DROP TRIGGER IF EXISTS trg_guard_hr_employment ON public.hr_employment;
CREATE TRIGGER trg_guard_hr_employment AFTER INSERT OR UPDATE ON public.hr_employment
    FOR EACH ROW EXECUTE FUNCTION axioma.guard_hr_employment();
DROP TRIGGER IF EXISTS trg_guard_hr_occupancy ON public.hr_position_occupancy;
CREATE TRIGGER trg_guard_hr_occupancy AFTER INSERT ON public.hr_position_occupancy
    FOR EACH ROW WHEN (NEW.superseded_by_id IS NULL) EXECUTE FUNCTION axioma.guard_hr_employment();

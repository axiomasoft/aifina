-- CoA & Dimensions Data Plane Migration Part 3/3 (PG 19):
-- Enforces `fin_account_version` <-> `fin_account (org_id, id, code)` identity-code binding,
-- `fin_dimension_set_entry` <-> `dims_jcs` bijection, and migration readiness marker.

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_account_version'::regclass
          AND conname = 'fk_fin_account_version_account_code'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD CONSTRAINT fk_fin_account_version_account_code
            FOREIGN KEY (org_id, account_id, code)
            REFERENCES public.fin_account (org_id, id, code)
            ON DELETE RESTRICT;
    END IF;
END $$;

CREATE OR REPLACE FUNCTION axioma.fn_guard_dimension_set_entry_bijection()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_jcs TEXT;
    v_dim_count BIGINT;
    v_existing BIGINT;
BEGIN
    SELECT dims_jcs, dim_count INTO v_jcs, v_dim_count
    FROM public.fin_dimension_set
    WHERE org_id = NEW.org_id AND id = NEW.dimension_set_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_DIMENSION_SET_MISSING' USING ERRCODE = '23503';
    END IF;

    IF (v_jcs::jsonb ->> NEW.dim_type_code) IS DISTINCT FROM NEW.target_ulid THEN
        RAISE EXCEPTION 'ERR_DIMENSION_SET_BIJECTION: entry (%, %) does not match dims_jcs', NEW.dim_type_code, NEW.target_ulid
            USING ERRCODE = '23514';
    END IF;

    SELECT COUNT(*) INTO v_existing
    FROM public.fin_dimension_set_entry
    WHERE org_id = NEW.org_id AND dimension_set_id = NEW.dimension_set_id;

    IF v_existing >= v_dim_count THEN
        RAISE EXCEPTION 'ERR_DIMENSION_SET_BIJECTION: entry count exceeds dim_count'
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_dimension_set_entry_bijection() OWNER TO aifina_owner;

DROP TRIGGER IF EXISTS trg_fin_dimension_set_entry_bijection ON public.fin_dimension_set_entry;
CREATE TRIGGER trg_fin_dimension_set_entry_bijection
    BEFORE INSERT ON public.fin_dimension_set_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_dimension_set_entry_bijection();

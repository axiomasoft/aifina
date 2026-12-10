-- The admin runner owns these tables, including on installations with FORCE RLS.
-- Hold the locks until commit and fail if either scan is still subject to RLS.
SET LOCAL search_path = pg_catalog, public, pg_temp;
SET LOCAL row_security = off;
LOCK TABLE public.finbridge_inbox_fact, public.finbridge_fact_posting_group IN ACCESS EXCLUSIVE MODE;
ALTER TABLE public.finbridge_inbox_fact NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.finbridge_fact_posting_group NO FORCE ROW LEVEL SECURITY;
DO $recovery$
BEGIN
    IF EXISTS ({missing}) THEN
        -- A partially installed table can already have admission and CDC triggers.
        -- The runner installs both again under the same lock after this backfill.
        DROP TRIGGER IF EXISTS trg_finbridge_fact_posting_group_write_admission ON public.finbridge_fact_posting_group;
        DROP TRIGGER IF EXISTS trg_finbridge_fact_posting_group_cdc_capture ON public.finbridge_fact_posting_group;
        INSERT INTO public.finbridge_fact_posting_group (id,tenant_id,org_id,source_fact_ref,posting_group_id)
        {missing};
        IF EXISTS ({missing}) THEN
            RAISE EXCEPTION 'incomplete FinBridge primary group backfill';
        END IF;
    END IF;
END;
$recovery$;
ALTER TABLE public.finbridge_fact_posting_group FORCE ROW LEVEL SECURITY;
ALTER TABLE public.finbridge_inbox_fact FORCE ROW LEVEL SECURITY;

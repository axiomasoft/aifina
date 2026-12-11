DO $recovery$
DECLARE
    expected bigint;
    copied bigint;
BEGIN
    IF to_regclass('public.uq_finbridge_quarantine_economic') IS NOT NULL THEN
        -- The migrator inherits table ownership but has NOBYPASSRLS. Hold both locks
        -- until commit so the temporary owner access is invisible to app sessions.
        LOCK TABLE public.finbridge_quarantine, public.finbridge_economic_identity IN ACCESS EXCLUSIVE MODE;
        ALTER TABLE public.finbridge_quarantine NO FORCE ROW LEVEL SECURITY;
        ALTER TABLE public.finbridge_economic_identity NO FORCE ROW LEVEL SECURITY;
        SELECT count(economic_content_sha256) INTO expected FROM public.finbridge_quarantine;
        INSERT INTO public.finbridge_economic_identity(id, tenant_id, org_id, source_fact_ref, economic_content_sha256)
        SELECT id, tenant_id, org_id, source_fact_ref, economic_content_sha256
        FROM public.finbridge_quarantine WHERE economic_content_sha256 IS NOT NULL;
        GET DIAGNOSTICS copied = ROW_COUNT;
        IF copied <> expected THEN
            RAISE EXCEPTION 'incomplete FinBridge identity backfill';
        END IF;
        ALTER TABLE public.finbridge_quarantine ADD {economic_fk};
        DROP INDEX public.uq_finbridge_quarantine_economic;
        ALTER TABLE public.finbridge_economic_identity FORCE ROW LEVEL SECURITY;
        ALTER TABLE public.finbridge_quarantine FORCE ROW LEVEL SECURITY;
    END IF;
END;
$recovery$;

CREATE OR REPLACE FUNCTION axioma.admit_soft_post(p_group text) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE
    org text := current_setting('axioma.org_id');
    actor text := current_setting('axioma.actor_id');
    posting jsonb;
BEGIN
    IF current_setting('axioma.active_persona') NOT IN ('chief_accountant','builtin.chief_accountant','cfo','builtin.cfo') THEN
        RAISE EXCEPTION 'ERR_SOFT_POST_ROLE' USING ERRCODE='42501';
    END IF;
    SELECT payload::jsonb INTO STRICT posting FROM public.fin_posting_group WHERE org_id=org AND id=p_group;
    IF nullif(btrim(posting->>'reason'),'') IS NULL OR EXISTS(
        SELECT 1 FROM public.fin_journal_entry WHERE org_id=org AND posting_group_id=p_group
    ) THEN RAISE EXCEPTION 'ERR_SOFT_POST_REASON'; END IF;
    INSERT INTO public.fin_soft_post_admission(org_id,entry_id,book_code,period_id,actor_id,lock_epoch,override_reason)
    SELECT org, (posting->'identities'->CAST(item.n-1 AS integer))->>'id',
           l.book_code,l.period_id,actor,l.lock_epoch,posting->>'reason'
    FROM jsonb_array_elements(posting->'posting'->'entries') WITH ORDINALITY AS item(e,n)
    JOIN public.fin_period_lock l ON l.org_id=org AND l.book_code=item.e->>'bookCode'
      AND l.period_id=substr(coalesce(item.e->>'occurredOn', posting->'posting'->>'occurredOn'),1,7)
    WHERE l.lock_status='SOFT_CLOSED' ORDER BY l.book_code FOR SHARE OF l;
    IF NOT FOUND THEN RAISE EXCEPTION 'ERR_NO_SOFT_PERIOD'; END IF;
END $$;
ALTER FUNCTION axioma.admit_soft_post(text) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.admit_soft_post(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.admit_soft_post(text) TO axioma_app;

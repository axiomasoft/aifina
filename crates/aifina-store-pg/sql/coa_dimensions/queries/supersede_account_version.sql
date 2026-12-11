UPDATE public.fin_account_version
SET superseded_at = $4, superseded_by_id = $5
WHERE org_id = $1 AND account_id = $2 AND id = $3 AND superseded_by_id IS NULL;

SELECT id FROM public.fin_account
WHERE org_id = $1 AND book_scope = $2 AND code = $3;

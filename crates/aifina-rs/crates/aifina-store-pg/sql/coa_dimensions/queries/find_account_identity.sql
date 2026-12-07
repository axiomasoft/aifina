SELECT book_scope, code
FROM public.fin_account
WHERE org_id = $1 AND id = $2;

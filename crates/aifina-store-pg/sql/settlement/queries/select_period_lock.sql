SELECT lock_status
FROM public.fin_period_lock
WHERE org_id = $1 AND book_code = $2 AND period_id = $3;

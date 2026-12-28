SELECT period_id
FROM public.fin_period_lock
WHERE org_id = $1 AND book_code = $2 AND lock_status <> 'OPEN'
ORDER BY period_id ASC;

SELECT cum_amount_minor, cum_base_minor
FROM public.fin_storno_ceiling
WHERE org_id = $1 AND orig_line_id = $2;

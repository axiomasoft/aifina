SELECT dimension_set_id
FROM public.fin_dimension_set_entry
WHERE org_id = $1 AND dim_type_code = $2 AND target_ulid = $3
ORDER BY dimension_set_id ASC;

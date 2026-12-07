SELECT dim_type_code, target_ulid
FROM public.fin_dimension_set_entry
WHERE org_id = $1 AND dimension_set_id = $2
ORDER BY dim_type_code ASC;

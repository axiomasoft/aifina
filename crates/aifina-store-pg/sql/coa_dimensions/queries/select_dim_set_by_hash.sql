SELECT id, canonical_blake3_hex, dims_jcs, dim_count
FROM public.fin_dimension_set
WHERE org_id = $1 AND canonical_blake3_hex = $2;

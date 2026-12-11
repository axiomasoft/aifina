INSERT INTO public.fin_dimension_set
    (id, org_id, created_at, canonical_blake3_hex, dims_jcs, dim_count)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT (org_id, canonical_blake3_hex) DO NOTHING;

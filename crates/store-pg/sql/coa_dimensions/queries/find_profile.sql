SELECT profile_id, book_scope, profile_version, profile_sha256, installed_at, updated_at
FROM public.fin_coa_profile
WHERE org_id = $1 AND profile_id = $2;

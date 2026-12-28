SELECT EXISTS (SELECT 1 FROM public.cst_record WHERE org_id = $1 AND id = $2)
    OR EXISTS (SELECT 1 FROM public.ext_identity_link WHERE org_id = $1 AND entity_kind = 'CST_OBJECT' AND internal_id = $2);

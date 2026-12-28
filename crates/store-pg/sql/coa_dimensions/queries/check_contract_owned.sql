SELECT EXISTS (SELECT 1 FROM public.cat_contract WHERE org_id = $1 AND id = $2);

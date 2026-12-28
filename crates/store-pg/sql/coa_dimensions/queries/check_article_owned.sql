SELECT EXISTS (SELECT 1 FROM public.ref_article WHERE org_id = $1 AND id = $2);

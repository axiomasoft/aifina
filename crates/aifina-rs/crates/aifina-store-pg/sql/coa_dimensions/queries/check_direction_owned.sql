SELECT EXISTS (SELECT 1 FROM public.ref_direction WHERE org_id = $1 AND id = $2);

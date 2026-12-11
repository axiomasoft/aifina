SELECT EXISTS (SELECT 1 FROM public.inv_availability_slot WHERE org_id = $1 AND item_variant_id = $2)
    OR EXISTS (SELECT 1 FROM public.ext_identity_link WHERE org_id = $1 AND entity_kind = 'ITEM' AND internal_id = $2);

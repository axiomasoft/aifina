SELECT id, hr_pii_vault_id, snils_blind_idx, inn_blind_idx, tax_residency_kind, is_eio_director
FROM public.hr_person
WHERE org_id = $1

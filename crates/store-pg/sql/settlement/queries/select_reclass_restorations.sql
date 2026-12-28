SELECT u.clearing_entry_id, u.vat_deduction_entry_id
FROM public.fin_settlement_batch u
JOIN public.fin_settlement_batch orig
  ON orig.org_id = u.org_id AND orig.id = u.reversal_of_batch_id
JOIN public.fin_settlement_leg l
  ON l.org_id = u.org_id AND l.batch_id = u.id
WHERE u.org_id = $1
  AND u.batch_kind = 'UNALLOCATION'
  AND orig.allocation_mode = 'retro_reclass'
  AND l.open_item_id = $2
ORDER BY u.created_at ASC, u.id COLLATE "C" ASC;

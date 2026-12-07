SELECT
    b.id, b.org_id, b.book_code, b.batch_kind, b.allocation_mode, b.expected_legs,
    b.reversal_of_batch_id, b.clearing_entry_id, b.vat_deduction_entry_id,
    b.fx_realized_entry_id, b.write_off_reason, b.created_at,
    EXISTS (
        SELECT 1 FROM public.fin_settlement_batch u
        WHERE u.org_id = b.org_id AND u.reversal_of_batch_id = b.id
    ) AS is_unallocated
FROM public.fin_settlement_batch b
WHERE b.org_id = $1
  AND ($2::TEXT IS NULL OR b.id = $2)
  AND (
      $3::TEXT IS NULL OR EXISTS (
          SELECT 1 FROM public.fin_settlement_leg l
          WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.open_item_id = $3
      )
  )
ORDER BY b.created_at ASC, b.id COLLATE "C" ASC;

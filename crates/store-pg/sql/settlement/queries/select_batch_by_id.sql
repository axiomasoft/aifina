SELECT
    b.id, b.org_id, b.book_code, b.batch_kind, b.allocation_mode, b.expected_legs,
    b.reversal_of_batch_id, b.clearing_entry_id, b.vat_deduction_entry_id,
    b.fx_realized_entry_id, b.write_off_reason, b.created_at,
    EXISTS (
        SELECT 1 FROM public.fin_settlement_batch u
        WHERE u.org_id = b.org_id AND u.reversal_of_batch_id = b.id
    ) AS is_unallocated
FROM public.fin_settlement_batch b
WHERE b.org_id = $1 AND b.id = $2;

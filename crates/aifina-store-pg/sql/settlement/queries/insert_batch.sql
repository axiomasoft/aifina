INSERT INTO public.fin_settlement_batch (
    id, org_id, book_code, batch_kind, allocation_mode, expected_legs,
    reversal_of_batch_id, clearing_entry_id, vat_deduction_entry_id,
    fx_realized_entry_id, write_off_reason, created_at
) VALUES (
    $1, $2, $3, $4, $5, $6,
    $7, $8, $9,
    $10, $11, $12
);

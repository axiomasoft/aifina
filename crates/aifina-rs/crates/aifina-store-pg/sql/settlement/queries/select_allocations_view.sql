SELECT
    a.id, a.book_code, a.invoice_item_id, a.advance_item_id, a.allocation_mode,
    a.allocated_amount_minor, a.allocated_bu_base_minor, a.allocated_vat_minor,
    a.clearing_entry_id, a.vat_deduction_entry_id, a.fx_realized_entry_id, a.created_at,
    oi.currency, e.functional_currency
FROM public.fin_settlement_allocation a
JOIN public.fin_open_item oi ON oi.org_id = a.org_id AND oi.id = a.invoice_item_id
JOIN public.fin_journal_entry e ON e.org_id = a.org_id AND e.id = a.clearing_entry_id
WHERE a.org_id = $1
  AND ($2::TEXT IS NULL OR a.id = $2)
ORDER BY a.created_at ASC, a.id COLLATE "C" ASC;

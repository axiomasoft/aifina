SELECT
    oi.id, oi.org_id, oi.book_code, oi.item_kind, oi.party_id, oi.contract_id, oi.agency_principal_party_id,
    oi.source_document_id, oi.source_entry_id, oi.vat_entry_id, oi.economic_date, oi.currency, oi.fx_settlement_mode,
    oi.orig_amount_minor, oi.open_amount_minor, oi.orig_bu_base_minor, oi.open_bu_base_minor,
    oi.orig_nu_base_minor, oi.open_nu_base_minor, oi.vat_rate_code, oi.vat_rate_num, oi.vat_rate_den,
    oi.vat_rounding_mode, oi.vat_subaccount_code, oi.orig_vat_minor, oi.open_vat_minor,
    oi.advance_vat_invoice_id, oi.status, oi.created_at, oi.updated_at, e.functional_currency
FROM public.fin_open_item oi
JOIN public.fin_journal_entry e ON e.org_id = oi.org_id AND e.id = oi.source_entry_id
WHERE oi.org_id = $1
  AND ($2::TEXT IS NULL OR oi.book_code = $2)
  AND ($3::TEXT IS NULL OR oi.party_id = $3)
  AND ($4::TEXT IS NULL OR oi.contract_id = $4)
  AND ($5::TEXT IS NULL OR oi.currency = $5)
  AND ($6::TEXT IS NULL OR oi.status = $6)
  AND ($7::TEXT IS NULL OR oi.id = $7)
ORDER BY oi.economic_date ASC, oi.id COLLATE "C" ASC;

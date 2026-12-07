SELECT
    id, org_id, book_code, item_kind, party_id, contract_id, agency_principal_party_id,
    source_document_id, source_entry_id, vat_entry_id, economic_date, currency, fx_settlement_mode,
    orig_amount_minor, open_amount_minor, orig_bu_base_minor, open_bu_base_minor,
    orig_nu_base_minor, open_nu_base_minor, vat_rate_code, vat_rate_num, vat_rate_den,
    vat_rounding_mode, vat_subaccount_code, orig_vat_minor, open_vat_minor,
    advance_vat_invoice_id, status, created_at, updated_at
FROM public.fin_open_item
WHERE org_id = $1
  AND ($2::TEXT IS NULL OR book_code = $2)
  AND ($3::TEXT IS NULL OR party_id = $3)
  AND ($4::TEXT IS NULL OR contract_id = $4)
  AND ($5::TEXT IS NULL OR currency = $5)
  AND ($6::TEXT IS NULL OR status = $6)
  AND ($7::TEXT IS NULL OR id = $7)
ORDER BY economic_date ASC, id COLLATE "C" ASC;

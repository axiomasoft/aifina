INSERT INTO public.fin_open_item (
    id, org_id, book_code, item_kind, party_id, contract_id, agency_principal_party_id,
    source_document_id, source_entry_id, vat_entry_id, economic_date, currency, fx_settlement_mode,
    orig_amount_minor, open_amount_minor, orig_bu_base_minor, open_bu_base_minor,
    orig_nu_base_minor, open_nu_base_minor, vat_rate_code, vat_rate_num, vat_rate_den,
    vat_rounding_mode, vat_subaccount_code, orig_vat_minor, open_vat_minor,
    advance_vat_invoice_id, status, created_at, updated_at
) VALUES (
    $1, $2, $3, $4, $5, $6, $7,
    $8, $9, $10, $11, $12, $13,
    $14, $15, $16, $17,
    $18, $19, $20, $21, $22,
    $23, $24, $25, $26,
    $27, $28, $29, $30
);

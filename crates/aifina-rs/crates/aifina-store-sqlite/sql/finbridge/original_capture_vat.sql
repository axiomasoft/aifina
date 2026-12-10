SELECT b.vat_period, j.id AS entry, CAST(g.payload AS TEXT) AS payload,
       CAST(p.debit_line_no AS TEXT) AS debit, CAST(p.credit_line_no AS TEXT) AS credit
FROM finbridge_inbox_fact f JOIN finbridge_fact_posting_group m
    ON m.org_id=f.org_id AND m.tenant_id=f.tenant_id AND m.source_fact_ref=f.source_fact_ref
JOIN fin_posting_group g ON g.org_id=m.org_id AND g.id=m.posting_group_id
JOIN fin_journal_entry j ON j.org_id=g.org_id AND j.posting_group_id=g.id AND j.book_code='RSBU'
JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
JOIN fin_open_item i ON i.org_id=j.org_id AND i.vat_entry_id=j.id
JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
JOIN ru_vat_sales_book b ON b.org_id=a.org_id AND b.vat_invoice_id=a.vat_invoice_id AND b.source_entry_id=j.id AND b.corrects_row_id IS NULL
JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id AND p.base_amount_minor=i.orig_vat_minor
JOIN fin_account_version dr ON dr.org_id=p.org_id AND dr.id=p.debit_account_ver_id AND dr.code=i.vat_subaccount_code
JOIN fin_account_version cr ON cr.org_id=p.org_id AND cr.id=p.credit_account_ver_id AND cr.code='68.02'
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3 AND f.fact_kind='payment.captured'
  AND i.id=$4 AND i.item_kind='AR_ADVANCE'

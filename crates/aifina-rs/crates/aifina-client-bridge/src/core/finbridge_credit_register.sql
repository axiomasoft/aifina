SELECT v.number,original.number,v.gross_minor,v.vat_minor,r.base_minor,r.vat_minor,b.vat_period,j.occurred_on
FROM ru_vat_purchase_book b JOIN ru_vat_invoice v ON v.id=b.vat_invoice_id AND v.invoice_kind='UKD_502'
JOIN ru_vat_invoice original ON original.id=v.orig_vat_invoice_id AND original.invoice_kind='SHIPMENT_UPD1'
JOIN ru_vat_book_line_rate r ON r.purchase_book_id=b.id AND r.book_kind='PURCHASE' AND r.vat_rate_code='22'
JOIN fin_journal_entry j ON j.id=b.source_entry_id AND j.book_code='RSBU'
JOIN fin_entry_seal seal ON seal.entry_id=j.id AND seal.org_id=j.org_id
JOIN finbridge_fact_posting_group g ON g.posting_group_id=j.posting_group_id AND g.source_fact_ref=b.allocation_key
WHERE b.allocation_key=?1 AND b.kvo_code='18' AND b.sheet_kind='main' AND b.supplement_no=0
  AND b.purchase_gross_minor=v.gross_minor AND b.deductible_vat_minor=v.vat_minor AND b.accepted_on_date=j.occurred_on

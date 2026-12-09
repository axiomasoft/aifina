SELECT i.id FROM fin_open_item i
JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id
JOIN tax_ledger_entry l ON l.org_id=t.org_id AND l.event_id=t.id AND l.rule_id=$6
JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id AND b.source_entry_id=i.vat_entry_id
JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id AND r.vat_rate_code=$5
WHERE i.org_id=$2 AND i.id=$3 AND v.id=$4 AND t.tenant_id=$1 AND t.pack_sha256=$7
  AND t.source_doc_id=i.source_document_id AND l.tax_amount_minor=i.orig_vat_minor
  AND a.orig_vat_minor=i.orig_vat_minor AND r.vat_minor=i.orig_vat_minor

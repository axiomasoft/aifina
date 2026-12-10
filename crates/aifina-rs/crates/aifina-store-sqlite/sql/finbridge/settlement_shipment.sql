SELECT i.id AS item, h.id AS document, v.id AS invoice, h.number, CAST(h.economic_date AS TEXT) AS day,
       v.line_5_payment_docs_jcs AS payments,t.filing_unit_id AS unit
FROM finbridge_inbox_fact f
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
JOIN fin_open_item i ON i.org_id=j.org_id AND i.source_entry_id=j.id AND i.source_document_id=j.document_id
JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id
JOIN tax_event t ON t.org_id=h.org_id AND t.source_doc_id=h.id AND t.tenant_id=f.tenant_id AND t.event_status='COMMITTED'
JOIN ru_vat_invoice v ON v.org_id=t.org_id AND v.tax_event_id=t.id AND v.invoice_kind='SHIPMENT_UPD1'
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.fact_kind='invoice.issued' AND ($3='' OR f.source_fact_ref=$3)
  AND ($4='' OR h.id=$4) AND i.item_kind='AR_INVOICE' AND i.book_code='RSBU'
  AND i.party_id=$5 AND i.contract_id=$6 AND i.currency=$7 AND i.open_amount_minor>=$8

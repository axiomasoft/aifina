SELECT j.id AS entry, f.source_fact_ref, d.signature_evidence_jcs, i.id AS item, h.id AS document, h.number,
       CAST(h.economic_date AS TEXT) AS day, v.id AS invoice, t.filing_unit_id AS unit,
       CAST(i.open_amount_minor AS TEXT) AS gross, CAST(i.open_vat_minor AS TEXT) AS vat
FROM finbridge_inbox_fact f
JOIN finbridge_delivery d ON d.org_id=f.org_id AND d.tenant_id=f.tenant_id AND d.stream_id=f.stream_id
  AND d.cursor_seq=f.cursor_seq AND d.source_fact_ref=f.source_fact_ref
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
JOIN fin_open_item i ON i.org_id=j.org_id AND i.source_entry_id=j.id AND i.source_document_id=j.document_id
JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id
JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor
JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.number=h.number AND v.invoice_date=h.economic_date
JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id AND t.source_doc_id=h.id
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.fact_kind='payment.captured'
  AND ($3='' OR f.source_fact_ref=$3) AND ($4='' OR h.number=$4)
  AND ($5='' OR CAST(h.economic_date AS TEXT)=$5)
  AND i.party_id=$6 AND i.contract_id=$7 AND i.currency=$8 AND i.book_code='RSBU' AND i.item_kind='AR_ADVANCE'

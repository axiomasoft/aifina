SELECT d.doc_type, d.economic_date, d.number, d.currency, l.product_ref,
       CAST(l.ext AS TEXT) AS attrs,
       CAST(l.qty_scaled11 AS TEXT) AS qty,
       CAST(l.amount_minor AS TEXT) AS amount,
       CAST(l.tax_amount_minor AS TEXT) AS vat, e.pack_sha256
FROM tax_event e
JOIN doc_header d ON d.org_id=e.org_id
  AND d.id=e.source_doc_id
JOIN doc_line l ON l.org_id=d.org_id
  AND l.document_id=d.id
JOIN fin_journal_entry j ON j.org_id=d.org_id
  AND j.document_id=d.id
JOIN fin_entry_seal s ON s.org_id=j.org_id
  AND s.entry_id=j.id
WHERE e.org_id=$1
  AND e.tenant_id=$2
  AND e.filing_unit_id=$3
  AND e.id=$4
  AND l.id=$5
  AND j.id=$6
  AND j.book_code='RSBU'
  AND s.sealed_at<=$7
  AND d.status='POSTED'
  AND e.event_status='COMMITTED'
  AND e.recorded_at_ms<=$7
  AND e.currency_code=d.currency
  AND e.economic_date=d.economic_date

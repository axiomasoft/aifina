SELECT a.id AS ledger, v.id AS invoice, b.id AS sales, b.source_entry_id,
       v.line_5_payment_docs_jcs AS payment_docs,v.number,v.counterparty_id AS buyer,r.vat_rate_code AS rate_code,
       e.id AS tax_event_id,e.source_doc_id,e.economic_date,e.reporting_period,e.filing_unit_id,e.context_snapshot_jcs
FROM ru_vat_advance_ledger a
JOIN fin_open_item i ON i.org_id=a.org_id AND i.id=a.open_item_id
JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id
JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
JOIN tax_event e ON e.org_id=v.org_id AND e.id=v.tax_event_id AND e.source_doc_id=i.source_document_id
JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id AND b.filing_unit_id=e.filing_unit_id
JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id
WHERE a.org_id=$1 AND a.open_item_id=$2 AND a.ledger_kind='RECEIVED_76AV' AND a.orig_vat_minor=0 AND a.open_vat_minor=0
  AND v.invoice_kind='ADVANCE_ASCHF' AND v.direction='ISSUED' AND e.event_status='COMMITTED' AND b.kvo_code='02'
  AND v.vat_minor=0 AND v.net_minor=v.gross_minor AND v.gross_minor=i.orig_amount_minor AND b.sales_gross_minor=v.gross_minor
  AND b.allocation_key=j.idempotency_key AND b.source_entry_id=j.id AND r.book_kind='SALES'
  AND r.vat_minor=0 AND r.base_minor=v.gross_minor AND v.currency_code=i.currency AND r.currency_code=i.currency
  AND a.currency_code=i.currency AND b.currency_code=i.currency AND v.invoice_date=i.economic_date
  AND v.counterparty_id=i.party_id AND b.buyer_party_id=i.party_id AND a.party_id=i.party_id

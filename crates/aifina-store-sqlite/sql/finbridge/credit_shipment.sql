SELECT inv.id AS invoice, t.filing_unit_id AS unit, j.id AS entry, CAST(inv.invoice_date AS TEXT) AS day
FROM finbridge_inbox_fact f
JOIN finbridge_stream stream ON stream.tenant_id=f.tenant_id AND stream.org_id=f.org_id AND stream.id=f.stream_id
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
JOIN tax_event t ON t.tenant_id=f.tenant_id AND t.org_id=j.org_id AND t.source_doc_id=j.document_id
JOIN ru_vat_invoice inv ON inv.org_id=t.org_id AND inv.tax_event_id=t.id AND inv.invoice_kind='SHIPMENT_UPD1'
JOIN ru_vat_sales_book s ON s.org_id=t.org_id AND s.vat_invoice_id=inv.id AND s.allocation_key=f.source_fact_ref
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3 AND f.fact_kind='invoice.issued'
    AND t.event_status='COMMITTED' AND t.pack_sha256=$4 AND inv.counterparty_id=$5 AND inv.currency_code=$6
    AND stream.installation_ref=$7 AND stream.environment=$8 AND stream.seller_ref=$9

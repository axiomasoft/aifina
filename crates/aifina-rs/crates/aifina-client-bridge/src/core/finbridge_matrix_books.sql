WITH books(kind,kvo,invoice,entry,unit,period,currency,gross,base,vat,rate) AS (
 SELECT 'SALES',b.kvo_code,b.vat_invoice_id,b.source_entry_id,b.filing_unit_id,b.vat_period,b.currency_code,
        b.sales_gross_minor,r.base_minor,r.vat_minor,r.vat_rate_code
 FROM ru_vat_sales_book b JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id
 WHERE b.base_22_minor=r.base_minor AND b.vat_22_minor=r.vat_minor
 UNION ALL
 SELECT 'PURCHASE',b.kvo_code,b.vat_invoice_id,b.source_entry_id,b.filing_unit_id,b.vat_period,b.currency_code,
        b.purchase_gross_minor,r.base_minor,r.vat_minor,r.vat_rate_code
 FROM ru_vat_purchase_book b JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.purchase_book_id=b.id
 WHERE b.deductible_vat_minor=r.vat_minor)
SELECT b.kind||'/'||b.kvo||'/'||i.number||'/'||b.gross||'/'||b.base||'/'||b.vat||'/'||b.rate
FROM books b JOIN ru_vat_invoice i ON i.id=b.invoice
JOIN tax_event t ON t.org_id=i.org_id AND t.id=i.tax_event_id AND t.event_status='COMMITTED' AND t.filing_unit_id=b.unit
JOIN fin_entry_seal s ON s.org_id=i.org_id AND s.entry_id=b.entry
WHERE b.period='2026-Q2' AND b.currency='RUB' ORDER BY 1

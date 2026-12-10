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
WHERE b.period='2026-Q2' AND b.currency='RUB'
UNION ALL
SELECT CASE WHEN f.source_fact_ref='?3' THEN 'ALLOCATION/ZERO/' ELSE 'ALLOCATION/POSITIVE/' END||
    (-leg.delta_amount_minor)||'/'||(-leg.delta_vat_minor)||'/'||
    CASE WHEN b.vat_deduction_entry_id IS NULL AND purchase.id IS NULL THEN 'no deduction'
         WHEN purchase.source_entry_id=b.vat_deduction_entry_id AND seal.entry_id=purchase.source_entry_id
              AND purchase.kvo_code='22' AND purchase.deductible_vat_minor=-leg.delta_vat_minor
              THEN purchase.col_7a_shipment_sf_ref ELSE 'invalid deduction' END
FROM finbridge_inbox_fact f
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
JOIN fin_settlement_batch b ON b.org_id=j.org_id AND b.clearing_entry_id=j.id AND b.batch_kind='CLEARING'
JOIN fin_settlement_leg leg ON leg.org_id=b.org_id AND leg.batch_id=b.id AND leg.leg_role='CREDIT_SETTLEMENT'
LEFT JOIN ru_vat_purchase_book purchase ON purchase.org_id=leg.org_id AND purchase.allocation_key=leg.id
LEFT JOIN fin_entry_seal seal ON seal.org_id=purchase.org_id AND seal.entry_id=purchase.source_entry_id
WHERE f.tenant_id='?1' AND f.org_id='?2' AND f.source_fact_ref IN ('?3','?4') AND f.fact_kind='allocation.applied'
ORDER BY 1

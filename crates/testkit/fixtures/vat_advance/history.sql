-- Restore two positive lots, one partially consumed, and their original linked evidence.
INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active)
SELECT 'cnt_01J00000000000000000000001',org_id,1000,id,'A1','2025-12-20','RUB',TRUE
FROM party_party WHERE id='pty_01J0000000000000000000041P';

INSERT INTO fin_open_item(id,org_id,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,
    orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,
    vat_subaccount_code,orig_vat_minor,open_vat_minor,created_at,updated_at)
SELECT 'itm_01J00000000000000000000001',c.org_id,'AR_ADVANCE',c.party_id,c.id,'doc_01J0000000000000000000041D',
    h.entry_id,'2025-12-20','RUB',120,90,120,90,120,90,'76.AV',20,15,1000,1200
FROM cat_contract c JOIN fin_entry_seal h ON h.org_id=c.org_id;

INSERT INTO fin_open_item(id,org_id,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,
    orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,created_at,updated_at)
SELECT 'itm_01J00000000000000000000002',org_id,'AR_ADVANCE',party_id,contract_id,'doc_01J00000000000000000000002',
    source_entry_id,'2025-12-21','RUB',1,1,1,1,1,1,1100,1100 FROM fin_open_item;

INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,counterparty_id,net_minor,vat_minor,gross_minor,created_at_ms)
SELECT 'tax_01J0000000000000000000009' || n,e.org_id,e.id,'ISSUED','ADVANCE_ASCHF','A-' || n,'2025-12-20',p.id,
    CASE WHEN n IN ('1','2') THEN 100 ELSE 1 END,CASE WHEN n IN ('1','2') THEN 20 ELSE 0 END,
    CASE WHEN n IN ('1','2') THEN 120 ELSE 1 END,1100
FROM tax_event e JOIN party_party p ON p.org_id=e.org_id
CROSS JOIN (SELECT '1' AS n UNION ALL SELECT '2' UNION ALL SELECT '3' UNION ALL SELECT '4') nums
WHERE e.id='tax_01J0000000000000000000041E' AND p.id='pty_01J0000000000000000000041P';

INSERT INTO ru_vat_advance_ledger(id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,orig_vat_minor,open_vat_minor,updated_at_ms)
SELECT id,org_id,'RECEIVED_76AV',id,CASE WHEN number='A-1' THEN 'itm_01J00000000000000000000001' END,
    counterparty_id,vat_minor,CASE WHEN number='A-1' THEN 15 ELSE 20 END,1200 FROM ru_vat_invoice WHERE number IN ('A-1','A-2');

INSERT INTO ru_vat_sales_book(id,org_id,filing_unit_id,vat_period,kvo_code,vat_invoice_id,buyer_party_id,sales_gross_minor,
    col_14a_pre2026_base_minor,col_17a_pre2026_vat20_minor,source_entry_id,created_at_ms)
SELECT i.id,i.org_id,e.filing_unit_id,e.reporting_period,'02',i.id,i.counterparty_id,i.gross_minor,i.net_minor,i.vat_minor,h.entry_id,1200
FROM ru_vat_invoice i JOIN tax_event e ON e.id=i.tax_event_id JOIN fin_entry_seal h ON h.org_id=i.org_id WHERE i.number='A-1';

INSERT INTO ru_vat_book_line_rate(id,org_id,book_kind,sales_book_id,vat_rate_code,base_minor,vat_minor,created_at_ms)
SELECT id,org_id,'SALES',id,'20/120',col_14a_pre2026_base_minor,col_17a_pre2026_vat20_minor,1200 FROM ru_vat_sales_book;

INSERT INTO ru_vat_deduction_cap(id,org_id,vat_invoice_id,orig_vat_minor,cum_deducted_minor,window_expires_on,updated_at_ms)
SELECT id,org_id,id,vat_minor,5,'2028-12-20',1200 FROM ru_vat_invoice WHERE number='A-1';

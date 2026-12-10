SELECT COUNT(*) FROM fin_posting_group
UNION ALL
SELECT COUNT(*) FROM fin_journal_line
UNION ALL
SELECT COUNT(*) FROM fin_settlement_batch
UNION ALL
SELECT COUNT(*) FROM fin_settlement_leg
UNION ALL
SELECT COUNT(*) FROM finbridge_balance
UNION ALL
SELECT COUNT(*) FROM ru_vat_invoice
UNION ALL
SELECT COUNT(*) FROM ru_vat_sales_book
UNION ALL
SELECT COUNT(*) FROM ru_vat_purchase_book
UNION ALL
SELECT COUNT(*) FROM ru_vat_book_line_rate
UNION ALL
SELECT COUNT(*) FROM tax_event
UNION ALL
SELECT COUNT(*) FROM finbridge_inbox_fact
UNION ALL
SELECT COUNT(*) FROM finbridge_fact_posting_group
UNION ALL
SELECT COUNT(*) FROM finbridge_posting_provenance
UNION ALL
SELECT COUNT(*) FROM finbridge_delivery
UNION ALL
SELECT MAX(cursor_seq) FROM finbridge_delivery

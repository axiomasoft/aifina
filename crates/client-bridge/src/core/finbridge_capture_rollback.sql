SELECT
    (SELECT COUNT(*) FROM fin_posting_group) +
    (SELECT COUNT(*) FROM fin_journal_entry) +
    (SELECT COUNT(*) FROM fin_journal_line) +
    (SELECT COUNT(*) FROM fin_entry_seal) +
    (SELECT COUNT(*) FROM fin_open_item) +
    (SELECT COUNT(*) FROM ru_usn_kudir_entry) +
    (SELECT COUNT(*) FROM tax_entry_tag) +
    (SELECT COUNT(*) FROM tax_event) +
    (SELECT COUNT(*) FROM tax_ledger_entry) +
    (SELECT COUNT(*) FROM ru_vat_sales_book) +
    (SELECT COUNT(*) FROM ru_vat_invoice) +
    (SELECT COUNT(*) FROM ru_vat_advance_ledger) +
    (SELECT COUNT(*) FROM ru_vat_book_line_rate) +
    (SELECT COUNT(*) FROM finbridge_balance) +
    (SELECT COUNT(*) FROM finbridge_inbox_fact) +
    (SELECT COUNT(*) FROM finbridge_posting_provenance) +
    (SELECT COUNT(*) FROM finbridge_fact_posting_group) +
    (SELECT COUNT(*) FROM finbridge_stream) +
    (SELECT COUNT(*) FROM finbridge_delivery) +
    (SELECT COUNT(*) FROM finbridge_quarantine) +
    (SELECT COUNT(*) FROM finbridge_deferred_rev_schedule) +
    (SELECT COUNT(*) FROM local_cmd_receipt WHERE command_type='finbridge.ingest')

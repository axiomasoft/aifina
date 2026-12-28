SELECT * FROM ({facts}) f
UNION ALL SELECT 'ack:'||count(*) FROM {receipts} WHERE org_id='{org}' AND idempotency_key='metadata-contract-sale'
-- Tenant-bound fingerprints determine physical line order. Compare each leg by account within its sealed sequence.
UNION ALL SELECT 'posting:'||j.book_code||':'||j.sequence||':'||j.group_count||':'||j.idempotency_key||':'||a.code||':'||l.side||':'||l.amount_minor||':'||l.nu_amount_minor
 FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
 JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id
 JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
 WHERE j.org_id='{org}' AND j.document_id='doc_01J00000000000000000000010'
UNION ALL SELECT 'tag:'||t.entry_kind||':'||t.base_amount_minor||':'||g.tag_code||':'||g.tag_sign
 FROM tax_entry_tag g JOIN tax_ledger_entry t ON t.org_id=g.org_id AND t.id=g.ledger_entry_id WHERE t.org_id='{org}'
UNION ALL SELECT 'rate:'||book_kind||':'||vat_rate_code||':'||base_minor||':'||vat_minor FROM ru_vat_book_line_rate WHERE org_id='{org}'
UNION ALL SELECT 'invoice:'||direction||':'||number||':'||net_minor||':'||vat_minor FROM ru_vat_invoice WHERE org_id='{org}'
UNION ALL SELECT 'period:'||treatment||':'||net_reward_minor||':'||vat_rate_code||':'||comp_vat_minor FROM mkt_reward_netting_period WHERE org_id='{org}'
UNION ALL SELECT 'movement:'||item_variant_id||':'||qty_micro FROM inv_stock_movement WHERE org_id='{org}'
UNION ALL SELECT 'lattice:'||sold_qty_cum_micro||':'||recognized_net_cum_minor||':'||lattice_rev FROM ru_usn_kudir_lot_lattice WHERE org_id='{org}'
UNION ALL SELECT 'report:'||r.posting_status||':'||l.op_kind||':'||l.net_for_pay_minor||':'||r.reconciliation_delta_minor
 FROM mkt_seller_report r JOIN mkt_seller_report_line l ON l.org_id=r.org_id AND l.report_id=r.id
 WHERE r.org_id='{org}' AND r.external_report_id='retail'
UNION ALL SELECT 'routing:'||compliance_track||':'||status FROM mkt_eaeu_customs_stat_queue WHERE org_id='{org}'
ORDER BY 1

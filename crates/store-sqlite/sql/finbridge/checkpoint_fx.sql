SELECT CAST(f.cursor_seq AS TEXT) AS cursor, a.code, l.side, x.functional_currency AS currency,
       CAST(l.base_amount_minor AS TEXT) AS amount, s.entry_id AS sealed
FROM finbridge_inbox_fact f
JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
JOIN fin_journal_entry origin ON origin.org_id=m.org_id AND origin.posting_group_id=m.posting_group_id AND origin.book_code='RSBU'
JOIN fin_open_item i ON i.org_id=origin.org_id AND i.book_code=origin.book_code AND i.source_entry_id=origin.id
JOIN fin_fx_revaluation x ON x.org_id=i.org_id AND x.book_code=i.book_code AND x.open_item_id=i.id
LEFT JOIN fin_entry_seal s ON s.org_id=x.org_id AND s.entry_id=x.bu_entry_id
LEFT JOIN fin_journal_line l ON l.org_id=x.org_id AND l.entry_id=x.bu_entry_id AND l.book_code=x.book_code
LEFT JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.stream_id=$3 AND f.cursor_seq<=$4 AND (x.bu_entry_id IS NOT NULL OR x.delta_bu_minor<>0)

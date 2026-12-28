WITH facts AS (
    SELECT * FROM finbridge_inbox_fact
    WHERE tenant_id=$1 AND org_id=$2 AND stream_id=$3 AND cursor_seq<=$4
), groups AS (
    SELECT f.source_fact_ref,f.cursor_seq,f.posting_group_id FROM facts f
    UNION
    SELECT m.source_fact_ref,f.cursor_seq,m.posting_group_id FROM facts f
    JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
    UNION
    SELECT r.source_fact_ref,f.cursor_seq,r.posting_group_id FROM facts f
    JOIN finbridge_recognition r ON r.tenant_id=f.tenant_id AND r.org_id=f.org_id AND r.source_fact_ref=f.source_fact_ref AND r.book_code='RSBU'
)
SELECT g.source_fact_ref, CAST(g.cursor_seq AS TEXT) AS cursor, a.code, l.side, l.currency, CAST(l.amount_minor AS TEXT) AS amount,
       p.line_id AS proven, s.entry_id AS sealed
FROM groups g
LEFT JOIN fin_journal_entry e ON e.org_id=$2 AND e.posting_group_id=g.posting_group_id AND e.book_code='RSBU'
LEFT JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
LEFT JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id AND l.book_code=e.book_code
LEFT JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
LEFT JOIN finbridge_posting_provenance p ON p.tenant_id=$1 AND p.org_id=$2 AND p.source_fact_ref=g.source_fact_ref
  AND p.line_id=l.id AND p.entry_id=e.id AND p.posting_group_id=g.posting_group_id AND p.cursor_seq<=$4 AND p.effect_version<=$5

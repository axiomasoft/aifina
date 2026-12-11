SELECT m.source_fact_ref
FROM finbridge_inbox_fact f
JOIN fin_posting_group g ON g.org_id=f.org_id AND g.id=$4
JOIN fin_journal_entry first_entry ON first_entry.org_id=g.org_id
    AND first_entry.id=g.entry_id AND first_entry.posting_group_id=g.id
LEFT JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id
    AND m.org_id=g.org_id AND m.posting_group_id=g.id
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3 AND f.economic_content_sha256=$5
    AND NOT EXISTS (
        SELECT 1 FROM fin_journal_entry e
        LEFT JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
        WHERE e.org_id=g.org_id AND e.posting_group_id=g.id AND s.entry_id IS NULL
    )

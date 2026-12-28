SELECT count(*), count(p.line_id), count(DISTINCT printf('%d/%d',p.cursor_seq,p.effect_version))
FROM finbridge_inbox_fact f
JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
JOIN fin_journal_entry e ON e.org_id=m.org_id AND e.posting_group_id=m.posting_group_id
JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
LEFT JOIN finbridge_posting_provenance p ON p.tenant_id=f.tenant_id AND p.org_id=f.org_id AND p.source_fact_ref=f.source_fact_ref
    AND p.posting_group_id=e.posting_group_id AND p.entry_id=e.id AND p.line_id=l.id AND p.cursor_seq>=f.cursor_seq
WHERE f.source_fact_ref=?1

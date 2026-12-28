SELECT CAST(d.cursor_seq AS TEXT) AS cursor, d.signature_evidence_jcs,
    CASE WHEN d.outcome='QUARANTINED' THEN q.id ELSE m.posting_group_id END AS lineage
FROM finbridge_delivery d
LEFT JOIN finbridge_quarantine q ON q.tenant_id=d.tenant_id AND q.org_id=d.org_id
    AND q.stream_id=d.stream_id AND q.id=d.quarantine_id
LEFT JOIN finbridge_inbox_fact f ON f.tenant_id=d.tenant_id AND f.org_id=d.org_id
    AND f.stream_id=d.stream_id AND f.source_fact_ref=d.source_fact_ref
LEFT JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=f.org_id
    AND m.source_fact_ref=f.source_fact_ref AND m.posting_group_id=f.posting_group_id
WHERE d.tenant_id=$1 AND d.org_id=$2 AND d.stream_id=$3 AND d.cursor_seq>$4 AND d.cursor_seq<=$5
ORDER BY d.cursor_seq LIMIT 32

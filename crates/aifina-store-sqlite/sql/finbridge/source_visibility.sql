SELECT DISTINCT j.direction_id AS entry_direction, l.direction_id AS line_direction, h.direction_id AS document_direction,
    CASE WHEN j.is_sensitive_entry OR g.is_sensitive_entry THEN '1' ELSE '0' END AS sensitive
FROM fin_journal_entry j JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id
JOIN fin_posting_group g ON g.org_id=j.org_id AND g.id=j.posting_group_id
JOIN doc_header h ON h.org_id=j.org_id AND h.id=j.document_id
JOIN core_organization o ON o.id=j.org_id
WHERE j.org_id=$2 AND j.id=$3 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))

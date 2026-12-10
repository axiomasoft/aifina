SELECT EXISTS (SELECT 1 FROM finbridge_inbox_fact f
 JOIN fin_posting_group g ON g.org_id=f.org_id AND g.id=f.posting_group_id
 WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.fact_kind='invoice.issued' AND g.source_document_id=$3)

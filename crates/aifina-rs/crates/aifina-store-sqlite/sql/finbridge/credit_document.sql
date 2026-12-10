SELECT h.number,h.direction_id FROM doc_header h JOIN core_organization o ON o.id=h.org_id
WHERE h.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
    AND h.id=$3 AND h.status='POSTED' AND h.doc_type='credit_note'
    AND CAST(h.economic_date AS TEXT)=$4 AND h.currency=$5 AND h.total_minor=-$6 AND h.total_tax_minor=-$7
    AND h.posted_at <= $8

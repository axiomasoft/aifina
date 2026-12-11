WITH origins AS (
    SELECT posting_group_id FROM finbridge_fact_posting_group
    WHERE tenant_id=$1 AND org_id=$2 AND source_fact_ref=$3
    UNION ALL
    SELECT posting_group_id FROM finbridge_recognition
    WHERE tenant_id=$1 AND org_id=$2 AND source_fact_ref=$3 AND book_code='RSBU'
)
SELECT j.id AS entry, CAST(g.payload AS TEXT) AS payload,
       CAST(p.debit_line_no AS TEXT) AS debit, CAST(p.credit_line_no AS TEXT) AS credit,
       CAST(p.base_amount_minor-COALESCE(c.cum_base_minor,0) AS TEXT) AS available
FROM origins JOIN fin_posting_group g ON g.org_id=$2 AND g.id=origins.posting_group_id
JOIN fin_journal_entry j ON j.org_id=g.org_id AND j.posting_group_id=g.id AND j.book_code='RSBU'
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
JOIN fin_account_version dr ON dr.org_id=p.org_id AND dr.id=p.debit_account_ver_id AND dr.code=$4
JOIN fin_account_version cr ON cr.org_id=p.org_id AND cr.id=p.credit_account_ver_id AND cr.code=$5
JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id AND l.line_no=p.debit_line_no
LEFT JOIN fin_storno_ceiling c ON c.org_id=l.org_id AND c.orig_line_id=l.id
WHERE p.base_amount_minor>COALESCE(c.cum_base_minor,0)
ORDER BY j.occurred_on DESC,j.id

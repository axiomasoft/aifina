WITH pairs AS (
SELECT p.*,d.code AS dr,c.code AS cr,
       EXISTS(SELECT 1 FROM finbridge_recognition r WHERE r.source_fact_ref=?1 AND r.posting_group_id=j.posting_group_id) AS recognition
FROM fin_journal_corr_pair p JOIN fin_account_version d ON d.id=p.debit_account_ver_id
JOIN fin_account_version c ON c.id=p.credit_account_ver_id
JOIN fin_journal_entry j ON j.id=p.entry_id
JOIN finbridge_posting_provenance l ON l.entry_id=j.id
JOIN fin_journal_line line ON line.id=l.line_id AND line.line_no=p.debit_line_no
WHERE l.source_fact_ref=?1 OR EXISTS (SELECT 1 FROM finbridge_inbox_fact f WHERE f.source_fact_ref=l.source_fact_ref
    AND json_extract(f.payload_jcs,'$.originalFactRef')=?1)
)
SELECT COALESCE(SUM(base_amount_minor) FILTER(WHERE dr='98.01' AND cr='90.01.1' AND recognition AND base_amount_minor>0),0),
COALESCE(SUM(nu_amount_minor) FILTER(WHERE dr='98.01' AND cr='90.01.1' AND recognition AND base_amount_minor>0),0),
COALESCE(SUM(base_amount_minor) FILTER(WHERE dr='M.DEFERRED_REV' AND cr='M.REV' AND recognition AND base_amount_minor>0),0),
COALESCE(SUM(base_amount_minor) FILTER(WHERE dr='98.01' AND cr='90.01.1' AND base_amount_minor<0),0),
COALESCE(SUM(nu_amount_minor) FILTER(WHERE dr='98.01' AND cr='90.01.1' AND base_amount_minor<0),0),
COALESCE(SUM(base_amount_minor) FILTER(WHERE dr='M.DEFERRED_REV' AND cr='M.REV' AND base_amount_minor<0),0),
SUM(CASE WHEN cr='98.01' THEN base_amount_minor WHEN dr='98.01' THEN -base_amount_minor ELSE 0 END) FROM pairs

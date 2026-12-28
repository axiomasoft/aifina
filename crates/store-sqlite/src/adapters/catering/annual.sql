SELECT a.input_snapshot_jcs AS annual, a.id AS annual_id,
       r.input_snapshot_jcs AS rsv, r.id AS rsv_id
FROM core_organization g
JOIN tax_return_snapshot a ON a.org_id=g.id
JOIN tax_return_snapshot r ON r.org_id=g.id AND r.reporting_period=a.reporting_period
JOIN ru_tax_submission_outbox o ON o.org_id=r.org_id AND o.snapshot_id=r.id
JOIN ru_tks_docflow f ON f.org_id=o.org_id AND f.submission_id=o.id
WHERE g.id=$1 AND g.tenant_account_id=$2 AND a.reporting_period=$3 AND a.id=$4 AND r.id=$5
  AND a.status='FILED_LOCKED' AND r.status='FILED_LOCKED'
  AND o.form_knd='1151111' AND f.state='ACCEPTED'

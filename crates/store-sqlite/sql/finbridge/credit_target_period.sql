SELECT l.period_id FROM fin_period_lock l JOIN core_organization o ON o.id=l.org_id
WHERE l.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND l.book_code='RSBU' AND l.period_id >= $3 AND length(l.period_id)=7
  AND substr(l.period_id,6,2) BETWEEN '01' AND '12' AND l.lock_status='OPEN'
ORDER BY l.period_id LIMIT 1

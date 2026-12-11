SELECT lock_status,CAST(lock_epoch AS TEXT) AS epoch
FROM fin_period_lock l JOIN core_organization o ON o.id=l.org_id
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5))) AND l.org_id=$2 AND book_code='RSBU' AND period_id=$3

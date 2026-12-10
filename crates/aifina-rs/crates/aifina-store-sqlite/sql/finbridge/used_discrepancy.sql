SELECT j.id FROM fin_journal_entry j JOIN core_organization o ON o.id=j.org_id
WHERE j.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND substr(j.idempotency_key,1,length($3))=$3

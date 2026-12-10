INSERT INTO org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
SELECT $3,o.id,$4,$5,$6,'json',1,$4 FROM core_organization o
WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
ON CONFLICT(org_id,key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at
WHERE org_setting.value=excluded.value OR excluded.key LIKE 'finbridge.currencies.%' OR (excluded.key LIKE 'finbridge.tail.%'
    AND CAST(org_setting.value AS BIGINT)<CAST(excluded.value AS BIGINT))

INSERT INTO org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
SELECT $3,o.id,$4,$5,$6,'json',$7,$4
FROM core_organization o
JOIN finbridge_stream s ON s.org_id=o.id AND s.tenant_id=$1 AND s.id=$8
WHERE o.id=$2
  AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
ON CONFLICT(org_id,key) DO UPDATE SET
    value=excluded.value,
    declaration_version=excluded.declaration_version,
    updated_at=excluded.updated_at
WHERE org_setting.declaration_version=$9
  AND excluded.declaration_version>=org_setting.declaration_version

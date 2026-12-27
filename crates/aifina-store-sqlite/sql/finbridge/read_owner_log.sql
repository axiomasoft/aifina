SELECT k.id, k.key, k.value, CAST(k.declaration_version AS TEXT) AS generation,
       CAST(k.created_at AS TEXT) AS created_at
FROM org_setting k
JOIN finbridge_stream s ON s.org_id=k.org_id
WHERE s.tenant_id=$1
  AND s.org_id=$2
  AND s.id=$3
  AND k.key LIKE $4
ORDER BY k.created_at ASC, k.id ASC

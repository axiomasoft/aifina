SELECT i.content_sha256,i.pack_data_jcs
FROM tax_pack_install i
JOIN regc_package p ON p.id=i.package_id AND p.manifest_hash=i.content_sha256
JOIN hr_employment e ON e.org_id=i.org_id
JOIN core_organization o ON o.id=e.org_id
WHERE i.tenant_id=$1 AND i.org_id=$2 AND i.status='ACTIVE' AND i.pack_code LIKE 'pack.ru.vat.%'
  AND e.id=$3 AND e.person_id=$4 AND e.direction_id=$5 AND o.functional_currency=$6

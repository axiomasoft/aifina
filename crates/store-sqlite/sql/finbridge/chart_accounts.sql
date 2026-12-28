SELECT v.code FROM core_organization o JOIN fin_account a ON a.org_id=o.id
JOIN fin_account_version v ON v.org_id=a.org_id AND v.account_id=a.id AND v.code=a.code
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND o.id=$2 AND a.book_scope IN ('MGMT','SHARED') AND v.is_postable AND v.superseded_at IS NULL
  AND a.opened_on<=$3 AND a.closed_on IS NULL
  AND v.valid_from<=$3 AND (v.valid_to IS NULL OR v.valid_to>$3)
  AND NOT EXISTS (SELECT 1 FROM fin_account_version later WHERE later.org_id=a.org_id
    AND later.account_id=a.id AND later.superseded_at IS NULL AND (later.valid_to IS NULL OR later.valid_to>$3)
    AND (NOT later.is_postable OR (later.valid_to IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM fin_account_version next_version WHERE next_version.org_id=a.org_id AND next_version.account_id=a.id
        AND next_version.superseded_at IS NULL AND next_version.valid_from=later.valid_to))))

SELECT r.id,r.rate_num,r.rate_den,r.rounding_mode,p.manifest_hash,r.rule_key,r.valid_from,r.valid_to
FROM tax_rule r JOIN regc_package p ON p.id=r.content_package_id
WHERE r.tax_code=$1 AND r.valid_from<=$2 AND (r.valid_to IS NULL OR r.valid_to>$2)
  AND (r.org_id IS NULL OR r.org_id=$3) AND p.manifest_hash=$4
  AND r.recorded_at<=$5 AND (r.superseded_at IS NULL OR r.superseded_at>$5) AND r.rate_num IS NOT NULL AND r.rate_den IS NOT NULL
ORDER BY (r.org_id IS NOT NULL) DESC,r.priority DESC,r.valid_from DESC,r.id DESC LIMIT 1

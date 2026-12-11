SELECT r.id, CAST(r.rate_num AS TEXT) AS num, CAST(r.rate_den AS TEXT) AS den, r.rounding_mode,
 p.content_sha256,r.rule_key,CAST(r.valid_from AS TEXT) AS since,CAST(r.valid_to AS TEXT) AS until
FROM tax_pack_install p JOIN tax_rule r ON r.org_id=p.org_id AND r.pack_install_id=p.id
WHERE p.tenant_id=$1 AND p.org_id=$2 AND p.status='ACTIVE' AND r.tax_code=$3 AND r.rule_kind='RATE'
 AND CAST(r.valid_from AS TEXT)<=$4 AND (r.valid_to IS NULL OR CAST(r.valid_to AS TEXT)>$4)
 AND r.recorded_at<=$5 AND (r.superseded_at IS NULL OR r.superseded_at>$5)
ORDER BY r.priority DESC,r.valid_from DESC LIMIT 2

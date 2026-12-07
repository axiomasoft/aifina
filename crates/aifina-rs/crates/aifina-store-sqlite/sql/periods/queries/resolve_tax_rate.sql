SELECT r.id,r.rate_num,r.rate_den,r.rounding_mode,p.manifest_hash,r.rule_key,r.valid_from,r.valid_to
FROM tax_rule r JOIN regc_package p ON p.id=r.content_package_id
WHERE r.tax_code=?1 AND r.valid_from<=?2 AND (r.valid_to IS NULL OR r.valid_to>?2)
  AND r.superseded_at IS NULL AND r.rate_num IS NOT NULL AND r.rate_den IS NOT NULL
ORDER BY r.priority DESC,r.valid_from DESC,r.id DESC LIMIT 1

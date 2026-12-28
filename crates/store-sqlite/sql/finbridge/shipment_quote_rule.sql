SELECT r.id
FROM tax_event t
JOIN tax_pack_install p ON p.tenant_id=t.tenant_id AND p.org_id=t.org_id
    AND p.content_sha256=t.pack_sha256 AND p.activated_at_ms<=t.recorded_at_ms
JOIN tax_rule r ON r.org_id=p.org_id AND r.pack_install_id=p.id
WHERE t.tenant_id=$1 AND t.org_id=$2 AND t.id=$3 AND r.tax_code=$4
    AND r.rule_code=r.tax_code AND r.rule_kind='RATE'
    AND r.valid_from<=t.economic_date AND (r.valid_to IS NULL OR t.economic_date<r.valid_to)
    AND r.recorded_at<=t.recorded_at_ms AND (r.superseded_at IS NULL OR t.recorded_at_ms<r.superseded_at)

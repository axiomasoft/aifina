SELECT o.name, CAST(o.settings AS TEXT) AS settings, i.id, i.content_sha256, l.rule_snapshot_hash
FROM tax_period_lock l
JOIN tax_filing_unit u ON u.org_id=l.org_id AND u.id=l.filing_unit_id
JOIN core_organization o ON o.id=u.org_id
JOIN tax_pack_install i ON i.org_id=l.org_id AND i.content_sha256=l.pack_sha256
    AND i.tenant_id=u.tenant_id AND i.jurisdiction_id=u.jurisdiction_id
JOIN tax_jurisdiction j ON j.id=u.jurisdiction_id AND j.iso_code=$7
WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3 AND l.reporting_period=$4
    AND l.period_start=$5 AND l.period_end=$6
    AND u.reporting_currency=$8 AND u.reporting_exponent=2
    AND o.functional_currency=$8 AND o.org_kind='LEGAL_ENTITY'

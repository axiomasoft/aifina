SELECT u.id AS unit,h.number,g.code AS regime,l.rule_snapshot_hash
FROM tax_filing_unit u JOIN tax_regime g ON g.org_id=u.org_id AND g.id=u.regime_id
JOIN tax_rule r ON r.org_id=g.org_id AND r.pack_install_id=g.pack_install_id
JOIN doc_header h ON h.org_id=u.org_id
JOIN tax_period_lock l ON l.org_id=u.org_id AND l.filing_unit_id=u.id AND h.economic_date BETWEEN l.period_start AND l.period_end
WHERE u.tenant_id=$1 AND u.org_id=$2 AND h.id=$3 AND r.id=$4
  AND u.effective_from<=h.economic_date AND (u.effective_to IS NULL OR u.effective_to>h.economic_date)
  AND u.recorded_at_ms<=$5 AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms>$5)

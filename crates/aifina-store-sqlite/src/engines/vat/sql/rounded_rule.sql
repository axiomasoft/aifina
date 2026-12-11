SELECT e.context_snapshot_jcs, e.rule_snapshot_hash, r.tax_code, r.rule_key, r.rate_num, r.rate_den,
       r.rounding_mode, CAST(r.valid_from AS TEXT) AS since, CAST(r.valid_to AS TEXT) AS until,
       p.content_sha256,r.rule_jcs
FROM tax_event e
JOIN tax_pack_install p ON p.tenant_id=e.tenant_id AND p.org_id=e.org_id AND p.content_sha256=e.pack_sha256
JOIN tax_rule r ON r.org_id=p.org_id AND r.pack_install_id=p.id AND r.id=$4 AND r.rule_kind='RATE'
    AND r.valid_from<=e.economic_date AND (r.valid_to IS NULL OR r.valid_to>e.economic_date)
    AND r.recorded_at<=e.recorded_at_ms AND (r.superseded_at IS NULL OR r.superseded_at>e.recorded_at_ms)
WHERE e.org_id=$1 AND e.tenant_id=$2 AND e.id=$3 AND e.event_status='COMMITTED' AND e.taxability_reason='TAXABLE' AND e.recorded_at_ms<=$5
  AND NOT EXISTS (SELECT 1 FROM tax_ledger_entry l WHERE l.org_id=e.org_id AND l.event_id=e.id)

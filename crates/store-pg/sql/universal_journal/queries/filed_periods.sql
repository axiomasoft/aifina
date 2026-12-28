SELECT org_id,tax_regime,period_id,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash, CASE lock_status WHEN 'CAMERAL_CLOSED_SEALED' THEN 'CAMERAL_CLOSED_SEALED' ELSE 'DECLARATION_FILED' END
FROM tax_period_lock WHERE lock_status IN ('DECLARATION_FILED','CAMERAL_CLOSED_SEALED','FILED_LOCKED')
ORDER BY org_id,tax_regime,period_id,lock_epoch

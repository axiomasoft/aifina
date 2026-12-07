SELECT org_id,tax_regime,period_id,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash
FROM tax_period_lock WHERE lock_status IN ('DECLARATION_FILED','CAMERAL_CLOSED_SEALED','FILED_LOCKED')
ORDER BY org_id,tax_regime,period_id,lock_epoch

INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash)
SELECT org_id,tax_regime,period_id,
       CASE lock_status WHEN 'FILED_LOCKED' THEN 'DECLARATION_FILED' ELSE lock_status END,
       lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash
FROM period_upgrade_filing;
DROP TABLE period_upgrade_filing;

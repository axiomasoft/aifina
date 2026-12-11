UPDATE fin_tax_period_lock SET lock_status='DECLARATION_FILED',lock_epoch=lock_epoch+1,
 filing_unit_id=?5,pack_sha256=?6,rule_snapshot_hash=?7
WHERE org_id=?1 AND tax_regime=?2 AND period_id=?3 AND lock_status='OPEN' AND lock_epoch=?4

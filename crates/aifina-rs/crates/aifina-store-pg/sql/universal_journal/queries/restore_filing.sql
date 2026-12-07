INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash,lock_status)
VALUES($1,$2,$3,$4,$5,$6,$7,'FILED_LOCKED') ON CONFLICT(org_id,tax_regime,period_id) DO NOTHING;

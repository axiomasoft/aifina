SELECT lock_status,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash
FROM fin_tax_period_lock WHERE org_id=$1 AND tax_regime=$2 AND period_id=$3

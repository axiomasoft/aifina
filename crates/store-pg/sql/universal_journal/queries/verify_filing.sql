SELECT EXISTS (SELECT 1 FROM fin_tax_period_lock WHERE org_id=$1 AND tax_regime=$2 AND period_id=$3
 AND (lock_status=$8 OR lock_status='CAMERAL_CLOSED_SEALED') AND lock_epoch>=$4 AND filing_unit_id=$5 AND pack_sha256=$6 AND rule_snapshot_hash=$7);

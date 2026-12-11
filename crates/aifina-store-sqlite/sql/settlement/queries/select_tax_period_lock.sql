SELECT lock_status
FROM fin_tax_period_lock
WHERE org_id = ?1 AND tax_regime = ?2 AND period_id = ?3;

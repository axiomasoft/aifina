INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch)
VALUES(?1,?2,?3,'OPEN',1) ON CONFLICT DO NOTHING

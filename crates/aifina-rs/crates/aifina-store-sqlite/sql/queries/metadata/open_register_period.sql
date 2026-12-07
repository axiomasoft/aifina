INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES(?1,'REGISTER',?2,'OPEN',1,?3,?4) ON CONFLICT DO NOTHING;

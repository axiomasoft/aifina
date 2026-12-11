INSERT INTO fin_period_reopen_approval(org_id,id,book_code,period_id,lock_epoch,approver_id,requester_id,reason,created_at_ms)
VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
ON CONFLICT (org_id,book_code,period_id,lock_epoch) DO NOTHING

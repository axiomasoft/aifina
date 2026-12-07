UPDATE fin_period_lock SET updated_by=?4,updated_at=?5,lock_epoch=?6,reopen_approval_id=?7,lock_status='SOFT_CLOSED'
WHERE org_id=?1 AND book_code=?2 AND period_id=?3 AND lock_epoch=?8

SELECT lock_status,lock_epoch FROM fin_period_lock WHERE org_id=$1 AND book_code='REGISTER' AND period_id=$2 FOR SHARE;

CREATE TRIGGER IF NOT EXISTS period_transition BEFORE UPDATE ON fin_period_lock
WHEN OLD.book_code<>'REGISTER' BEGIN
    SELECT RAISE(ABORT,'ERR_SEALED_BFO_IMMUTABLE') WHERE OLD.lock_status='BFO_APPROVED_SEALED';
    SELECT RAISE(ABORT,'ERR_PERIOD_EPOCH') WHERE NEW.lock_epoch<>OLD.lock_epoch+1
        OR (NEW.org_id,NEW.book_code,NEW.period_id)<>(OLD.org_id,OLD.book_code,OLD.period_id);
    SELECT RAISE(ABORT,'ERR_PERIOD_TRANSITION') WHERE (OLD.lock_status,NEW.lock_status) NOT IN
        (('OPEN','SOFT_CLOSED'),('SOFT_CLOSED','HARD_CLOSED'),('HARD_CLOSED','SOFT_CLOSED'),('HARD_CLOSED','BFO_APPROVED_SEALED'));
    SELECT RAISE(ABORT,'ERR_REOPEN_APPROVAL') WHERE OLD.lock_status='HARD_CLOSED' AND NEW.lock_status='SOFT_CLOSED'
        AND (NOT EXISTS(SELECT 1 FROM fin_period_reopen_approval a WHERE a.org_id=OLD.org_id
            AND a.id=NEW.reopen_approval_id AND a.book_code=OLD.book_code AND a.period_id=OLD.period_id
            AND a.requester_id=NEW.updated_by AND a.lock_epoch=OLD.lock_epoch)
        OR EXISTS(SELECT 1 FROM fin_period_lock l WHERE l.org_id=OLD.org_id AND l.book_code=OLD.book_code
            AND substr(l.period_id,1,4)=substr(OLD.period_id,1,4) AND l.lock_status='BFO_APPROVED_SEALED'));
END;

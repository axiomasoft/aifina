REVOKE INSERT,UPDATE,DELETE ON fin_period_reopen_approval,fin_tax_amended_delta FROM axioma_app;
GRANT INSERT ON fin_period_reopen_approval,fin_tax_amended_delta TO axioma_ledger_guard;
CREATE OR REPLACE FUNCTION axioma.guard_period_transition() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    IF OLD.lock_status='BFO_APPROVED_SEALED' THEN RAISE EXCEPTION 'ERR_SEALED_BFO_IMMUTABLE'; END IF;
    IF OLD.book_code='REGISTER' THEN RETURN NEW; END IF;
    IF (NEW.org_id,NEW.book_code,NEW.period_id) IS DISTINCT FROM (OLD.org_id,OLD.book_code,OLD.period_id)
       OR NEW.lock_epoch<>OLD.lock_epoch+1 THEN RAISE EXCEPTION 'ERR_PERIOD_EPOCH'; END IF;
    IF OLD.lock_status='HARD_CLOSED' AND NEW.lock_status='SOFT_CLOSED' THEN
        IF NOT EXISTS(SELECT 1 FROM fin_period_reopen_approval a WHERE a.org_id=OLD.org_id
               AND a.id=NEW.reopen_approval_id AND a.book_code=OLD.book_code AND a.period_id=OLD.period_id
               AND a.requester_id=NEW.updated_by AND a.lock_epoch=OLD.lock_epoch)
           OR EXISTS(SELECT 1 FROM fin_period_lock l WHERE l.org_id=OLD.org_id AND l.book_code=OLD.book_code
               AND left(l.period_id,4)=left(OLD.period_id,4) AND l.lock_status='BFO_APPROVED_SEALED')
        THEN RAISE EXCEPTION 'ERR_REOPEN_APPROVAL'; END IF;
    ELSIF (OLD.lock_status,NEW.lock_status) NOT IN (('OPEN','SOFT_CLOSED'),('SOFT_CLOSED','HARD_CLOSED'),('HARD_CLOSED','BFO_APPROVED_SEALED'))
        THEN RAISE EXCEPTION 'ERR_PERIOD_TRANSITION'; END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_period_transition() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_period_transition() FROM PUBLIC;
DROP TRIGGER IF EXISTS period_transition ON fin_period_lock;
CREATE TRIGGER period_transition BEFORE UPDATE ON fin_period_lock FOR EACH ROW EXECUTE FUNCTION axioma.guard_period_transition();
CREATE OR REPLACE FUNCTION axioma.transition_book_period(action text,book text,month_id text,epoch bigint,
    reason_text text,requester text,approval text,decision text,now_ms bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE
    org text := current_setting('axioma.org_id');
    actor text := current_setting('axioma.actor_id');
    persona text := regexp_replace(current_setting('axioma.active_persona'), '^builtin[.]', '');
    state text;
BEGIN
    IF current_setting('axioma.visible_direction_ids')<>'*' OR book NOT IN ('RSBU','MGMT','MGMT_ELIM')
       OR month_id !~ '^[0-9]{4}-(0[1-9]|1[0-2])$' OR nullif(btrim(reason_text),'') IS NULL
       THEN RAISE EXCEPTION 'ERR_PERIOD_AUTHORITY'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(org||':period:'||book||':'||month_id,0));
    IF action='ledger.period.soft_close' AND persona IN ('owner','cfo') THEN
        INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
        VALUES(org,book,month_id,'OPEN',1,actor,now_ms) ON CONFLICT DO NOTHING;
        UPDATE fin_period_lock SET lock_status='SOFT_CLOSED',lock_epoch=lock_epoch+1,updated_by=actor,updated_at=now_ms
        WHERE org_id=org AND book_code=book AND period_id=month_id AND lock_epoch=epoch AND lock_status='OPEN';
    ELSIF persona IN ('owner','chief_accountant') AND action IN ('ledger.period.approve_reopen','ledger.period.reopen') THEN
        SELECT lock_status INTO state FROM fin_period_lock WHERE org_id=org AND book_code=book AND period_id=month_id AND lock_epoch=epoch FOR UPDATE;
        IF state='BFO_APPROVED_SEALED' THEN RAISE EXCEPTION 'ERR_SEALED_BFO_IMMUTABLE'; END IF;
        IF state IS DISTINCT FROM 'HARD_CLOSED' THEN RAISE EXCEPTION 'ERR_PERIOD_EPOCH'; END IF;
        IF action='ledger.period.approve_reopen' THEN
            INSERT INTO fin_period_reopen_approval(org_id,id,book_code,period_id,lock_epoch,approver_id,requester_id,reason,created_at_ms)
            VALUES(org,decision,book,month_id,epoch,actor,requester,reason_text,now_ms);
        ELSE
            UPDATE fin_period_lock SET lock_status='SOFT_CLOSED',lock_epoch=lock_epoch+1,
                updated_by=actor,updated_at=now_ms,reopen_approval_id=approval
            WHERE org_id=org AND book_code=book AND period_id=month_id AND lock_epoch=epoch;
        END IF;
    ELSE RAISE EXCEPTION 'ERR_PERIOD_AUTHORITY'; END IF;
    IF NOT FOUND THEN RAISE EXCEPTION 'ERR_PERIOD_EPOCH'; END IF;
END $$;
ALTER FUNCTION axioma.transition_book_period(text,text,text,bigint,text,text,text,text,bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.transition_book_period(text,text,text,bigint,text,text,text,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.transition_book_period(text,text,text,bigint,text,text,text,text,bigint) TO axioma_app;
DROP POLICY IF EXISTS period_book_read ON fin_period_lock;
CREATE POLICY period_book_read ON fin_period_lock AS RESTRICTIVE FOR SELECT TO axioma_app
USING (current_setting('axioma.visible_direction_ids',true)='*' OR book_code='REGISTER');
DROP POLICY IF EXISTS period_book_read ON fin_tax_period_lock;
CREATE POLICY period_book_read ON fin_tax_period_lock AS RESTRICTIVE FOR SELECT TO axioma_app
USING (current_setting('axioma.visible_direction_ids',true)='*');
DROP POLICY IF EXISTS period_book_read ON fin_soft_post_admission;
CREATE POLICY period_book_read ON fin_soft_post_admission AS RESTRICTIVE FOR SELECT TO axioma_app
USING (current_setting('axioma.visible_direction_ids',true)='*');
DROP POLICY IF EXISTS period_book_read ON fin_period_reopen_approval;
CREATE POLICY period_book_read ON fin_period_reopen_approval AS RESTRICTIVE FOR SELECT TO axioma_app
USING (current_setting('axioma.visible_direction_ids',true)='*');
DROP POLICY IF EXISTS period_book_read ON fin_tax_amended_delta;
CREATE POLICY period_book_read ON fin_tax_amended_delta AS RESTRICTIVE FOR SELECT TO axioma_app
USING (current_setting('axioma.visible_direction_ids',true)='*');

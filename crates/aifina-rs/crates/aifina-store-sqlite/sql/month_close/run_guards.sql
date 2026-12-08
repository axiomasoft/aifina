-- SQLite STRICT guards for MonthCloseDAG (`fin_month_close_run` transitions & snapshot integrity).

DROP TRIGGER IF EXISTS trg_sqlite_month_close_run_ins;
CREATE TRIGGER trg_sqlite_month_close_run_ins
BEFORE INSERT ON fin_month_close_run FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_MUST_START_RUNNING') WHERE NEW.status <> 'RUNNING';
END;

DROP TRIGGER IF EXISTS trg_sqlite_month_close_run_upd;
CREATE TRIGGER trg_sqlite_month_close_run_upd
BEFORE UPDATE ON fin_month_close_run FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_IMMUTABLE_KEY')
    WHERE NEW.org_id IS NOT OLD.org_id
       OR NEW.book_code IS NOT OLD.book_code
       OR NEW.posting_period IS NOT OLD.posting_period
       OR NEW.input_fingerprint IS NOT OLD.input_fingerprint;
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_INVALID_TRANSITION')
    WHERE NOT (
        (OLD.status = 'RUNNING' AND NEW.status IN ('RUNNING', 'SUCCEEDED', 'FAILED_ROLLED_BACK'))
        OR (OLD.status = 'SUCCEEDED' AND NEW.status = 'SUPERSEDED')
    );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_FINALIZE_GUARD')
    WHERE NEW.status = 'SUCCEEDED'
      AND (
          NEW.completed_at IS NULL
          OR ABS(NEW.pbu18_identity_residual_minor) > ((NEW.pbu18_rounded_terms_count + 1) / 2)
          OR COALESCE((SELECT SUM(deferred_tax_minor) FROM tax_deferred_item_snap WHERE org_id = NEW.org_id AND close_run_id = NEW.id), 0)
             <> COALESCE((SELECT SUM(target_ono_77_minor - target_ona_09_minor) FROM tax_deferred_balance_snap WHERE org_id = NEW.org_id AND close_run_id = NEW.id), 0)
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_month_close_run_del;
CREATE TRIGGER trg_sqlite_month_close_run_del
BEFORE DELETE ON fin_month_close_run FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_RUN_IMMUTABLE');
END;

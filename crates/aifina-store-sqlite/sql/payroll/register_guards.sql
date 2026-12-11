-- SQLite STRICT guards for `pay_calc_register`: interval overlap, closed-month ban, M1 retro ban.

DROP TRIGGER IF EXISTS trg_sqlite_pay_calc_ins;
CREATE TRIGGER trg_sqlite_pay_calc_ins
BEFORE INSERT ON pay_calc_register FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_PAY_PERIOD_CLOSED')
    WHERE EXISTS (
        SELECT 1 FROM fin_period_lock
        WHERE org_id = NEW.org_id AND book_code = 'RSBU' AND period_id = NEW.in_period_month
          AND lock_status IN ('SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')
    );
    SELECT RAISE(ABORT, 'ERR_PAY_M1_RETRO_FORBIDDEN')
    WHERE COALESCE((SELECT json_extract(value, '$.mode') FROM org_setting
                    WHERE org_id = NEW.org_id AND key = 'payroll.engine_mode'), 'M1_LITE') = 'M1_LITE'
      AND (NEW.is_retro_delta <> 0 OR NEW.displaces_entry_id IS NOT NULL OR NEW.in_period_month <> NEW.for_period_month);
    SELECT RAISE(ABORT, 'ERR_PAY_TIME_OVERLAP')
    WHERE NEW.component_class = 'TIME_BASED' AND NEW.is_retro_delta = 0 AND NEW.is_superseded = 0
      AND EXISTS (
          SELECT 1 FROM pay_calc_register r
          WHERE r.org_id = NEW.org_id AND r.employment_id = NEW.employment_id
            AND r.priority_band = NEW.priority_band
            AND r.component_class = 'TIME_BASED' AND r.is_retro_delta = 0 AND r.is_superseded = 0
            AND r.for_start_date <= NEW.for_end_date AND NEW.for_start_date <= r.for_end_date
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_pay_calc_upd;
CREATE TRIGGER trg_sqlite_pay_calc_upd
BEFORE UPDATE ON pay_calc_register FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_PAY_PERIOD_CLOSED')
    WHERE EXISTS (
        SELECT 1 FROM fin_period_lock
        WHERE org_id = OLD.org_id AND book_code = 'RSBU' AND period_id = OLD.in_period_month
          AND lock_status IN ('SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')
    );
    SELECT RAISE(ABORT, 'ERR_PAY_REGISTER_IMMUTABLE')
    WHERE OLD.in_period_month <> NEW.in_period_month OR OLD.amount_minor <> NEW.amount_minor;
END;

DROP TRIGGER IF EXISTS trg_sqlite_pay_calc_del;
CREATE TRIGGER trg_sqlite_pay_calc_del
BEFORE DELETE ON pay_calc_register FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_PAY_REGISTER_IMMUTABLE');
END;

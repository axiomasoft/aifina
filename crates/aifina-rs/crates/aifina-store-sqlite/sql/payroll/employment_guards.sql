-- SQLite STRICT guards for HR staffing slots and employment dates.

DROP TRIGGER IF EXISTS trg_sqlite_hr_employment_ins;
CREATE TRIGGER trg_sqlite_hr_employment_ins
BEFORE INSERT ON hr_employment FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_HR_INVALID_DATE_RANGE')
    WHERE NEW.terminated_on IS NOT NULL AND NEW.terminated_on < NEW.hired_on;
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED')
    WHERE NEW.staffing_slot_id IS NOT NULL AND NEW.terminated_on IS NULL
      AND (
          COALESCE((SELECT SUM(fte_fraction_bps) FROM hr_employment
                    WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
                      AND terminated_on IS NULL), 0) + NEW.fte_fraction_bps
          > (SELECT fte_limit_bps FROM hr_staffing_slot WHERE org_id = NEW.org_id AND id = NEW.staffing_slot_id)
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_hr_employment_upd;
CREATE TRIGGER trg_sqlite_hr_employment_upd
BEFORE UPDATE ON hr_employment FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_HR_INVALID_DATE_RANGE')
    WHERE NEW.terminated_on IS NOT NULL AND NEW.terminated_on < NEW.hired_on;
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED')
    WHERE NEW.staffing_slot_id IS NOT NULL AND NEW.terminated_on IS NULL
      AND (
          COALESCE((SELECT SUM(fte_fraction_bps) FROM hr_employment
                    WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
                      AND terminated_on IS NULL AND id <> NEW.id), 0) + NEW.fte_fraction_bps
          > (SELECT fte_limit_bps FROM hr_staffing_slot WHERE org_id = NEW.org_id AND id = NEW.staffing_slot_id)
      );
END;

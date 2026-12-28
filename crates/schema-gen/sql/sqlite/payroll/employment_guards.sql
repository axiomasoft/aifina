-- An employment contributes its original interval until its first occupancy version.
CREATE VIEW IF NOT EXISTS hr_staffing_over_capacity AS
WITH assignments AS (
    SELECT org_id, staffing_slot_id, valid_from, valid_to, fte_fraction_bps
    FROM hr_position_occupancy WHERE superseded_by_id IS NULL
    UNION ALL
    SELECT e.org_id, e.staffing_slot_id, e.hired_on, e.terminated_on, e.fte_fraction_bps
    FROM hr_employment e
    WHERE e.staffing_slot_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM hr_position_occupancy v WHERE v.org_id = e.org_id AND v.employment_id = e.id
    )
), changes AS (
    SELECT org_id, staffing_slot_id, valid_from AS day, fte_fraction_bps AS delta FROM assignments
    UNION ALL
    SELECT org_id, staffing_slot_id, valid_to, -fte_fraction_bps FROM assignments WHERE valid_to IS NOT NULL
), utilization AS (
    -- Combine releases and starts on each date before evaluating the half-open interval.
    SELECT org_id, staffing_slot_id, day,
           SUM(SUM(delta)) OVER (PARTITION BY org_id, staffing_slot_id ORDER BY day) AS used
    FROM changes GROUP BY org_id, staffing_slot_id, day
)
SELECT u.org_id, u.staffing_slot_id, u.day AS valid_from
FROM utilization u JOIN hr_staffing_slot s ON s.org_id = u.org_id AND s.id = u.staffing_slot_id
WHERE u.used > s.fte_limit_bps;

DROP TRIGGER IF EXISTS trg_sqlite_hr_employment_ins;
CREATE TRIGGER trg_sqlite_hr_employment_ins
AFTER INSERT ON hr_employment FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_HR_INVALID_DATE_RANGE') WHERE NEW.terminated_on < NEW.hired_on;
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED')
    WHERE NEW.employment_kind IN ('INTERNAL_CONCURRENT','EXTERNAL_CONCURRENT') AND NEW.fte_fraction_bps > 5000;
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED')
    WHERE EXISTS (SELECT 1 FROM hr_staffing_over_capacity
                  WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
                    AND valid_from >= NEW.hired_on
                    AND (NEW.terminated_on IS NULL OR valid_from < NEW.terminated_on));
END;

DROP TRIGGER IF EXISTS trg_sqlite_hr_employment_upd;
CREATE TRIGGER trg_sqlite_hr_employment_upd
AFTER UPDATE ON hr_employment FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_HR_INVALID_DATE_RANGE') WHERE NEW.terminated_on < NEW.hired_on;
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED')
    WHERE NOT EXISTS (SELECT 1 FROM hr_position_occupancy
                      WHERE org_id = NEW.org_id AND employment_id = NEW.id)
      AND EXISTS (SELECT 1 FROM hr_staffing_over_capacity
                  WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
                    AND valid_from >= NEW.hired_on
                    AND (NEW.terminated_on IS NULL OR valid_from < NEW.terminated_on));
END;

DROP TRIGGER IF EXISTS trg_sqlite_hr_occupancy_ins;
CREATE TRIGGER trg_sqlite_hr_occupancy_ins
AFTER INSERT ON hr_position_occupancy FOR EACH ROW WHEN NEW.superseded_by_id IS NULL BEGIN
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_NOT_FOUND') WHERE NOT EXISTS (
        SELECT 1 FROM hr_staffing_slot WHERE org_id = NEW.org_id
          AND id = NEW.staffing_slot_id AND direction_id = NEW.direction_id
    );
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED') WHERE NEW.fte_fraction_bps > 5000 AND EXISTS (
        SELECT 1 FROM hr_employment WHERE org_id = NEW.org_id AND id = NEW.employment_id
          AND employment_kind IN ('INTERNAL_CONCURRENT','EXTERNAL_CONCURRENT')
    );
    SELECT RAISE(ABORT, 'ERR_HR_SLOT_FTE_EXCEEDED')
    WHERE EXISTS (SELECT 1 FROM hr_staffing_over_capacity
                  WHERE org_id = NEW.org_id AND staffing_slot_id = NEW.staffing_slot_id
                    AND valid_from >= NEW.valid_from
                    AND (NEW.valid_to IS NULL OR valid_from < NEW.valid_to));
END;

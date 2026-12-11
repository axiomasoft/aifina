, dated AS (
    SELECT l.*, COUNT(*) OVER (PARTITION BY ordinal) AS matches FROM links l
)
SELECT l.id, l.external_id, l.internal_id, CAST(l.start AS TEXT) AS start,
       CAST(l.stop AS TEXT) AS stop, l.alias_id AS alias, CAST(l.merged_at AS TEXT) AS merged,
       e.direction_id, CASE WHEN e.is_executive_secret THEN '1' ELSE '0' END AS secret
FROM scope s
LEFT JOIN dated l ON l.ordinal = s.ordinal AND l.matches = 1
LEFT JOIN hr_employment e
  ON e.org_id = l.org_id AND e.id = l.internal_id AND e.hired_on <= s.work_date
 AND (e.terminated_on IS NULL OR e.terminated_on >= s.work_date)
ORDER BY s.ordinal

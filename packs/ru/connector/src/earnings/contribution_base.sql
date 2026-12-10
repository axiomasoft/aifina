SELECT CAST(COALESCE(SUM(r.amount_minor), 0) AS TEXT) AS ytd,
       CAST(COALESCE(SUM(CASE WHEN r.in_period_month = $5 THEN r.amount_minor ELSE 0 END), 0) AS TEXT) AS mtd
FROM pay_calc_register r
WHERE r.org_id = $1 AND r.employment_id = $2 AND (r.direction_id = $3 OR r.direction_id IS NULL)
  AND NOT r.is_superseded AND r.component_class <> 'DEDUCTION' AND r.in_period_month BETWEEN $4 AND $5
  AND NOT EXISTS (SELECT 1 FROM pay_calc_register sick
                  WHERE sick.org_id = r.org_id AND sick.posted_entry_id = r.posted_entry_id
                    AND sick.component_code = 'sickness_code')

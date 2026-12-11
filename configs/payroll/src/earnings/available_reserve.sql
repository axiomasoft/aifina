SELECT s.period_month, s.currency,
       CAST(CASE WHEN r.id IS NULL THEN s.current_bu_minor ELSE s.target_bu_minor END AS TEXT) AS bu,
       CAST(CASE WHEN r.id IS NULL THEN s.current_nu_minor ELSE s.target_nu_minor END AS TEXT) AS nu
FROM pay_vacation_reserve_9601_snap s
LEFT JOIN fin_month_close_run r
  ON r.org_id = s.org_id AND r.book_code = 'RSBU' AND r.status = 'SUCCEEDED'
 AND r.posting_period = s.period_month AND s.period_month < $4
WHERE s.org_id = $1 AND s.employment_id = $2 AND s.direction_id = $3
ORDER BY s.period_month DESC, s.revision DESC
LIMIT 1

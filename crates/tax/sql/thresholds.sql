SELECT t.window_key, t.filing_unit_id, t.rule_id, t.status, u.reporting_currency,
       CAST(t.threshold_minor AS TEXT) AS threshold,
       CAST(t.threshold_tx_count AS TEXT) AS limit_count,
       CAST(COALESCE(SUM(CASE WHEN e.event_status = 'REVERSED' THEN -1 ELSE 1 END
                         * e.reporting_basis_minor), 0) AS TEXT) AS gross,
       CAST(COALESCE(SUM(CASE WHEN e.id IS NULL THEN 0
                              WHEN e.event_status = 'REVERSED' THEN -1 ELSE 1 END), 0) AS TEXT) AS count
  FROM tax_threshold_state t
  JOIN tax_filing_unit u ON u.org_id = t.org_id AND u.id = t.filing_unit_id
  LEFT JOIN tax_event e ON e.org_id = t.org_id AND e.filing_unit_id = t.filing_unit_id
       AND e.event_status IN ('COMMITTED', 'REVERSED') AND e.tax_point_date <= $3
       AND e.reporting_period = t.window_key
 WHERE t.org_id = $1 AND u.tenant_id = $2 AND u.effective_from <= $3
   AND (u.effective_to IS NULL OR u.effective_to > $3)
 GROUP BY t.window_key, t.filing_unit_id, t.rule_id, t.status, u.reporting_currency,
          t.threshold_minor, t.threshold_tx_count
 ORDER BY t.filing_unit_id, t.window_key, t.rule_id

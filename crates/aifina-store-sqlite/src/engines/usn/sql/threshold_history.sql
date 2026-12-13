SELECT t.window_key, t.filing_unit_id, t.rule_id, r.code, u.reporting_currency,
       COALESCE(r.config_json->>'openingStart',u.effective_from) AS opening_start,
       CAST(r.config_json AS TEXT) AS config, CAST(t.threshold_minor AS TEXT) AS threshold,
       -- Opening income ends before registration. Include booked movements across successors.
       (SELECT CAST(COALESCE(SUM(b.income_gr4_minor),0) AS TEXT)
          FROM ru_usn_kudir_entry b
         WHERE b.org_id=t.org_id AND b.vat_mode IS NOT NULL AND b.tax_year=$4
           AND b.currency_code=u.reporting_currency
           AND b.operation_date BETWEEN COALESCE(r.config_json->>'openingStart',u.effective_from) AND $3) AS delta,
       (SELECT CAST(COUNT(*) AS TEXT)
          FROM ru_usn_kudir_entry b
         WHERE b.org_id=t.org_id AND b.filing_unit_id=u.id AND b.vat_mode IS NOT NULL
           AND b.operation_date BETWEEN p.period_start AND p.period_end AND b.operation_date<=$3) AS count,
       (SELECT b.vat_mode FROM ru_usn_kudir_entry b
         WHERE b.org_id=t.org_id AND b.filing_unit_id=u.id AND b.effective_from<=$3
         ORDER BY b.effective_from DESC,b.operation_date DESC,b.id DESC LIMIT 1) AS vat_mode
  FROM tax_threshold_state t
  JOIN tax_filing_unit u ON u.org_id=t.org_id AND u.id=t.filing_unit_id
  JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id
  JOIN tax_period_lock p ON p.org_id=u.org_id AND p.filing_unit_id=u.id AND p.reporting_period=t.window_key
 WHERE t.org_id=$1 AND u.tenant_id=$2 AND u.effective_from<=$3
   AND (u.effective_to IS NULL OR u.effective_to>$3)
   AND (substr(r.code,1,7)='ru_usn_' OR r.code='ru_osno_vat_22')

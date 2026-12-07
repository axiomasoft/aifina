SELECT l.org_id,
 CASE r.tax_family WHEN 'INDIRECT_VAT_GST' THEN 'VAT' WHEN 'CORPORATE_INCOME' THEN 'PROFIT_TAX' END,
 l.reporting_period,CAST(1 AS BIGINT),l.filing_unit_id,l.pack_sha256,l.rule_snapshot_hash, CASE l.lock_status WHEN 'CAMERAL_CLOSED_SEALED' THEN 'CAMERAL_CLOSED_SEALED' ELSE 'DECLARATION_FILED' END
FROM tax_period_lock l LEFT JOIN tax_filing_unit u ON u.org_id=l.org_id AND u.id=l.filing_unit_id
LEFT JOIN tax_regime r ON r.id=u.regime_id
WHERE l.lock_status IN ('DECLARATION_FILED','CAMERAL_CLOSED_SEALED','FILED_LOCKED')
 AND (r.tax_family IS NULL OR r.tax_family IN ('INDIRECT_VAT_GST','CORPORATE_INCOME'))
ORDER BY l.org_id,l.reporting_period,l.filing_unit_id

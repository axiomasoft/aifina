SELECT p.id AS pack,p.pack_data_jcs,p.manifest_jcs,CAST(o.settings AS TEXT) AS settings,
    h.number,g.code AS regime,period.reporting_period AS window,
    COALESCE((SELECT k.vat_mode FROM ru_usn_kudir_entry k
        WHERE k.org_id=u.org_id AND k.filing_unit_id=u.id AND k.effective_from<=h.economic_date
          AND k.vat_mode IS NOT NULL ORDER BY k.effective_from DESC,k.operation_date DESC,k.id DESC LIMIT 1),
        original.vat_mode) AS mode,
    CAST(SUM(CASE WHEN d.economic_date<$6 THEN d.total_minor-d.total_tax_minor END) AS TEXT) AS prior,
    CAST(COALESCE(SUM(CASE WHEN d.economic_date BETWEEN $6 AND h.economic_date THEN d.total_minor-d.total_tax_minor END),0) AS TEXT) AS ytd,
    CAST(COALESCE(SUM(CASE WHEN d.economic_date BETWEEN $6 AND period.period_end THEN d.total_minor-d.total_tax_minor END),0) AS TEXT) AS live
FROM tax_filing_unit u JOIN tax_regime g ON g.org_id=u.org_id AND g.id=u.regime_id
JOIN tax_pack_install p ON p.tenant_id=u.tenant_id AND p.org_id=u.org_id AND p.id=g.pack_install_id
JOIN core_organization o ON o.id=u.org_id
JOIN doc_header h ON h.org_id=u.org_id AND h.id=$4 AND h.status='POSTED' AND h.doc_type='cash_refund'
JOIN tax_period_lock period ON period.org_id=u.org_id AND period.filing_unit_id=u.id
  AND h.economic_date BETWEEN period.period_start AND period.period_end AND period.lock_status<>'FILED_LOCKED'
JOIN fin_open_item i ON i.org_id=u.org_id AND i.id=$5 AND i.item_kind='AR_ADVANCE'
JOIN ru_usn_kudir_entry original ON original.org_id=u.org_id AND original.filing_unit_id=u.id
  AND original.source_entry_id=i.source_entry_id AND original.entry_category='CASH_INCOME'
LEFT JOIN doc_header d ON d.org_id=u.org_id AND d.currency=h.currency AND d.status='POSTED'
  AND d.economic_date BETWEEN $7 AND $11 AND d.posted_at<=$8 AND d.id<>h.id
  AND d.doc_type IN ('cash_receipt','cash_refund','vat_advance_5','vat_advance_7','vat_advance_22','vat_advance_20')
  AND EXISTS (SELECT 1 FROM fin_journal_entry j JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
    WHERE j.org_id=d.org_id AND j.document_id=d.id AND j.book_code='RSBU' AND seal.sealed_at<=$8)
WHERE u.tenant_id=$1 AND u.org_id=$2 AND u.id=$3 AND u.reporting_currency=h.currency AND h.total_minor=-$9
  AND h.total_tax_minor=-$10 AND u.effective_from<=h.economic_date AND (u.effective_to IS NULL OR u.effective_to>h.economic_date)
  AND u.recorded_at_ms<=$8 AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms>$8)
GROUP BY p.org_id,p.id,p.pack_data_jcs,p.manifest_jcs,o.settings,h.number,period.reporting_period,h.economic_date,
         u.org_id,u.id,g.code,original.vat_mode

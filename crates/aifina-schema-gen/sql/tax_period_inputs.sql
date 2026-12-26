SELECT 'leg' AS kind,t.tag_code AS tag,e.reporting_currency AS currency,
CAST(e.reporting_tax_minor AS TEXT) AS minor,CAST(e.reporting_base_minor AS TEXT) AS basis,
CAST(e.sign*t.tag_sign AS TEXT) AS sign,e.entry_kind AS category,e.gl_account_code AS account,e.id,
NULL AS extra,NULL AS period,NULL AS form,NULL AS status,NULL AS close_run_id
FROM tax_ledger_entry e JOIN tax_event v ON v.org_id=e.org_id AND v.id=e.event_id AND v.event_status<>'ADJUSTED' JOIN tax_entry_tag t ON t.org_id=e.org_id AND t.ledger_entry_id=e.id
WHERE e.org_id=$1 AND e.filing_unit_id=$2 AND e.reporting_period=$3 AND e.recorded_at_ms<=$4
UNION ALL
SELECT 'close',NULL,NULL,CAST(d.carrying_bu_minor AS TEXT),CAST(d.carrying_nu_minor AS TEXT),
NULL,d.pbu18_category,d.pbu18_origin,d.id,CAST(d.taxable_td_sum_minor AS TEXT),d.posting_period,NULL,CAST(d.deductible_td_sum_minor AS TEXT),d.close_run_id
FROM tax_deferred_balance_snap d JOIN fin_month_close_run r ON r.org_id=d.org_id AND r.id=d.close_run_id
WHERE d.org_id=$1 AND d.posting_period=$3 AND d.created_at<=$4 AND r.status='SUCCEEDED'
UNION ALL
SELECT 'filing',NULL,NULL,NULL,NULL,NULL,NULL,NULL,s.id,s.input_snapshot_jcs,s.reporting_period,s.form_code,s.status,NULL
FROM tax_return_snapshot s WHERE s.org_id=$1 AND s.filing_unit_id=$2 AND s.knowledge_cutoff_at<=$4
AND (s.base_snapshot_id IS NULL OR s.status <> 'DRAFT_CHECKED')
AND (s.reporting_period<$3 OR (s.reporting_period=$3 AND s.form_code<>$5))
ORDER BY kind,period,form,id,tag

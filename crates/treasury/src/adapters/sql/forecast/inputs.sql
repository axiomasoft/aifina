-- A single statement also gives the READ COMMITTED PostgreSQL writer one MVCC snapshot.
WITH owner AS (
    SELECT * FROM core_organization
    WHERE id=$1 AND (tenant_account_id=$2 OR (tenant_account_id IS NULL AND substr(id,5)=substr($2,5)))
), dated_terms AS (
    SELECT r.resource_id,CAST(r.value_json AS TEXT) AS value_json FROM info_register_version r JOIN owner o ON o.id=r.org_id
    WHERE r.valid_from<=$4 AND (r.valid_to IS NULL OR r.valid_to>$4) AND r.recorded_at<$7
      AND (r.superseded_at IS NULL OR r.superseded_at>=$7)
), settlements AS (
    SELECT l.open_item_id,SUM(l.delta_amount_minor) AS delta
    FROM fin_settlement_leg l JOIN owner o ON o.id=l.org_id
    JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id
    JOIN fin_journal_entry e ON e.org_id=b.org_id AND e.id=b.clearing_entry_id
    JOIN fin_entry_seal seal ON seal.org_id=e.org_id AND seal.entry_id=e.id
    WHERE b.book_code='RSBU' AND COALESCE(e.economic_date,e.occurred_on)<=$4
    GROUP BY l.open_item_id
), ens AS (
    SELECT v.code, d.target_ulid, SUM(CASE WHEN l.side='debit' THEN l.amount_minor ELSE -l.amount_minor END) AS balance
    FROM fin_journal_line l
    JOIN owner o ON o.id=l.org_id
    JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
    JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
    JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
    LEFT JOIN fin_dimension_set_entry d ON d.org_id=l.org_id AND d.dimension_set_id=l.dimension_set_id
        AND d.dim_type_code='TAX_OBLIGATION' AND v.code='68.90.R'
    WHERE v.code IN ('68.90','68.90.R') AND l.currency='RUB' AND l.currency=$3
        AND e.book_code='RSBU' AND COALESCE(e.economic_date,e.occurred_on)<=$4
    GROUP BY v.code,d.target_ulid
), holds AS (
    SELECT t.account_id,SUM(t.amount_minor) AS held
    FROM bnk_statement_tx t JOIN owner o ON o.id=t.org_id
    WHERE t.status='PENDING_HOLD' AND NOT t.is_credit AND t.booking_date<=$4 AND t.currency_code=$3
    GROUP BY t.account_id
), balances AS (
    SELECT a.id, a.currency_code, gl.code, b.balance_date, b.closing_minor, h.held, COALESCE((SELECT MIN(p.local_contract_id) FROM procurement_contract p
        WHERE p.org_id=a.org_id AND p.tenant_id=$2 AND p.account_id=a.id AND p.effective_on<=$4),c.igk_contract_id) AS igk_contract_id, b.status,
        (SELECT MAX(f.maturity_day) FROM trs_financial_contract f WHERE f.org_id=a.org_id
         AND f.account_id=a.id AND f.contract_kind='DEPOSIT_IRREVOCABLE'
         AND f.start_day<=$4 AND f.maturity_day>$4) AS maturity,
        (SELECT MAX(b2.balance_date) FROM bnk_daily_balance b2 WHERE b2.org_id=a.org_id
         AND b2.account_id=a.id AND b2.currency_code=a.currency_code AND b2.balance_date<=$4) AS latest_balance_date,
        (SELECT MAX(imp.period_end) FROM bnk_statement_import imp WHERE imp.org_id=a.org_id
         AND imp.account_id=a.id AND imp.period_start<=$4) AS latest_import_end,
        CASE WHEN EXISTS (SELECT 1 FROM bnk_sync_job j WHERE j.org_id=a.org_id
         AND j.connection_id=a.connection_id AND j.job_kind='STATEMENT'
         AND j.state IN ('QUEUED','DISPATCHING')) THEN 1 ELSE 0 END AS sync_pending,
        CASE WHEN c.refresh_pending=1 OR (c.expires_at_ms>0 AND c.expires_at_ms<$7) THEN 1 ELSE 0 END AS conn_unavailable,
        c.id AS connection_id
    FROM bnk_account a JOIN owner o ON o.id=a.org_id
    JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id
    LEFT JOIN fin_account gl ON gl.org_id=a.org_id AND gl.id=/* mapped ledger account */
        AND gl.currency=a.currency_code AND gl.book_scope IN ('RSBU','SHARED')
    LEFT JOIN bnk_daily_balance b ON b.org_id=a.org_id AND b.account_id=a.id
        AND b.currency_code=a.currency_code AND b.balance_date=$4
    LEFT JOIN holds h ON h.account_id=a.id
    WHERE a.currency_code=$3
)
SELECT 'cash' AS kind,id,code AS tag,CAST(closing_minor AS TEXT) AS amount,
       CAST(COALESCE(held,0) AS TEXT) AS held,igk_contract_id,CAST(maturity AS TEXT) AS maturity,status,t.value_json AS terms FROM balances b LEFT JOIN dated_terms t ON t.resource_id=b.id
UNION ALL
SELECT 'source_status',b.id,CAST(COALESCE(b.balance_date,b.latest_balance_date,b.latest_import_end) AS TEXT),NULL,'bank_account',
       CASE
           WHEN b.code IS NULL THEN 'OUTSIDE_COVERAGE'
           WHEN b.status='RECONCILED' AND t.value_json IS NOT NULL THEN 'COVERED'
           WHEN b.status='RECONCILED' AND t.value_json IS NULL THEN 'PARTIAL'
           ELSE 'MISSING'
       END,
       CAST(b.latest_import_end AS TEXT),
       CASE
           WHEN b.code IS NULL THEN 'OUTSIDE_COVERAGE'
           WHEN b.status='RECONCILED' AND t.value_json IS NULL THEN 'MISSING_TERMS'
           WHEN b.status='RECONCILED' AND b.closing_minor=0 THEN 'CONFIRMED_ZERO'
           WHEN b.status='RECONCILED' THEN 'CONFIRMED'
           WHEN b.status='GAP_DETECTED' THEN 'UNRECONCILED'
           WHEN b.sync_pending=1 THEN 'LOADING'
           WHEN b.conn_unavailable=1 THEN 'DISCONNECTED'
           WHEN b.latest_balance_date IS NOT NULL AND b.latest_balance_date<$4 THEN 'STALE'
           WHEN b.latest_import_end IS NOT NULL AND b.latest_import_end<$4 THEN 'INCOMPLETE_PERIOD'
           ELSE 'MISSING_STATEMENT'
       END,
       NULL
FROM balances b LEFT JOIN dated_terms t ON t.resource_id=b.id
UNION ALL
SELECT 'source_status',b.id,CAST(COALESCE(b.balance_date,b.latest_balance_date,b.latest_import_end) AS TEXT),NULL,'bank_account',
       'MISSING',CAST(b.latest_import_end AS TEXT),'LOADING',NULL
FROM balances b
WHERE b.code IS NOT NULL AND b.status='GAP_DETECTED' AND b.sync_pending=1
UNION ALL
SELECT 'source_status',b.id,CAST(COALESCE(b.balance_date,b.latest_balance_date,b.latest_import_end) AS TEXT),NULL,'bank_account',
       'MISSING',CAST(b.latest_import_end AS TEXT),'DISCONNECTED',NULL
FROM balances b
WHERE b.code IS NOT NULL AND COALESCE(b.status,'')<>'RECONCILED' AND b.conn_unavailable=1
  AND (b.status='GAP_DETECTED' OR b.sync_pending=1)
UNION ALL
SELECT 'source_status',b.id,CAST(COALESCE(b.balance_date,b.latest_balance_date,b.latest_import_end) AS TEXT),NULL,'bank_account',
       'MISSING',CAST(b.latest_import_end AS TEXT),'STALE',NULL
FROM balances b
WHERE b.code IS NOT NULL AND COALESCE(b.status,'')<>'RECONCILED'
  AND b.latest_balance_date IS NOT NULL AND b.latest_balance_date<$4
  AND (b.status='GAP_DETECTED' OR b.sync_pending=1 OR b.conn_unavailable=1)
UNION ALL
SELECT 'source_status',b.id,CAST(COALESCE(b.balance_date,b.latest_balance_date,b.latest_import_end) AS TEXT),NULL,'bank_account',
       'MISSING',CAST(b.latest_import_end AS TEXT),'INCOMPLETE_PERIOD',NULL
FROM balances b
WHERE b.code IS NOT NULL AND b.latest_import_end IS NOT NULL AND b.latest_import_end<$4
  AND (b.status='RECONCILED' OR b.status='GAP_DETECTED' OR b.sync_pending=1 OR b.conn_unavailable=1
       OR (b.latest_balance_date IS NOT NULL AND b.latest_balance_date<$4))
UNION ALL
SELECT 'source_status',c.id,NULL,NULL,'bank_connection',
       CASE
           WHEN c.refresh_pending=1 OR (c.expires_at_ms>0 AND c.expires_at_ms<$7) THEN 'MISSING'
           WHEN EXISTS (SELECT 1 FROM bnk_sync_job j WHERE j.org_id=c.org_id
               AND j.connection_id=c.id AND j.job_kind='STATEMENT' AND j.state IN ('QUEUED','DISPATCHING')) THEN 'PARTIAL'
           ELSE 'COVERED'
       END,
       NULL,
       CASE
           WHEN EXISTS (SELECT 1 FROM bnk_sync_job j WHERE j.org_id=c.org_id
               AND j.connection_id=c.id AND j.job_kind='STATEMENT' AND j.state IN ('QUEUED','DISPATCHING')) THEN 'LOADING'
           WHEN c.refresh_pending=1 OR (c.expires_at_ms>0 AND c.expires_at_ms<$7) THEN 'DISCONNECTED'
           ELSE 'CONFIRMED'
       END,
       NULL
FROM bnk_connection c JOIN owner o ON o.id=c.org_id
UNION ALL
SELECT 'source_status',o.id,NULL,NULL,'bank_coverage','MISSING',NULL,'NO_ACCOUNTS',NULL
FROM owner o
WHERE NOT EXISTS (SELECT 1 FROM bnk_account a WHERE a.org_id=o.id AND a.currency_code=$3)
UNION ALL
SELECT 'source_status',a.id,a.currency_code,NULL,'currency_account','OUTSIDE_COVERAGE',NULL,'OUTSIDE_COVERAGE',NULL
FROM bnk_account a JOIN owner o ON o.id=a.org_id
WHERE a.currency_code<>$3
UNION ALL
SELECT 'source_status',p.id,CAST(p.planned_day AS TEXT),NULL,'payment_request','PARTIAL',NULL,
       CASE WHEN p.state='BEC_HOLD' THEN 'HOLD_EXCLUDED' ELSE 'AWAITING_APPROVAL' END,NULL
FROM trs_payment_request p JOIN owner o ON o.id=p.org_id
WHERE p.currency_code=$3 AND p.planned_day<=$5 AND p.state IN ('BEC_HOLD','ESCALATED_CFO')
UNION ALL
SELECT 'source_status',i.id,NULL,NULL,'invoice_terms','PARTIAL',NULL,'MISSING_TERMS',NULL
FROM fin_open_item i JOIN owner o ON o.id=i.org_id LEFT JOIN dated_terms t ON t.resource_id=i.id
LEFT JOIN settlements s ON s.open_item_id=i.id
WHERE i.book_code='RSBU' AND i.item_kind='AR_INVOICE' AND i.economic_date<=$4 AND i.currency=$3
  AND i.orig_amount_minor+COALESCE(s.delta,0)>0 AND t.value_json IS NULL
UNION ALL
SELECT 'jurisdiction',o.id,NULL,NULL,NULL,NULL,NULL,
       CASE WHEN o.country_jurisdiction_id=$8 OR EXISTS (
           SELECT 1 FROM ref_jurisdiction j WHERE j.id=o.country_jurisdiction_id AND j.code=$8
       ) THEN $8 ELSE o.country_jurisdiction_id END,NULL FROM owner o
UNION ALL
SELECT 'credit',NULL,NULL,CAST(balance AS TEXT),NULL,NULL,NULL,NULL,NULL FROM ens WHERE code='68.90'
UNION ALL
SELECT CASE WHEN t.tax_code IN ('69.11','SFR_INJURY') THEN 'injury' ELSE 'tax' END,t.id,t.due_on,CAST(t.amount_minor AS TEXT),CAST(COALESCE(r.balance,0) AS TEXT),NULL,NULL,t.status,NULL
FROM tax_obligation t JOIN owner o ON o.id=t.org_id
LEFT JOIN ens r ON r.code='68.90.R' AND r.target_ulid=t.id
WHERE $3='RUB' AND t.due_on<=$5 AND t.created_at<$7 AND t.status NOT IN ('PAID','CANCELLED','CANCELED','SETTLED')
UNION ALL
SELECT 'day',NULL,c.cal_date,NULL,NULL,NULL,NULL,c.day_kind,NULL
FROM ref_production_calendar c JOIN ref_jurisdiction j ON j.id=c.jurisdiction_id
JOIN owner o ON o.country_jurisdiction_id IN (j.code,j.id)
WHERE c.superseded_by_id IS NULL AND j.superseded_by_id IS NULL
    AND c.cal_date>$4 AND c.cal_date<=$5 AND c.valid_from<=c.cal_date
    AND (c.valid_to IS NULL OR c.cal_date<c.valid_to)
UNION ALL
SELECT 'request',p.id,p.planned_day,CAST(p.amount_minor-p.paid_minor AS TEXT),NULL,NULL,NULL,p.state,NULL
FROM trs_payment_request p JOIN owner o ON o.id=p.org_id
WHERE p.currency_code=$3 AND p.planned_day<=$5 AND p.state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID')
    AND p.bec_quarantine_hold=0
UNION ALL
SELECT 'installment',s.id,s.due_day,CAST(s.principal_minor+s.interest_minor AS TEXT),NULL,NULL,NULL,NULL,NULL
FROM trs_contract_schedule s JOIN owner o ON o.id=s.org_id
JOIN trs_financial_contract f ON f.org_id=s.org_id AND f.id=s.contract_id AND f.currency_code=s.currency_code
WHERE f.side='BORROWER' AND f.start_day<=$4 AND s.currency_code=$3 AND s.due_day>$4 AND s.due_day<=$5
    AND s.request_id IS NULL
UNION ALL
SELECT 'sales',NULL,r.closed_on,CAST(SUM(r.expected_minor) AS TEXT),NULL,NULL,NULL,NULL,NULL
FROM bnk_acquiring_receipt r JOIN owner o ON o.id=r.org_id
WHERE r.currency_code=$3 AND r.closed_on BETWEEN $6 AND $4 GROUP BY r.closed_on
UNION ALL
SELECT 'clearing',b.id,b.settlement_date,CAST(b.net_minor AS TEXT),NULL,NULL,NULL,NULL,NULL
FROM bnk_acquiring_batch b JOIN owner o ON o.id=b.org_id
WHERE b.currency_code=$3 AND b.status='REGISTERED' AND b.settlement_tx_id IS NULL AND b.settlement_date<=$5
UNION ALL
SELECT 'invoice',i.id,NULL,CAST(i.orig_amount_minor+COALESCE(s.delta,0) AS TEXT),NULL,NULL,NULL,NULL,t.value_json
FROM fin_open_item i JOIN owner o ON o.id=i.org_id LEFT JOIN dated_terms t ON t.resource_id=i.id
LEFT JOIN settlements s ON s.open_item_id=i.id
WHERE i.book_code='RSBU' AND i.item_kind='AR_INVOICE' AND i.economic_date<=$4 AND i.currency=$3 AND i.orig_amount_minor+COALESCE(s.delta,0)>0
UNION ALL
-- Each published employment payment has its own effective date and immutable register version.
SELECT 'payroll',r.id,r.valid_from,NULL,NULL,NULL,NULL,NULL,CAST(r.value_json AS TEXT)
FROM hr_employment e JOIN owner o ON o.id=e.org_id
JOIN info_register_version r ON r.org_id=e.org_id AND r.resource_id=e.id
WHERE r.valid_from>$4 AND r.valid_from<=$5 AND r.recorded_at<$7
    AND (r.superseded_at IS NULL OR r.superseded_at>=$7)
    AND e.hired_on<=r.valid_from AND (e.terminated_on IS NULL OR e.terminated_on>=r.valid_from)

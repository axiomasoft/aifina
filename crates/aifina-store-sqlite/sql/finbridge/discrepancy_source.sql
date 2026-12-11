WITH mapped AS (
    SELECT a.org_id, a.id, a.currency_code, /* mapped ledger account */ AS ledger_id
    FROM bnk_account a JOIN core_organization o ON o.id=a.org_id
    WHERE a.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
)
SELECT j.id AS entry, j.document_id AS document, c.id AS cash_line, l.id AS statement_id, b.id AS balance_id,
       CAST(CASE WHEN l.is_credit THEN l.amount_minor ELSE -l.amount_minor END AS TEXT) AS bank_minor,
       CAST(CASE WHEN c.side='debit' THEN c.amount_minor ELSE -c.amount_minor END AS TEXT) AS posted_minor,
       CAST(b.variance_minor AS TEXT) AS variance
FROM bnk_statement_tx l
JOIN mapped a ON a.org_id=l.org_id AND a.id=l.account_id AND a.currency_code=l.currency_code
JOIN fin_account gl ON gl.org_id=a.org_id AND gl.id=a.ledger_id AND gl.currency=a.currency_code AND gl.book_scope IN ('RSBU','SHARED')
JOIN bnk_daily_balance b ON b.org_id=l.org_id AND b.account_id=l.account_id
    AND b.currency_code=l.currency_code AND b.balance_date=l.booking_date
JOIN fin_journal_entry j ON j.org_id=l.org_id AND j.id=l.journal_entry_id AND j.book_code='RSBU'
    AND j.occurred_on=l.booking_date AND j.economic_date=l.booking_date
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN doc_header h ON h.org_id=j.org_id AND h.id=j.document_id AND h.party_id=$7 AND h.contract_id=$8 AND h.currency=$5
JOIN fin_journal_line c ON c.org_id=j.org_id AND c.entry_id=j.id AND c.book_code=j.book_code
JOIN fin_account_version av ON av.org_id=c.org_id AND av.id=c.account_version_id AND av.account_id=gl.id
WHERE l.provider_tx_id=$3 AND NOT l.provider_tx_id_mutable AND l.status='POSTED_SETTLED'
  AND CAST(l.booking_date AS TEXT)=$4 AND l.currency_code=$5 AND l.amount_minor>0
  AND c.party_id=$7 AND c.contract_id=$8 AND c.currency=l.currency_code AND NOT c.is_red_storno AND c.amount_minor>0
  AND c.side=CASE WHEN l.is_credit THEN 'debit' ELSE 'credit' END
  AND b.status='GAP_DETECTED' AND b.movement_variance_minor=0
  AND b.closing_minor=b.opening_minor+b.inflow_minor-b.outflow_minor
  AND b.variance_minor=b.closing_minor-b.gl_closing_minor
  AND l.amount_minor<=CASE WHEN l.is_credit THEN b.inflow_minor ELSE b.outflow_minor END
  AND NOT EXISTS (SELECT 1 FROM mapped m WHERE m.ledger_id=a.ledger_id AND m.id<>a.id)
  AND NOT EXISTS (SELECT 1 FROM bnk_statement_tx t WHERE t.org_id=l.org_id AND t.id<>l.id
      AND (t.journal_entry_id=j.id OR t.provider_tx_id=l.provider_tx_id))
  AND NOT EXISTS (SELECT 1 FROM fin_journal_line x JOIN fin_account_version v ON v.org_id=x.org_id AND v.id=x.account_version_id
      WHERE x.org_id=j.org_id AND x.entry_id=j.id AND v.account_id=gl.id AND x.id<>c.id)
  AND ($6='' OR EXISTS (SELECT 1 FROM finbridge_fact_posting_group m WHERE m.org_id=j.org_id AND m.tenant_id=$1
      AND m.source_fact_ref=$6 AND m.posting_group_id=j.posting_group_id))

SELECT j.id AS entry, j.document_id AS document, l.id AS statement_id, b.id AS balance_id,
       CASE WHEN b.variance_minor>0 THEN 'excess' ELSE 'shortage' END AS direction
FROM bnk_statement_tx l
JOIN bnk_daily_balance b ON b.org_id=l.org_id AND b.account_id=l.account_id
    AND b.currency_code=l.currency_code AND b.balance_date=l.booking_date
JOIN fin_journal_entry j ON j.org_id=l.org_id AND j.id=l.journal_entry_id AND j.book_code='RSBU'
JOIN doc_header h ON h.org_id=j.org_id AND h.id=j.document_id AND h.party_id=$7 AND h.contract_id=$8 AND h.currency=$5
JOIN core_organization o ON o.id=l.org_id
WHERE l.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND l.provider_tx_id=$3 AND NOT l.provider_tx_id_mutable AND l.status='POSTED_SETTLED'
  AND CAST(l.booking_date AS TEXT)=$4 AND l.currency_code=$5 AND l.amount_minor=$6
  AND b.status='GAP_DETECTED' AND b.movement_variance_minor=0
  AND b.closing_minor=b.opening_minor+b.inflow_minor-b.outflow_minor
  AND b.variance_minor=b.closing_minor-b.gl_closing_minor
  AND b.variance_minor=CASE WHEN l.is_credit THEN l.amount_minor ELSE -l.amount_minor END
  AND ($9='' OR EXISTS (SELECT 1 FROM finbridge_fact_posting_group m WHERE m.org_id=j.org_id AND m.tenant_id=$1
      AND m.source_fact_ref=$9 AND m.posting_group_id=j.posting_group_id))
  AND NOT EXISTS (SELECT 1 FROM bnk_statement_tx other WHERE other.org_id=l.org_id AND other.account_id=l.account_id
      AND other.booking_date=l.booking_date AND other.currency_code=l.currency_code AND other.amount_minor=l.amount_minor
      AND other.is_credit=l.is_credit AND other.status='POSTED_SETTLED' AND other.id<>l.id)
  AND EXISTS (SELECT 1 FROM fin_journal_line line JOIN fin_entry_seal seal
      ON seal.org_id=line.org_id AND seal.entry_id=line.entry_id
      JOIN fin_account_version av ON av.org_id=line.org_id AND av.id=line.account_version_id
      JOIN fin_settlement_account_role cash ON cash.org_id=av.org_id AND cash.role_code='STATUTORY_CASH'
          AND cash.book_scope='RSBU' AND cash.account_code=av.code
      WHERE line.org_id=l.org_id AND line.entry_id=l.journal_entry_id AND line.book_code='RSBU'
        AND line.amount_minor=l.amount_minor AND line.side=CASE WHEN l.is_credit THEN 'debit' ELSE 'credit' END
        AND NOT line.is_red_storno AND j.occurred_on=l.booking_date
        AND line.party_id=$7 AND line.contract_id=$8 AND line.currency=l.currency_code)

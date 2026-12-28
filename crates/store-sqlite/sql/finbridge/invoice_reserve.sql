SELECT CAST(j.occurred_on AS TEXT) AS day, CAST(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END AS TEXT) AS reserve
FROM fin_journal_line l JOIN fin_journal_entry j ON j.org_id=l.org_id AND j.id=l.entry_id
JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
JOIN core_organization o ON o.id=j.org_id
WHERE j.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND j.book_code='RSBU' AND a.code='63.01' AND j.document_id=$3
  AND l.party_id=$4 AND l.contract_id=$5 AND l.currency=$6

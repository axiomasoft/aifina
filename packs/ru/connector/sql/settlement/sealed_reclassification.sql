SELECT j.vat_period,j.vat_sheet_kind,CAST(SUM(l.amount_minor) AS BIGINT) AS vat,
CAST(SUM(l.base_amount_minor) AS BIGINT) AS reporting_vat
FROM fin_journal_entry j JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id AND l.side='debit' AND l.currency=$3
JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id AND av.code=$4
WHERE j.org_id=$1 AND j.id=$2 AND j.document_id=$5 AND j.book_code='RSBU'
AND ($6 OR j.reversal_of_id=$7 OR EXISTS(SELECT 1 FROM fin_journal_line s JOIN fin_journal_entry se
ON se.org_id=s.org_id AND se.id=s.entry_id WHERE s.org_id=l.org_id AND s.id=l.storno_of_line_id
AND se.document_id=j.document_id AND s.amount_minor>0 AND s.currency=l.currency))
GROUP BY j.id,j.vat_period,j.vat_sheet_kind

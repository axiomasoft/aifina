WITH src AS (
 SELECT g.*,g.payload AS doc FROM fin_posting_group g WHERE g.org_id=?1 AND g.id=?2
), emissions AS (
 SELECT src.*,e.value AS entry,(doc -> 'identities' -> CAST(e.key AS INTEGER)) AS identity
 FROM src CROSS JOIN json_each(doc -> 'posting' -> 'entries') AS e
), lines AS (
 SELECT emissions.*,l.value AS line,l.value -> 'leg' AS leg,CAST(l.key AS INTEGER) AS pos,
  (identity -> 'lineReversals' -> CAST(l.key AS INTEGER)) ->> 'originalLineId' AS line_rev_id
 FROM emissions CROSS JOIN json_each(entry -> 'lines') AS l
)
INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,
 article_id,direction_id,party_id,storno_of_line_id,is_red_storno,is_sensitive_entry,contract_id,dimension_set_id,open_item_id,nu_amount_minor,recon_bridge_code,pbu18_origin,tax_diff_code,tax_calculation_id,analytic_slice_blake3)
SELECT identity -> 'lineIds' ->> pos,l.org_id,l.created_at,identity ->> 'id',entry ->> 'bookCode',pos+1,leg ->> 'side',leg ->> 'accountVersionId',CAST(leg -> 'amount' ->> 'minor' AS INTEGER),leg -> 'amount' ->> 'currency',CAST(leg -> 'baseAmount' ->> 'minor' AS INTEGER),CAST(line ->> 'qtyMicro' AS INTEGER),
 leg -> 'hotSlots' ->> 'articleId',leg -> 'hotSlots' ->> 'directionId',leg -> 'hotSlots' ->> 'partyId',
 COALESCE(o.id, l.line_rev_id),
 CASE WHEN coalesce(identity -> 'reversal' ->> 'mode'='red_negative',0) = 1 OR l.line_rev_id IS NOT NULL THEN 1 ELSE 0 END,
 l.is_sensitive_entry,
 leg -> 'hotSlots' ->> 'contractId',line ->> 'dimensionSetId',leg -> 'hotSlots' ->> 'openItemId',CAST(line -> 'nuAmount' ->> 'minor' AS INTEGER),l.recon_bridge_code,line ->> 'pbu18Origin',line ->> 'taxDiffCode',line ->> 'taxCalculationId',identity -> 'analyticSlices' ->> pos
FROM lines l LEFT JOIN fin_journal_line o ON o.org_id=l.org_id AND o.entry_id=identity -> 'reversal' ->> 'entryId'
 AND o.line_no=CAST(identity -> 'reversal' -> 'lineNumbers' ->> pos AS INTEGER)
ORDER BY COALESCE(o.id, l.line_rev_id) COLLATE BINARY,identity ->> 'id',pos;

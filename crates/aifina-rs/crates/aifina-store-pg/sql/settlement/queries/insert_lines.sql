WITH src AS (
 SELECT g.*,CAST(g.payload AS jsonb) AS doc FROM fin_posting_group g WHERE g.org_id=$1 AND g.id=$2
), emissions AS (
 SELECT src.*,e.value AS entry,(doc -> 'identities' -> CAST(e.ord - 1 AS INTEGER)) AS identity
 FROM src CROSS JOIN jsonb_array_elements(doc -> 'posting' -> 'entries') WITH ORDINALITY AS e(value, ord)
), lines AS (
 SELECT emissions.*,l.value AS line,l.value -> 'leg' AS leg,l.ord - 1 AS pos,
  (identity -> 'lineReversals' -> CAST(l.ord - 1 AS INTEGER)) ->> 'originalLineId' AS line_rev_id
 FROM emissions CROSS JOIN jsonb_array_elements(entry -> 'lines') WITH ORDINALITY AS l(value, ord)
)
INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,
 article_id,direction_id,party_id,storno_of_line_id,is_red_storno,is_sensitive_entry,contract_id,dimension_set_id,open_item_id,nu_amount_minor,recon_bridge_code,pbu18_origin,tax_diff_code,tax_calculation_id,analytic_slice_blake3)
SELECT identity -> 'lineIds' ->> CAST(pos AS INTEGER),l.org_id,l.created_at,identity ->> 'id',entry ->> 'bookCode',pos+1,leg ->> 'side',leg ->> 'accountVersionId',CAST(leg -> 'amount' ->> 'minor' AS BIGINT),leg -> 'amount' ->> 'currency',CAST(leg -> 'baseAmount' ->> 'minor' AS BIGINT),CAST(line ->> 'qtyMicro' AS BIGINT),
 leg -> 'hotSlots' ->> 'articleId',leg -> 'hotSlots' ->> 'directionId',leg -> 'hotSlots' ->> 'partyId',
 COALESCE(o.id, l.line_rev_id),
 (coalesce(identity -> 'reversal' ->> 'mode'='red_negative',FALSE) OR l.line_rev_id IS NOT NULL),
 l.is_sensitive_entry,
 leg -> 'hotSlots' ->> 'contractId',line ->> 'dimensionSetId',leg -> 'hotSlots' ->> 'openItemId',CAST(line -> 'nuAmount' ->> 'minor' AS BIGINT),l.recon_bridge_code,line ->> 'pbu18Origin',line ->> 'taxDiffCode',line ->> 'taxCalculationId',identity -> 'analyticSlices' ->> CAST(pos AS INTEGER)
FROM lines l LEFT JOIN fin_journal_line o ON o.org_id=l.org_id AND o.entry_id=identity -> 'reversal' ->> 'entryId'
 AND o.line_no=CAST(identity -> 'reversal' -> 'lineNumbers' ->> CAST(pos AS INTEGER) AS BIGINT)
ORDER BY COALESCE(o.id, l.line_rev_id) COLLATE "C",identity ->> 'id',pos;

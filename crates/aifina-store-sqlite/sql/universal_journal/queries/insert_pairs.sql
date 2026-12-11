WITH src AS (
 SELECT g.*,g.payload AS doc FROM fin_posting_group g WHERE g.org_id=?1 AND g.id=?2
), emissions AS (
 SELECT src.*,e.value AS entry,(doc -> 'identities' -> CAST(e.key AS INTEGER)) AS identity
 FROM src CROSS JOIN json_each(doc -> 'posting' -> 'entries') AS e
)
INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry,direction_id)
SELECT identity -> 'pairIds' ->> CAST(p.key AS INTEGER),e.org_id,identity ->> 'id',entry ->> 'bookCode',d.line_no,c.line_no,d.account_version_id,c.account_version_id,
 CAST(p.value -> 'baseAmount' ->> 'minor' AS INTEGER),CAST(p.value -> 'nuAmount' ->> 'minor' AS INTEGER),e.is_sensitive_entry,e.direction_id
FROM emissions e CROSS JOIN json_each(entry -> 'pairs') AS p
JOIN fin_journal_line d ON d.org_id=e.org_id AND d.entry_id=identity ->> 'id' AND d.line_no=CAST(p.value ->> 'debitLineNo' AS INTEGER)
JOIN fin_journal_line c ON c.org_id=e.org_id AND c.entry_id=identity ->> 'id' AND c.line_no=CAST(p.value ->> 'creditLineNo' AS INTEGER);

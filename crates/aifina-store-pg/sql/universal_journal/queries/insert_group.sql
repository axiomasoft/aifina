WITH src AS (SELECT CAST($3::text AS jsonb) AS doc), slots AS (SELECT l.value -> 'leg' -> 'hotSlots' ->> 'directionId' AS dir,l.value -> 'leg' -> 'hotSlots' ->> 'articleId' AS article
 FROM src CROSS JOIN jsonb_array_elements(doc -> 'posting' -> 'entries') WITH ORDINALITY AS e(value, ord) CROSS JOIN jsonb_array_elements(e.value -> 'lines') WITH ORDINALITY AS l(value, ord))
INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,source_document_id,recon_bridge_code,is_sensitive_entry,direction_id)
SELECT doc ->> 'id',$1,$4,doc -> 'identities' -> 0 ->> 'id',$5,doc -> 'posting' ->> 'economicDate',$3::text,doc -> 'posting' ->> 'documentId',doc -> 'posting' ->> 'reconBridgeCode',
 (COALESCE((doc ->> 'forceSensitive')::boolean, FALSE)
 OR EXISTS(SELECT 1 FROM slots JOIN ref_article a ON a.id=slots.article AND a.org_id=$1 WHERE a.is_sensitive)
 OR EXISTS(SELECT 1 FROM fin_journal_entry h CROSS JOIN jsonb_array_elements(doc -> 'identities') WITH ORDINALITY AS i(value, ord) WHERE h.org_id=$1 AND h.id=i.value -> 'reversal' ->> 'entryId' AND h.is_sensitive_entry)),
 (SELECT min(dir) FROM slots)
FROM src JOIN journal_schema_version ON version=1 WHERE NOT EXISTS(SELECT 1 FROM slots WHERE NOT (dir IS NULL OR $2='*' OR dir=ANY(string_to_array($2,','))));

SELECT id FROM doc_document WHERE NOT ((status='DRAFT' AND doc_number IS NULL AND posted_at IS NULL AND posted_by IS NULL)
 OR (status IN ('POSTED','REVERSED','SUPERSEDED_BY_ADJUSTMENT') AND doc_number IS NOT NULL AND posted_at IS NOT NULL AND posted_by IS NOT NULL))
UNION ALL SELECT l.id FROM doc_line l WHERE NOT EXISTS (SELECT 1 FROM doc_document d WHERE d.org_id=l.org_id AND d.id=l.document_id)
LIMIT 1;

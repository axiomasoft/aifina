INSERT INTO doc_header(org_id,id,doc_type,economic_date,currency,direction_id,created_at,doc_date,status,total_minor,total_tax_minor,origin,ext,draft_revision,corrects_doc_id)
SELECT org_id,?3,doc_type,?4,currency,direction_id,?5,?5,'DRAFT',-total_minor,-total_tax_minor,'CORRECTION','{}',0,id FROM doc_header WHERE org_id=?1 AND id=?2;

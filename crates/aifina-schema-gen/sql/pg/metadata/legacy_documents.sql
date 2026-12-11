CREATE OR REPLACE VIEW doc_document WITH (security_invoker = true) AS
SELECT id,org_id,created_at,doc_type,number AS doc_number,doc_date,economic_date,party_id,contract_id,direction_id,status,currency,total_minor,total_tax_minor,tax_calculation_id,origin,ext,posted_at,posted_by FROM doc_header;
ALTER VIEW public.doc_document OWNER TO aifina_owner;
GRANT SELECT, INSERT, UPDATE, DELETE ON doc_document TO axioma_app;
GRANT SELECT ON doc_document TO axioma_ledger_guard;

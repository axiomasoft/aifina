WITH src AS (
 SELECT g.*,CAST(g.payload AS jsonb) AS doc FROM fin_posting_group g WHERE g.org_id=$1 AND g.id=$2
), emissions AS (
 SELECT src.*,e.value AS entry,(doc -> 'identities' -> CAST(e.ord - 1 AS INTEGER)) AS identity
 FROM src CROSS JOIN jsonb_array_elements(doc -> 'posting' -> 'entries') WITH ORDINALITY AS e(value, ord)
)
INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,reversal_of_id,entry_kind,is_red_storno,posted_by,functional_currency,
 posting_group_id,recon_bridge_code,economic_date,doc_signed_on,edo_received_on,tax_period_nu,vat_period,vat_sheet_kind,sequence,group_count,request_hash,exact_emissions,close_run_id,idempotency_key,storno_mode,storno_scope,is_sensitive_entry,direction_id)
SELECT identity ->> 'id',org_id,created_at,identity ->> 'id',source_document_id,entry ->> 'bookCode',
 coalesce(entry ->> 'occurredOn', doc -> 'posting' ->> 'occurredOn'),
 substr(coalesce(entry ->> 'occurredOn', doc -> 'posting' ->> 'occurredOn'),1,7),
 created_at,$6,identity -> 'reversal' ->> 'entryId',
 coalesce(identity ->> 'entryKind', CASE WHEN identity -> 'reversal' ->> 'entryId' IS NULL THEN 'regular' ELSE 'storno' END),
 coalesce(identity -> 'reversal' ->> 'mode'='red_negative',FALSE),$3,doc -> 'posting' ->> 'functionalCurrency',
 id,recon_bridge_code,effective_date,doc -> 'posting' ->> 'docSignedOn',doc -> 'posting' ->> 'edoReceivedOn',
 doc -> 'posting' ->> 'taxPeriodNu',doc -> 'posting' ->> 'vatPeriod',doc -> 'posting' ->> 'vatSheetKind',sequence,
 jsonb_array_length(doc -> 'identities'),$4,$7,identity ->> 'closeRunId',$5,identity -> 'reversal' ->> 'mode',identity -> 'reversal' ->> 'scope',is_sensitive_entry,direction_id
FROM emissions ORDER BY entry ->> 'bookCode';

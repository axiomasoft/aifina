SELECT s.currency,s.buyer_party_id,s.contract_id, CAST(s.recognized_net_minor AS TEXT) AS recognized,
o.functional_currency, g.source_document_id, g.entry_id
FROM finbridge_deferred_rev_schedule s JOIN finbridge_inbox_fact f ON f.tenant_id=s.tenant_id AND f.org_id=s.org_id AND f.source_fact_ref=s.source_fact_ref
JOIN core_organization o ON o.id=s.org_id JOIN fin_posting_group g ON g.org_id=f.org_id AND g.id=f.posting_group_id
WHERE s.tenant_id=$1 AND s.org_id=$2 AND f.stream_id=$3 AND s.source_fact_ref=$4

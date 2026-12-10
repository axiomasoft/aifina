INSERT INTO resto_kitchen_consumption_doc(org_id,tenant_id,id,event_kind,external_doc_ref,shift_part_id,
 warehouse_id,economic_date,original_doc_ref,source_digest,lines_jcs,valuation_status,cost_minor,currency,
 valuation_ref,journal_id)
VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,CAST(NULLIF($13,'') AS BIGINT),NULLIF($14,''),NULLIF($15,''),NULLIF($16,''))

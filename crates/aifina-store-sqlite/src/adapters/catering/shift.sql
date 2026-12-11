WITH rows AS (SELECT value AS r FROM SOURCE_ROWS),
     refunds AS (SELECT f.value AS f FROM rows, REFUND_ROWS AS f)
INSERT INTO resto_shift_report(org_id,tenant_id,id,external_shift_ulid,shift_part_seq,source_digest,
 kkt_reg_number,fn_number,z_report_number,economic_date,currency,own_minor,resale_minor,gift_advance_minor,
 cash_minor,card_minor,sbp_minor,offset_1215_minor,credit_1216_minor,own_refund_minor,resale_refund_minor,
 refunds_jcs,slips_jcs,original_doc_ref,journal_id)
SELECT $2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
 sum(CAST(r->'sales'->>0 AS BIGINT)), sum(CAST(r->'sales'->>1 AS BIGINT)),sum(CAST(r->'sales'->>2 AS BIGINT)),
 sum(CAST(r->'net'->>0 AS BIGINT)),sum(CAST(r->'net'->>1 AS BIGINT)),sum(CAST(r->'net'->>2 AS BIGINT)),
 sum(CAST(r->'settlements'->>0 AS BIGINT)),sum(CAST(r->'settlements'->>1 AS BIGINT)),
 (SELECT coalesce(sum(CAST(f->>'grossMinor' AS BIGINT)),0) FROM refunds WHERE f->>'saleKind'='CATERING_OWN'),
 (SELECT coalesce(sum(CAST(f->>'grossMinor' AS BIGINT)),0) FROM refunds WHERE f->>'saleKind'='RETAIL_RESALE'),
 $13,$14,$15,$16 FROM rows
